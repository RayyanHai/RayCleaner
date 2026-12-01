//! Runs every rule and builds a report. Read-only.

use crate::apps::{owner, running_apps, RunningApp};
use crate::disk::{disk_info, DiskInfo};
use crate::rules::{expand, CleanMode, Kind, Risk, Rule};
use crate::walk::{find_project_dirs, measure, Measure, PathSet, Seen};
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Max items listed per category in a report.
const MAX_ITEMS: usize = 50;

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub path: String,
    pub bytes: u64,
    pub files: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_touched_days: Option<u64>,
    /// Name of the open app this cache/log belongs to, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_use: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CategoryResult {
    pub id: String,
    pub name: String,
    pub risk: Risk,
    pub regenerates: bool,
    pub clean: CleanMode,
    pub note: String,
    pub how_to_clean: String,
    pub bytes: u64,
    pub files: u64,
    /// Biggest items first, capped at 50.
    pub items: Vec<Item>,
    pub item_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanReport {
    pub home: String,
    pub disk: Option<DiskInfo>,
    pub categories: Vec<CategoryResult>,
    /// Sum of all `safe` categories.
    pub quick_clean_bytes: u64,
    /// Sum of all `review` categories.
    pub review_bytes: u64,
    /// Folders that could not be read (grant Full Disk Access to fix).
    pub denied: Vec<String>,
    /// Cloud-synced folders deliberately not walked.
    pub skipped_cloud: Vec<String>,
    pub elapsed_ms: u128,
}

/// Folders never walked: reading them can make macOS download cloud files.
pub fn cloud_dirs(home: &Path) -> Vec<PathBuf> {
    vec![home.join("Library/Mobile Documents"), home.join("Library/CloudStorage")]
}

fn path_str(p: &Path, home: &Path) -> String {
    match p.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Measure each child of `root` separately, so the report can list the biggest ones.
fn measure_children(root: &Path, exclude: &PathSet, seen: &mut Seen) -> (Measure, Vec<(PathBuf, Measure)>) {
    let mut total = Measure::default();
    let mut items = Vec::new();
    let entries = match fs::read_dir(root) {
        Ok(rd) => rd,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(libc::EPERM) {
                total.denied.push(root.to_path_buf());
            }
            return (total, items);
        }
    };
    if let Ok(md) = fs::symlink_metadata(root) {
        use std::os::unix::fs::MetadataExt;
        total.bytes += md.blocks() * 512;
    }
    for e in entries.flatten() {
        let p = e.path();
        if exclude.contains(&p) {
            continue;
        }
        let m = measure(&p, exclude, seen);
        total.bytes += m.bytes;
        total.files += m.files;
        total.denied.extend(m.denied.iter().cloned());
        items.push((p, m));
    }
    (total, items)
}

fn finish(rule: &Rule, mut items: Vec<Item>, files: u64, bytes: u64) -> CategoryResult {
    items.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    let item_count = items.len();
    items.truncate(MAX_ITEMS);
    CategoryResult {
        id: rule.id.clone(),
        name: rule.name.clone(),
        risk: rule.risk,
        regenerates: rule.regenerates,
        clean: rule.clean,
        note: rule.note.clone(),
        how_to_clean: rule.how_to_clean.clone(),
        bytes,
        files,
        items,
        item_count,
    }
}

/// Scan the home folder against `rules`. `progress` gets the name of each rule as it starts.
pub fn scan(rules: &[Rule], home: &Path, progress: &mut dyn FnMut(&str)) -> ScanReport {
    let started = Instant::now();
    let cloud = cloud_dirs(home);

    // Every folder some `paths` rule owns. A folder is counted only by its own
    // rule, so ~/Library/Caches doesn't also count ~/Library/Caches/Homebrew.
    let claimed: HashSet<PathBuf> = rules
        .iter()
        .filter(|r| r.kind == Kind::Paths)
        .flat_map(|r| r.paths.iter().map(|p| expand(p, home)))
        .collect();

    let apps: Vec<RunningApp> = running_apps();
    let mut seen = Seen::default();
    let mut denied: Vec<PathBuf> = Vec::new();
    let mut categories = Vec::new();

    for rule in rules {
        progress(&rule.name);
        let roots: Vec<PathBuf> = rule.paths.iter().map(|p| expand(p, home)).collect();
        let result = match rule.kind {
            Kind::Paths => {
                let mut items = Vec::new();
                let (mut bytes, mut files) = (0, 0);
                for root in &roots {
                    let exclude: PathSet = Arc::new(
                        claimed.iter().filter(|c| *c != root).cloned().chain(cloud.iter().cloned()).collect(),
                    );
                    let (total, children) = measure_children(root, &exclude, &mut seen);
                    bytes += total.bytes;
                    files += total.files;
                    denied.extend(total.denied);
                    items.extend(children.into_iter().filter(|(_, m)| m.bytes > 0).map(|(p, m)| {
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        Item {
                            path: path_str(&p, home),
                            bytes: m.bytes,
                            files: m.files,
                            last_touched_days: None,
                            in_use: owner(&name, &apps).map(|a| a.name.clone()),
                        }
                    }));
                }
                finish(rule, items, files, bytes)
            }
            Kind::Downloads => {
                let exts: HashSet<String> = rule.extensions.iter().map(|e| e.to_lowercase()).collect();
                let mut items = Vec::new();
                for root in &roots {
                    let Ok(rd) = fs::read_dir(root) else {
                        denied.push(root.clone());
                        continue;
                    };
                    for e in rd.flatten() {
                        let p = e.path();
                        let ext = p.extension().and_then(|x| x.to_str()).map(str::to_lowercase);
                        if ext.is_some_and(|x| exts.contains(&x)) {
                            let m = measure(&p, &Arc::default(), &mut seen);
                            items.push(Item { path: path_str(&p, home), bytes: m.bytes, files: m.files, last_touched_days: None, in_use: None });
                        }
                    }
                }
                let bytes = items.iter().map(|i| i.bytes).sum();
                let files = items.iter().map(|i| i.files).sum();
                finish(rule, items, files, bytes)
            }
            Kind::Projects => {
                let mut exclude: HashSet<PathBuf> = claimed.clone();
                exclude.extend(cloud.iter().cloned());
                exclude.insert(home.join("Library"));
                let exclude: PathSet = Arc::new(exclude);
                let mut items = Vec::new();
                for root in &roots {
                    let (found, d) = find_project_dirs(root, &exclude);
                    denied.extend(d);
                    for pd in found {
                        let m = measure(&pd.path, &Arc::default(), &mut seen);
                        items.push(Item {
                            path: path_str(&pd.path, home),
                            bytes: m.bytes,
                            files: m.files,
                            last_touched_days: pd.last_touched_days,
                            in_use: None,
                        });
                    }
                }
                let bytes = items.iter().map(|i| i.bytes).sum();
                let files = items.iter().map(|i| i.files).sum();
                finish(rule, items, files, bytes)
            }
        };
        categories.push(result);
    }

    let sum = |risk: Risk| categories.iter().filter(|c| c.risk == risk).map(|c| c.bytes).sum();
    let quick_clean_bytes = sum(Risk::Safe);
    let review_bytes = sum(Risk::Review);

    denied.sort();
    denied.dedup();
    ScanReport {
        home: home.display().to_string(),
        disk: disk_info(home),
        quick_clean_bytes,
        review_bytes,
        categories,
        denied: denied.iter().map(|p| path_str(p, home)).collect(),
        skipped_cloud: cloud.iter().filter(|p| p.exists()).map(|p| path_str(p, home)).collect(),
        elapsed_ms: started.elapsed().as_millis(),
    }
}

/// Biggest children of `dir` (a one-level "space map"). Cloud folders are skipped.
pub fn top(dir: &Path, home: &Path) -> (Vec<Item>, Vec<String>) {
    let exclude: PathSet = Arc::new(cloud_dirs(home).into_iter().collect());
    let (total, children) = measure_children(dir, &exclude, &mut Seen::default());
    let mut items: Vec<Item> = children
        .into_iter()
        .map(|(p, m)| Item { path: path_str(&p, home), bytes: m.bytes, files: m.files, last_touched_days: None, in_use: None })
        .collect();
    items.sort_by(|a, b| b.bytes.cmp(&a.bytes));
    let mut denied: Vec<String> = total.denied.iter().map(|p| path_str(p, home)).collect();
    denied.sort();
    denied.dedup();
    (items, denied)
}
