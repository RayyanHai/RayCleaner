// RayCleaner desktop app. Scans, shows results, and cleans what you pick.
// Every clean request is re-checked against its rule in rc-core before anything is removed.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use tauri::{AppHandle, Emitter};

/// Run a full scan off the UI thread, streaming the current rule name as `scan-progress`.
#[tauri::command]
async fn scan(app: AppHandle) -> Result<rc_core::ScanReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let home = rc_core::home_dir();
        let mut progress = |name: &str| {
            let _ = app.emit("scan-progress", name);
        };
        rc_core::scan(&rc_core::builtin_rules(), &home, &mut progress)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Clean the picked targets, streaming each item as `clean-progress`.
/// With `dry_run`, only measures what would go.
#[tauri::command]
async fn clean(app: AppHandle, targets: Vec<rc_core::Target>, dry_run: bool) -> Result<rc_core::CleanReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let home = rc_core::home_dir();
        let mut progress = |path: &str| {
            let _ = app.emit("clean-progress", path);
        };
        rc_core::clean(&rc_core::builtin_rules(), &home, &targets, dry_run, &mut progress)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Biggest children of a folder ("~" or "~/..." paths allowed).
#[tauri::command]
async fn top(path: String) -> Result<Vec<rc_core::Item>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let home = rc_core::home_dir();
        let dir = rc_core::rules::expand(&path, &home);
        rc_core::top(&dir, &home).0
    })
    .await
    .map_err(|e| e.to_string())
}

/// Show a path in Finder. Does not modify anything.
#[tauri::command]
fn reveal(path: String) -> Result<(), String> {
    let home = rc_core::home_dir();
    let p = rc_core::rules::expand(&path, &home);
    std::process::Command::new("open").arg("-R").arg(p).spawn().map(|_| ()).map_err(|e| e.to_string())
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![scan, clean, top, reveal])
        .run(tauri::generate_context!())
        .expect("error while running RayCleaner");
}
