//! Filesystem walking. Read-only: lstat and readdir only, never follows symlinks.

use jwalk::WalkDir;
use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

pub type PathSet = Arc<HashSet<PathBuf>>;

/// Inodes already counted, so hard-linked files are counted once per scan.
#[derive(Default)]
pub struct Seen(HashSet<(u64, u64)>);

#[derive(Debug, Default, Clone)]
pub struct Measure {
    /// Allocated bytes on disk (blocks × 512), like `du`.
    pub bytes: u64,
    pub files: u64,
    /// Folders we could not read (usually missing Full Disk Access).
    pub denied: Vec<PathBuf>,
}

impl Measure {
    fn add(&mut self, md: &Metadata, seen: &mut Seen) {
        // Only regular files can be hard links worth deduping. APFS reports
        // a directory's link count as roughly its child count, so skip dirs.
        if md.is_file() && md.nlink() > 1 && !seen.0.insert((md.dev(), md.ino())) {
            return;
        }
        self.bytes += md.blocks() * 512;
        if md.is_file() {
            self.files += 1;
        }
    }

    fn error(&mut self, path: Option<&Path>, err: Option<&io::Error>) {
        let denied = err
            .map(|e| e.kind() == io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(libc::EPERM))
            .unwrap_or(false);
        if denied {
            if let Some(p) = path {
                self.denied.push(p.to_path_buf());
            }
        }
    }

    pub fn merge(&mut self, other: Measure) {
        self.bytes += other.bytes;
        self.files += other.files;
        self.denied.extend(other.denied);
    }
}

/// Total allocated size of `root`, skipping any path in `exclude`.
pub fn measure(root: &Path, exclude: &PathSet, seen: &mut Seen) -> Measure {
    let mut m = Measure::default();
    let md = match fs::symlink_metadata(root) {
        Ok(md) => md,
        Err(e) => {
            m.error(Some(root), Some(&e));
            return m;
        }
    };
    if !md.is_dir() {
        m.add(&md, seen);
        return m;
    }

    let ex = exclude.clone();
    let walker = WalkDir::new(root)
        .skip_hidden(false)
        .follow_links(false)
        .process_read_dir(move |_depth, _path, _state, children| {
            children.retain(|c| match c {
                Ok(e) => !ex.contains(&e.path()),
                Err(_) => true,
            });
        });

    for entry in walker {
        match entry {
            Ok(e) => match e.metadata() {
                Ok(md) => m.add(&md, seen),
                Err(err) => m.error(err.path(), err.io_error()),
            },
            Err(err) => m.error(err.path(), err.io_error()),
        }
    }
    m
}

/// A rebuildable folder inside a project (node_modules, Rust target/).
#[derive(Debug, Clone)]
pub struct ProjectDir {
    pub path: PathBuf,
    /// Days since anything at the project's top level changed.
    pub last_touched_days: Option<u64>,
}

/// Bundles that look like folders but must be treated as one item.
fn is_bundle(name: &str) -> bool {
    const EXT: [&str; 8] = [
        ".app", ".photoslibrary", ".musiclibrary", ".tvlibrary", ".xcarchive", ".bundle", ".framework", ".photolibrary",
    ];
    EXT.iter().any(|e| name.ends_with(e))
}

pub(crate) fn is_build_dir(dir: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else { return false };
    let parent = dir.parent().unwrap_or(dir);
    match name {
        "node_modules" => true,
        "target" => parent.join("Cargo.toml").exists() || parent.join("pom.xml").exists(),
        _ => false,
    }
}

fn last_touched_days(project: &Path) -> Option<u64> {
    let mut newest: Option<SystemTime> = None;
    for e in fs::read_dir(project).ok()?.flatten() {
        let name = e.file_name();
        if name == "node_modules" || name == "target" || name == ".git" {
            continue;
        }
        if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
            newest = Some(newest.map_or(t, |n| n.max(t)));
        }
    }
    let age = SystemTime::now().duration_since(newest?).ok()?;
    Some(age.as_secs() / 86_400)
}

/// Find node_modules and Rust/Maven target folders under `root`.
/// Skips hidden folders, app bundles, and everything in `exclude`.
pub fn find_project_dirs(root: &Path, exclude: &PathSet) -> (Vec<ProjectDir>, Vec<PathBuf>) {
    let ex = exclude.clone();
    let found: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let found_in = found.clone();
    let walker = WalkDir::new(root)
        .skip_hidden(true)
        .follow_links(false)
        .process_read_dir(move |_depth, _path, _state, children| {
            children.retain(|c| match c {
                Ok(e) => !ex.contains(&e.path()),
                Err(_) => true,
            });
            for e in children.iter_mut().flatten() {
                if !e.file_type.is_dir() {
                    continue;
                }
                let path = e.path();
                let name = e.file_name.to_string_lossy();
                if is_bundle(&name) {
                    e.read_children = None;
                } else if is_build_dir(&path) {
                    e.read_children = None;
                    found_in.lock().unwrap().push(path);
                }
            }
        });

    let mut denied = Vec::new();
    for entry in walker {
        if let Err(err) = entry {
            if err.io_error().map(|e| e.kind() == io::ErrorKind::PermissionDenied).unwrap_or(false) {
                if let Some(p) = err.path() {
                    denied.push(p.to_path_buf());
                }
            }
        }
    }

    let mut dirs: Vec<_> = std::mem::take(&mut *found.lock().unwrap());
    dirs.sort();
    let out = dirs
        .into_iter()
        .map(|path| {
            let last = path.parent().and_then(last_touched_days);
            ProjectDir { path, last_touched_days: last }
        })
        .collect();
    (out, denied)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rc-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn hard_links_count_once() {
        let d = tmp("hardlink");
        fs::write(d.join("a"), vec![7u8; 64 * 1024]).unwrap();
        fs::hard_link(d.join("a"), d.join("b")).unwrap();
        let mut seen = Seen::default();
        let m = measure(&d, &Arc::default(), &mut seen);
        assert_eq!(m.files, 1);
        assert!(m.bytes >= 64 * 1024 && m.bytes < 2 * 64 * 1024, "bytes = {}", m.bytes);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn excluded_paths_are_skipped() {
        let d = tmp("exclude");
        fs::create_dir_all(d.join("skip")).unwrap();
        fs::write(d.join("skip/big"), vec![1u8; 256 * 1024]).unwrap();
        fs::write(d.join("keep"), vec![1u8; 4096]).unwrap();
        let ex: PathSet = Arc::new([d.join("skip")].into_iter().collect());
        let m = measure(&d, &ex, &mut Seen::default());
        assert_eq!(m.files, 1);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn finds_build_dirs_only_with_manifest() {
        let d = tmp("projects");
        fs::create_dir_all(d.join("web/node_modules/left-pad/node_modules")).unwrap();
        fs::create_dir_all(d.join("rusty/target/debug")).unwrap();
        fs::write(d.join("rusty/Cargo.toml"), "").unwrap();
        fs::create_dir_all(d.join("notes/target")).unwrap();
        let (found, _) = find_project_dirs(&d, &Arc::default());
        let paths: Vec<_> = found.iter().map(|p| p.path.strip_prefix(&d).unwrap().to_path_buf()).collect();
        assert_eq!(paths, vec![PathBuf::from("rusty/target"), PathBuf::from("web/node_modules")]);
        fs::remove_dir_all(d).unwrap();
    }
}
