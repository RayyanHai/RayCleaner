//! Removes what a person picked. The only module in RayCleaner that changes files.
//!
//! Callers send `(rule, path)` pairs. Each path is checked again here against its
//! rule, whatever the UI showed, before anything is removed:
//! - the rule exists, isn't `keep`, and its clean mode isn't `manual`
//! - the path sits directly inside one of the rule's folders (never the folder itself),
//!   or for project rules is a real `node_modules`/`target` folder
//! - no `..`, nothing outside home, nothing in cloud folders, no symlinks on the way

use crate::apps::{owner, running_apps, RunningApp};
use crate::rules::{expand, CleanMode, Kind, Risk, Rule};
use crate::scan::cloud_dirs;
use crate::walk::{is_build_dir, measure, Seen};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Instant;

/// One thing to clean. With no `path`, every item of a folder rule is cleaned,
/// except ones listed in `skip` and caches of apps that are open.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Target {
    pub rule: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub skip: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub rule: String,
    pub path: String,
    /// Space freed (delete) or moved to the Trash (trash). In a dry run, what would be.
    pub bytes: u64,
    pub mode: CleanMode,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct CleanReport {
    pub dry_run: bool,
    /// Freed right away by deleting.
    pub freed_bytes: u64,
    /// Moved to the Trash; freed when the Trash is emptied.
    pub trashed_bytes: u64,
    pub outcomes: Vec<Outcome>,
    /// Items left alone because their app is open.
    pub skipped_in_use: Vec<String>,
    pub elapsed_ms: u128,
}

impl CleanReport {
    pub fn failed(&self) -> impl Iterator<Item = &Outcome> {
        self.outcomes.iter().filter(|o| !o.ok)
    }
}

fn path_str(p: &Path, home: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Every folder some `paths` rule owns (so app caches never reach into Homebrew's cache).
fn claimed(rules: &[Rule], home: &Path) -> HashSet<PathBuf> {
    rules
        .iter()
        .filter(|r| r.kind == Kind::Paths)
        .flat_map(|r| r.paths.iter().map(|p| expand(p, home)))
        .collect()
}

/// Why `path` may not be cleaned under `rule`, or Ok.
pub fn check(rule: &Rule, path: &Path, home: &Path, claimed: &HashSet<PathBuf>) -> Result<(), String> {
    if rule.risk == Risk::Keep {
        return Err("kept on purpose; RayCleaner never cleans this".into());
    }
    if rule.clean == CleanMode::Manual {
        return Err(format!("clean this by hand: {}", rule.how_to_clean));
    }
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err("not a plain absolute path".into());
    }
    if !path.starts_with(home) || path == home {
        return Err("outside your home folder".into());
    }
    if cloud_dirs(home).iter().any(|c| path.starts_with(c)) {
        return Err("inside a cloud-synced folder".into());
    }
    // No symlinks anywhere between home and the item, the item included.
    let mut cur = home.to_path_buf();
    for c in path.strip_prefix(home).unwrap().components() {
        cur.push(c);
        match fs::symlink_metadata(&cur) {
            Ok(md) if md.file_type().is_symlink() => return Err(format!("{} is a symlink", path_str(&cur, home))),
            Ok(_) => {}
            Err(e) => return Err(format!("can't read it: {e}")),
        }
    }

    let roots: Vec<PathBuf> = rule.paths.iter().map(|p| expand(p, home)).collect();
    let parent = path.parent().unwrap_or(path);
    match rule.kind {
        Kind::Paths => {
            if !roots.iter().any(|r| r == parent) {
                return Err("not directly inside this rule's folders".into());
            }
            if claimed.contains(path) {
                return Err("belongs to another category".into());
            }
        }
        Kind::Downloads => {
            if !roots.iter().any(|r| r == parent) {
                return Err("not directly inside this rule's folders".into());
            }
            let ext = path.extension().and_then(|x| x.to_str()).map(str::to_lowercase);
            if !ext.is_some_and(|x| rule.extensions.iter().any(|e| e.eq_ignore_ascii_case(&x))) {
                return Err("not an installer file".into());
            }
        }
        Kind::Projects => {
            if !roots.iter().any(|r| path.starts_with(r) && path != r) {
                return Err("not under this rule's folders".into());
            }
            if path.starts_with(home.join("Library")) {
                return Err("inside ~/Library".into());
            }
            if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) || !is_build_dir(path) {
                return Err("not a node_modules or build folder".into());
            }
        }
    }
    Ok(())
}

struct Planned<'a> {
    rule: &'a Rule,
    path: PathBuf,
}

fn expand_target<'a>(
    rule: &'a Rule,
    t: &Target,
    home: &Path,
    claimed: &HashSet<PathBuf>,
    apps: &[RunningApp],
    in_use: &mut Vec<String>,
) -> Result<Vec<Planned<'a>>, String> {
    if let Some(p) = &t.path {
        return Ok(vec![Planned { rule, path: expand(p, home) }]);
    }
    if rule.kind != Kind::Paths {
        return Err("pick items one by one for this category".into());
    }
    let skip: HashSet<PathBuf> = t.skip.iter().map(|s| expand(s, home)).collect();
    let mut out = Vec::new();
    for root in rule.paths.iter().map(|p| expand(p, home)) {
        let Ok(rd) = fs::read_dir(&root) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if skip.contains(&p) || claimed.contains(&p) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if let Some(app) = owner(&name, apps) {
                in_use.push(format!("{} ({} is open)", path_str(&p, home), app.name));
                continue;
            }
            out.push(Planned { rule, path: p });
        }
    }
    Ok(out)
}

fn remove(path: &Path, mode: CleanMode) -> Result<(), String> {
    match mode {
        CleanMode::Delete => {
            let md = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
            // remove_dir_all never follows symlinks; it removes the link itself.
            if md.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) }.map_err(|e| e.to_string())
        }
        CleanMode::Trash => {
            let out = Command::new("/usr/bin/trash").arg(path).output().map_err(|e| e.to_string())?;
            if out.status.success() {
                Ok(())
            } else {
                Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
            }
        }
        CleanMode::Manual => Err("manual".into()),
    }
}

/// Clean `targets`. With `dry_run`, only measures and checks what would go.
/// Keeps going past failures and reports each item.
pub fn clean(rules: &[Rule], home: &Path, targets: &[Target], dry_run: bool, progress: &mut dyn FnMut(&str)) -> CleanReport {
    let started = Instant::now();
    let claimed = claimed(rules, home);
    let apps = running_apps();
    let mut report = CleanReport { dry_run, ..Default::default() };
    let mut done: HashSet<PathBuf> = HashSet::new();

    let fail = |rule: &str, path: String, error: String| Outcome {
        rule: rule.to_string(),
        path,
        bytes: 0,
        mode: CleanMode::Manual,
        ok: false,
        error: Some(error),
    };

    for t in targets {
        let label = t.path.clone().unwrap_or_else(|| t.rule.clone());
        let Some(rule) = rules.iter().find(|r| r.id == t.rule) else {
            report.outcomes.push(fail(&t.rule, label, "unknown category".into()));
            continue;
        };
        if rule.risk == Risk::Keep || rule.clean == CleanMode::Manual {
            let why = if rule.risk == Risk::Keep { "kept on purpose; RayCleaner never cleans this".into() } else { format!("clean this by hand: {}", rule.how_to_clean) };
            report.outcomes.push(fail(&rule.id, label, why));
            continue;
        }
        let planned = match expand_target(rule, t, home, &claimed, &apps, &mut report.skipped_in_use) {
            Ok(p) => p,
            Err(e) => {
                report.outcomes.push(fail(&rule.id, label, e));
                continue;
            }
        };
        for Planned { rule, path } in planned {
            let shown = path_str(&path, home);
            if let Err(e) = check(rule, &path, home, &claimed) {
                report.outcomes.push(fail(&rule.id, shown, e));
                continue;
            }
            if !done.insert(path.clone()) {
                continue;
            }
            progress(&shown);
            let before = measure(&path, &Arc::default(), &mut Seen::default()).bytes;
            let (ok, error, bytes) = if dry_run {
                (true, None, before)
            } else {
                match remove(&path, rule.clean) {
                    Ok(()) => (true, None, before),
                    Err(e) => {
                        // Partly removed: count what actually went.
                        let after = if path.exists() {
                            measure(&path, &Arc::default(), &mut Seen::default()).bytes
                        } else {
                            0
                        };
                        (false, Some(e), before.saturating_sub(after))
                    }
                }
            };
            match rule.clean {
                CleanMode::Trash => report.trashed_bytes += bytes,
                _ => report.freed_bytes += bytes,
            }
            report.outcomes.push(Outcome { rule: rule.id.clone(), path: shown, bytes, mode: rule.clean, ok, error });
        }
    }
    report.elapsed_ms = started.elapsed().as_millis();
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn home(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rc-clean-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d.canonicalize().unwrap()
    }

    fn rule(id: &str, kind: Kind, risk: Risk, clean: CleanMode, paths: &[&str]) -> Rule {
        Rule {
            id: id.into(),
            name: id.into(),
            risk,
            regenerates: true,
            clean,
            note: String::new(),
            how_to_clean: "by hand".into(),
            kind,
            paths: paths.iter().map(|s| s.to_string()).collect(),
            extensions: vec!["dmg".into()],
        }
    }

    fn t(rule: &str, path: Option<&str>) -> Target {
        Target { rule: rule.into(), path: path.map(Into::into), skip: vec![] }
    }

    #[test]
    fn deletes_children_and_keeps_the_folder() {
        let h = home("children");
        fs::create_dir_all(h.join("Library/Caches/a/deep")).unwrap();
        fs::write(h.join("Library/Caches/a/deep/f"), vec![1u8; 10_000]).unwrap();
        fs::write(h.join("Library/Caches/b"), b"x").unwrap();
        let rules = vec![rule("caches", Kind::Paths, Risk::Safe, CleanMode::Delete, &["~/Library/Caches"])];
        let dry = clean(&rules, &h, &[t("caches", None)], true, &mut |_| {});
        assert!(dry.freed_bytes > 0 && h.join("Library/Caches/a").exists());
        let r = clean(&rules, &h, &[t("caches", None)], false, &mut |_| {});
        assert_eq!(r.failed().count(), 0, "{:?}", r.outcomes);
        assert!(h.join("Library/Caches").is_dir());
        assert_eq!(fs::read_dir(h.join("Library/Caches")).unwrap().count(), 0);
    }

    #[test]
    fn refuses_unsafe_targets() {
        let h = home("refuse");
        fs::create_dir_all(h.join("Library/Caches/x")).unwrap();
        fs::create_dir_all(h.join("Library/Caches/Homebrew/y")).unwrap();
        fs::create_dir_all(h.join("Documents/precious")).unwrap();
        fs::create_dir_all(h.join("Library/Mobile Documents/z")).unwrap();
        symlink(h.join("Documents"), h.join("Library/Caches/link")).unwrap();
        let rules = vec![
            rule("caches", Kind::Paths, Risk::Safe, CleanMode::Delete, &["~/Library/Caches"]),
            rule("brew", Kind::Paths, Risk::Safe, CleanMode::Delete, &["~/Library/Caches/Homebrew"]),
            rule("kept", Kind::Paths, Risk::Keep, CleanMode::Delete, &["~/Library/Caches"]),
            rule("manual", Kind::Paths, Risk::Review, CleanMode::Manual, &["~/Library/Caches"]),
            rule("cloud", Kind::Paths, Risk::Safe, CleanMode::Delete, &["~/Library/Mobile Documents"]),
        ];
        let targets = [
            t("caches", Some("~/Library/Caches")),              // the root itself
            t("caches", Some("~")),                             // home
            t("caches", Some("/")),                             // outside home
            t("caches", Some("~/Library/Caches/../../Documents")), // ..
            t("caches", Some("~/Documents/precious")),          // not in the rule
            t("caches", Some("~/Library/Caches/link")),         // symlink
            t("caches", Some("~/Library/Caches/Homebrew")),     // another rule's folder
            t("kept", Some("~/Library/Caches/x")),              // keep rule
            t("manual", Some("~/Library/Caches/x")),            // manual rule
            t("cloud", Some("~/Library/Mobile Documents/z")),   // cloud
            t("nope", Some("~/Library/Caches/x")),              // unknown rule
        ];
        let r = clean(&rules, &h, &targets, false, &mut |_| {});
        assert_eq!(r.outcomes.len(), targets.len());
        assert!(r.outcomes.iter().all(|o| !o.ok), "{:#?}", r.outcomes);
        assert_eq!(r.freed_bytes, 0);
        for p in ["Library/Caches/x", "Documents/precious", "Library/Caches/Homebrew/y", "Library/Mobile Documents/z"] {
            assert!(h.join(p).exists(), "{p} was removed");
        }
        assert!(fs::symlink_metadata(h.join("Library/Caches/link")).is_ok());
    }

    #[test]
    fn projects_only_real_build_dirs() {
        let h = home("projects");
        fs::create_dir_all(h.join("code/app/node_modules/pkg")).unwrap();
        fs::create_dir_all(h.join("code/notes/target")).unwrap(); // no Cargo.toml: not a build dir
        fs::create_dir_all(h.join("code/app/src")).unwrap();
        let rules = vec![rule("proj", Kind::Projects, Risk::Review, CleanMode::Delete, &["~"])];
        let r = clean(
            &rules,
            &h,
            &[t("proj", Some("~/code/app/node_modules")), t("proj", Some("~/code/notes/target")), t("proj", Some("~/code/app/src")), t("proj", None)],
            false,
            &mut |_| {},
        );
        assert!(r.outcomes[0].ok);
        assert!(!h.join("code/app/node_modules").exists());
        assert!(r.outcomes[1..].iter().all(|o| !o.ok));
        assert!(h.join("code/notes/target").exists() && h.join("code/app/src").exists());
    }

    #[test]
    fn downloads_only_matching_files() {
        let h = home("downloads");
        fs::create_dir_all(h.join("Downloads")).unwrap();
        fs::write(h.join("Downloads/app.dmg"), b"x").unwrap();
        fs::write(h.join("Downloads/taxes.pdf"), b"x").unwrap();
        let rules = vec![rule("dl", Kind::Downloads, Risk::Review, CleanMode::Delete, &["~/Downloads"])];
        let r = clean(&rules, &h, &[t("dl", Some("~/Downloads/taxes.pdf")), t("dl", Some("~/Downloads/app.dmg"))], false, &mut |_| {});
        assert!(!r.outcomes[0].ok && r.outcomes[1].ok);
        assert!(h.join("Downloads/taxes.pdf").exists() && !h.join("Downloads/app.dmg").exists());
    }
}
