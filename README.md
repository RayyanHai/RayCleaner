# RayCleaner

An open-source Mac storage cleaner: scan your disk, see what's taking space, clean the safe stuff in one click, and review the rest with AI help.

**Status: v1.** Scans, then cleans what you pick. You always confirm before anything is removed.

## Layout

| Crate | What it is |
|---|---|
| `crates/rc-core` | The engine. Walks the disk, matches folders against `rules.json`, reports sizes. `clean` is the only code that removes files. |
| `crates/rc-cli` | `rc`, a command-line front end for the engine. |
| `crates/rc-app` | The desktop app (Tauri 2). Calls `rc-core` directly. UI lives in `ui/`. |

Cleanup rules live in [`crates/rc-core/rules.json`](crates/rc-core/rules.json). Each rule has a risk level:

- `safe`: comes back on its own (caches, logs, build data). Goes in Quick Clean.
- `review`: probably not needed, but a person decides (node_modules, Docker, old device support).
- `keep`: shown for information only, never offered for cleaning (iPhone backups).

Each rule also has a `clean` mode, and the default is `manual`:

- `delete`: removed for good. Only for things that come back on their own (caches, logs, node_modules).
- `trash`: moved to the Trash with macOS's `trash` command (Xcode archives, Mail attachments, installers). Space returns once you empty the Trash.
- `manual`: RayCleaner never touches it and shows you how to clean it yourself (Docker, simulators, the Trash itself, iPhone backups).

## Safety

Every clean request names a rule and a path, and `rc-core` checks it again before removing anything:

- The rule must exist, must not be `keep`, and must not be `manual`.
- The path must be an item directly inside one of the rule's folders, never the folder itself. Project rules only accept real `node_modules` or Rust `target` folders. Installer rules only accept matching file types in `~/Downloads`.
- These are always refused: anything outside your home folder, `..`, symlinks anywhere on the path, cloud-synced folders, and folders another rule owns.
- Caches and logs of apps that are open are skipped, unless you tick them yourself.
- Failures don't stop the run. Each item reports what was freed and why it was skipped.

Tests use temporary folders only (`cargo test -p rc-core`).

## Run it

```bash
cargo run --release -p rc-cli --bin rc -- scan        # full scan
cargo run --release -p rc-cli --bin rc -- scan --json # machine-readable report
cargo run --release -p rc-cli --bin rc -- top ~/Library
cargo run --release -p rc-cli --bin rc -- clean --quick          # dry run: what Quick Clean would remove
cargo run --release -p rc-cli --bin rc -- clean --quick --yes    # actually clean
cargo run --release -p rc-cli --bin rc -- clean project_build_dirs:~/old/app/node_modules --yes
cargo run -p rc-app                                   # desktop app
cargo test --workspace
```

## How sizes are counted

- Space actually used on disk (`blocks × 512`), the same number `du` gives. Verified against `du` on several folders.
- Symlinks are never followed. Hard-linked files are counted once.
- Each folder is counted by its most specific rule only, so `~/Library/Caches/Homebrew` isn't also counted in "App caches".
- APFS clones (Finder copies on the same disk) may be counted twice. Fixing that is on the roadmap.
- iCloud Drive and other cloud folders are skipped, because walking them can trigger downloads.

## Permissions

Some folders (Trash, Mail, Messages) need **Full Disk Access**. Without it the scan still runs and lists what it couldn't read. macOS ties this permission to the app's code signature, so unsigned dev builds lose it on every rebuild.

## Roadmap

1. ✅ Engine + CLI
2. ✅ Desktop shell: Overview, Quick Clean, Review, Space Map
3. ✅ Cleaning: delete or Trash per rule, confirm dialog, open-app protection
4. History log of what was cleaned
5. Duplicates and similar photos
6. AI review reasons (file metadata only, never contents)

See `docs/` for the research and feature map.
