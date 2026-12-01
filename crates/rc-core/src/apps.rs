//! Which apps are open, so their caches aren't cleaned out from under them.

use std::process::Command;

#[derive(Debug, Clone)]
pub struct RunningApp {
    pub name: String,
    pub bundle_id: String,
}

/// Apps and agents currently running, from `lsappinfo`. Empty if it can't be read.
pub fn running_apps() -> Vec<RunningApp> {
    let Ok(out) = Command::new("/usr/bin/lsappinfo").arg("list").output() else { return Vec::new() };
    parse_lsappinfo(&String::from_utf8_lossy(&out.stdout))
}

fn parse_lsappinfo(text: &str) -> Vec<RunningApp> {
    let mut apps = Vec::new();
    let mut name: Option<String> = None;
    for line in text.lines() {
        let t = line.trim_start();
        // ` 5) "Claude" ASN:...`
        if let Some(rest) = t.split_once(") \"").map(|(_, r)| r) {
            if t.split_once(')').is_some_and(|(n, _)| n.chars().all(|c| c.is_ascii_digit())) {
                name = rest.split_once('"').map(|(n, _)| n.to_string());
                continue;
            }
        }
        if let Some(rest) = t.strip_prefix("bundleID=\"") {
            if let (Some(n), Some((bid, _))) = (name.take(), rest.split_once('"')) {
                apps.push(RunningApp { name: n, bundle_id: bid.to_string() });
            }
        }
    }
    apps
}

/// The running app a cache/log folder named `folder` probably belongs to.
pub fn owner<'a>(folder: &str, apps: &'a [RunningApp]) -> Option<&'a RunningApp> {
    let f = folder.to_lowercase();
    apps.iter().find(|a| {
        let bid = a.bundle_id.to_lowercase();
        if f == bid || f.starts_with(&format!("{bid}.")) || f == a.name.to_lowercase() {
            return true;
        }
        // "Google" folder for com.google.Chrome. Too broad for Apple's own daemons.
        let vendor = bid.split('.').nth(1).unwrap_or("");
        !f.contains('.') && f != "apple" && !vendor.is_empty() && f == vendor
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = " 5) \"Google Chrome\" ASN:0x0-0xf00f: \n    bundleID=\"com.google.Chrome\"\n 6) \"universalaccessd\" ASN:0x0-0x8008: \n    bundleID=[ NULL ] \n 7) \"Spotify\" ASN:1:\n    bundleID=\"com.spotify.client\"\n";

    #[test]
    fn parses_and_matches() {
        let apps = parse_lsappinfo(SAMPLE);
        assert_eq!(apps.len(), 2);
        assert_eq!(owner("Google", &apps).unwrap().name, "Google Chrome");
        assert_eq!(owner("com.spotify.client", &apps).unwrap().name, "Spotify");
        assert!(owner("Homebrew", &apps).is_none());
        assert!(owner("com.apple.Safari", &apps).is_none());
    }
}
