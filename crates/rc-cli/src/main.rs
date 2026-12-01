//! `rc` — RayCleaner command line. `scan`, `top` and `rules` are read-only;
//! `clean` is a dry run unless you pass `--yes`.

use clap::{Parser, Subcommand};
use rc_core::{builtin_rules, fmt::bytes, home_dir, CleanMode, Risk, Target};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "rc", version, about = "RayCleaner: see what's taking space on your Mac, and clean it")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scan your home folder for junk and things worth reviewing.
    Scan {
        /// Print the full report as JSON.
        #[arg(long)]
        json: bool,
        /// Items to show per category.
        #[arg(short = 'n', long, default_value_t = 3)]
        items: usize,
    },
    /// Show the biggest folders inside a folder (defaults to your home folder).
    Top {
        path: Option<PathBuf>,
        #[arg(short = 'n', long, default_value_t = 15)]
        count: usize,
        #[arg(long)]
        json: bool,
    },
    /// List the built-in cleanup rules.
    Rules,
    /// Clean categories or single items. Shows what would go unless you pass --yes.
    ///
    /// TARGET is a rule id (every item, minus caches of open apps) or
    /// RULE:PATH for one item, e.g. `logs` or `project_build_dirs:~/code/app/node_modules`.
    Clean {
        targets: Vec<String>,
        /// Every safe category (what the app calls Quick Clean).
        #[arg(long)]
        quick: bool,
        /// Actually clean. Without it nothing changes.
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
    },
}

fn main() {
    let cli = Cli::parse();
    let home = home_dir();
    match cli.cmd {
        Cmd::Scan { json, items } => {
            let tty = std::io::stderr().is_terminal();
            let mut progress = |name: &str| {
                if tty {
                    eprint!("\r\x1b[2KScanning: {name}…");
                    let _ = std::io::stderr().flush();
                }
            };
            let report = rc_core::scan(&builtin_rules(), &home, &mut progress);
            if tty {
                eprint!("\r\x1b[2K");
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                print_report(&report, items);
            }
        }
        Cmd::Top { path, count, json } => {
            let dir = path.unwrap_or_else(|| home.clone());
            let (items, denied) = rc_core::top(&dir, &home);
            if json {
                println!("{}", serde_json::json!({ "items": items, "denied": denied }));
                return;
            }
            let total: u64 = items.iter().map(|i| i.bytes).sum();
            println!("Biggest items in {} ({} total)\n", dir.display(), bytes(total));
            for i in items.iter().take(count) {
                let pct = if total > 0 { i.bytes as f64 * 100.0 / total as f64 } else { 0.0 };
                println!("  {:>9}  {:>5.1}%  {}", bytes(i.bytes), pct, i.path);
            }
            if !denied.is_empty() {
                println!("\n  Partial: {} folders unreadable (needs Full Disk Access).", denied.len());
            }
        }
        Cmd::Rules => {
            for r in builtin_rules() {
                let lower = |s: String| s.to_lowercase();
                println!("{:<24} {:<7} {:<7} {}", r.id, lower(format!("{:?}", r.risk)), lower(format!("{:?}", r.clean)), r.name);
            }
        }
        Cmd::Clean { targets, quick, yes, json } => {
            let rules = builtin_rules();
            let mut list: Vec<Target> = targets
                .iter()
                .map(|t| match t.split_once(':') {
                    Some((rule, path)) => Target { rule: rule.into(), path: Some(path.into()), skip: vec![] },
                    None => Target { rule: t.clone(), path: None, skip: vec![] },
                })
                .collect();
            if quick {
                list.extend(
                    rules
                        .iter()
                        .filter(|r| r.risk == Risk::Safe && r.clean != CleanMode::Manual)
                        .map(|r| Target { rule: r.id.clone(), path: None, skip: vec![] }),
                );
            }
            if list.is_empty() {
                eprintln!("Nothing to clean. Pass rule ids, RULE:PATH, or --quick. See `rc rules`.");
                std::process::exit(2);
            }
            let report = rc_core::clean(&rules, &home, &list, !yes, &mut |_| {});
            if json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
                return;
            }
            for o in &report.outcomes {
                let tag = match (o.ok, o.mode) {
                    (false, _) => "skip ",
                    (true, CleanMode::Trash) => "trash",
                    _ => "del  ",
                };
                let why = o.error.as_deref().map(|e| format!("  ({e})")).unwrap_or_default();
                println!("  {tag} {:>9}  {}{why}", bytes(o.bytes), o.path);
            }
            for s in &report.skipped_in_use {
                println!("  open  {:>9}  {s}", "");
            }
            let verb = if report.dry_run { "Would free" } else { "Freed" };
            println!("\n{verb} {}", bytes(report.freed_bytes));
            if report.trashed_bytes > 0 {
                let t = if report.dry_run { "would move" } else { "moved" };
                println!("…and {t} {} to the Trash (freed when you empty it)", bytes(report.trashed_bytes));
            }
            if report.dry_run {
                println!("Dry run: nothing changed. Add --yes to clean. Deleted items don't go to the Trash.");
            }
        }
    }
}

fn print_report(r: &rc_core::ScanReport, n: usize) {
    println!("RayCleaner scan of {}  ({:.1} s)\n", r.home, r.elapsed_ms as f64 / 1000.0);
    if let Some(d) = &r.disk {
        let pct = d.free_percent();
        let flag = if pct < 10.0 { "  ⚠ under 10% free: macOS will feel this" } else { "" };
        println!("Disk: {} free of {} ({:.0}%){}\n", bytes(d.free), bytes(d.total), pct, flag);
    }

    let groups = [
        (Risk::Safe, "QUICK CLEAN — comes back on its own", r.quick_clean_bytes),
        (Risk::Review, "REVIEW — probably not needed, you decide", r.review_bytes),
        (Risk::Keep, "KEEP — shown for info, never cleaned", 0),
    ];
    for (risk, title, total) in groups {
        let mut cats: Vec<_> = r.categories.iter().filter(|c| c.risk == risk && c.bytes > 0).collect();
        if cats.is_empty() {
            continue;
        }
        cats.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        if total > 0 {
            println!("{title}  ·  {}", bytes(total));
        } else {
            println!("{title}");
        }
        for c in cats {
            println!("  {:>9}  {}", bytes(c.bytes), c.name);
            for i in c.items.iter().take(n) {
                let age = i.last_touched_days.map(|d| format!("  (touched {d} d ago)")).unwrap_or_default();
                println!("  {:>9}    └ {}{}", bytes(i.bytes), i.path, age);
            }
            if c.item_count > n && n > 0 {
                println!("  {:>9}    └ …and {} more", "", c.item_count - n);
            }
        }
        println!();
    }

    if !r.denied.is_empty() {
        println!("Partial scan: {} folders were unreadable. Grant Full Disk Access to your terminal to include them:", r.denied.len());
        for d in r.denied.iter().take(5) {
            println!("  {d}");
        }
        if r.denied.len() > 5 {
            println!("  …and {} more", r.denied.len() - 5);
        }
        println!();
    }
    if !r.skipped_cloud.is_empty() {
        println!("Skipped cloud folders (scanning them can trigger downloads): {}", r.skipped_cloud.join(", "));
    }
    println!("Sizes are space used on disk. APFS clones (Finder copies) may be counted twice. Nothing was deleted; use `rc clean` to clean.");
}
