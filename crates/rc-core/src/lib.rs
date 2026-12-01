//! RayCleaner core: disk scanning and cleaning.
//!
//! Scanning (`scan`, `top`) is read-only: it walks known locations, matches them
//! against `rules.json`, and reports allocated sizes. Only `clean` changes files,
//! and it re-checks every path against its rule before removing anything.

pub mod apps;
pub mod clean;
pub mod disk;
pub mod fmt;
pub mod rules;
pub mod scan;
pub mod walk;

pub use disk::{disk_info, DiskInfo};
pub use clean::{clean, CleanReport, Outcome, Target};
pub use rules::{builtin_rules, CleanMode, Kind, Risk, Rule};
pub use scan::{scan, top, CategoryResult, Item, ScanReport};

use std::path::PathBuf;

/// The current user's home folder.
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .expect("HOME is not set")
}
