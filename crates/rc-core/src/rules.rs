use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    /// Comes back on its own. Can be pre-selected for Quick Clean.
    Safe,
    /// Probably not needed, but a person decides.
    Review,
    /// Shown for information only. Never offered for cleaning.
    Keep,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Measure each listed folder.
    Paths,
    /// Top-level files in a folder with matching extensions.
    Downloads,
    /// Find node_modules / Rust target folders under the listed roots.
    Projects,
}

/// What RayCleaner may do with a rule's items.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum CleanMode {
    /// Never touched by RayCleaner; the person follows `how_to_clean`. The default,
    /// so a new rule can't become deletable by accident.
    #[default]
    Manual,
    /// Deleted for good. Only for things that come back on their own.
    Delete,
    /// Moved to the Trash. Space returns once the Trash is emptied.
    Trash,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub risk: Risk,
    pub regenerates: bool,
    #[serde(default)]
    pub clean: CleanMode,
    pub note: String,
    pub how_to_clean: String,
    pub kind: Kind,
    pub paths: Vec<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct RuleFile {
    pub version: u32,
    pub rules: Vec<Rule>,
}

const BUILTIN: &str = include_str!("../rules.json");

/// Rules shipped inside the binary.
pub fn builtin_rules() -> Vec<Rule> {
    serde_json::from_str::<RuleFile>(BUILTIN)
        .expect("built-in rules.json is valid")
        .rules
}

/// Expand a leading `~` to the home folder.
pub fn expand(p: &str, home: &Path) -> PathBuf {
    if p == "~" {
        home.to_path_buf()
    } else if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_rules_parse_and_ids_are_unique() {
        let rules = builtin_rules();
        assert!(!rules.is_empty());
        let mut ids: Vec<_> = rules.iter().map(|r| r.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), rules.len());
    }

    #[test]
    fn expands_tilde() {
        let h = Path::new("/Users/x");
        assert_eq!(expand("~", h), PathBuf::from("/Users/x"));
        assert_eq!(expand("~/Library", h), PathBuf::from("/Users/x/Library"));
        assert_eq!(expand("/tmp", h), PathBuf::from("/tmp"));
    }
}
