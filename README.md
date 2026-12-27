<p align="center">
  <img src="assets/backtrail.png" alt="Backtrail logo" width="96" />
</p>

<h1 align="center">Backtrail</h1>

A fast, native desktop GUI for monitoring, browsing, comparing, and mounting **restic / rustic** backup repositories — built in pure Rust with **`rustic_core`**, **`rustic_backend`**, **GPUI**, and **`gpui-component`**.

## Features

### Monitoring Dashboard
- **At-a-glance Backup Health**: Color-coded freshness status across all configured locations (**Healthy** < 24h, **Aging** 1–7 days, **Stale / Error** > 7 days or backup read errors).
- **KPI Summary Strip**: Total backup locations, healthy count, locations needing attention, and total snapshots.
- **Location Health Cards**: Snapshot count, latest backup size, covered host pills, last snapshot timestamp, delta stats (`+new • ~changed • +packed`), and a **14-day activity sparkline** so missed nightly backups stand out immediately.
- **Lightweight & Index-Free**: Dashboard health checks only read snapshot metadata (`get_all_snapshots()`), never downloading pack files or repository indexes.
- **Controlled Concurrency & Startup Toggle**: Caps automatic health checks to 2 concurrent repos and includes a persisted **Auto-check on startup** toggle.

### Multiple Backup Locations & Secure Storage
- **Dynamic Backend Selector**: Choose a backend type from the dropdown in **Add / Edit Location** to see only the relevant fields:
  - **Local Folder**
  - **Backblaze B2 (Native)** (`opendal:b2`)
  - **S3 / B2 S3-Compatible** (`opendal:s3`)
  - **REST Server** (`rest:`)
  - **Rclone Remote** (`rclone:`)
  - **Custom / Advanced URI** (`key=value` options)
- **OS Credential Manager Security**: Repository passwords and secret backend keys (`application_key`, `secret_access_key`, tokens) are stored in **Windows Credential Manager** (or macOS Keychain / Linux Secret Service via `keyring`). Non-sensitive metadata is saved to:
  - Windows: `%APPDATA%\rustic-gui\rustic-gui\config\repositories.toml`
  - Existing plain-text secrets are migrated automatically on load.

### Snapshot Browser, Restore & Compare
- **Resizable 3-Pane Workspace**: Drag dividers between **Backup Locations**, **Snapshots**, and **File Browser**.
- **Virtualized Lists (`uniform_list`)**: Smooth scrolling even with thousands of snapshots or files in a directory.
- **Two-Phase Progressive Open**: Shows the snapshot list immediately while indexing trees in the background, paired with a non-jumping header progress bar.
- **In-Memory Caching**: Switching locations or revisiting folders is instant; use **Refresh** to reload from the backend.
- **Host Filter Pills & Search**: Filter snapshots by host, ID, tag, user, timestamp, or path; filter files inside the active folder.
- **File Metadata & Actions**: Inspect full path, exact byte size, modified time, Unix permissions, owner/group, and symlink target — with **Copy Path**, **Open File** (extracts to temp and opens with the default system app), **Restore File**, and **Download Folder** (via native folder picker).
- **Compare Snapshots (Diff)**: Click **Diff** on a snapshot and **vs** on another to compare them using content-addressed `TreeId` hash skipping (`O(1)` skip for unchanged subtrees). Filter by **All / Added / Modified / Removed**, search paths, and swap **A ↔ B**.

### Built-in WebDAV Server & Direct Drive Mounting
- Click **WebDAV** in the header after connecting to a repository to start a local read-only WebDAV server (`http://127.0.0.1:8088/`) serving all snapshots under `/<hostname>/latest/` and `/<hostname>/<timestamp>_<id>/`.
- Supports `OPTIONS`, `PROPFIND`, `HEAD`, `GET` (with HTTP `Range` seeking), and HTML directory browsing in any web browser.
- **One-Click Mount Drive (Windows)**: Maps the first free drive letter (`Z:`–`M:`) via `net use` and opens File Explorer directly. Automatically unmounts when stopping WebDAV or exiting.

### UI Polish
- **Light & Dark Themes**: Defaults to Light UI with a persisted Dark/Light toggle.
- **Embedded SVG Icons**: File-type icons (folders, symlinks, documents, code, images, archives) and crisp UI iconography.
- **No Console Window on Windows**: Release builds use `windows_subsystem = "windows"`.

## Keyboard Shortcuts (Browser View)

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+F` | Focus active filter input |
| `Up` / `Down` | Move selection through file list |
| `Enter` | Open selected folder or file |
| `Backspace` | Go up one directory |

## Project Structure

```text
src/
├── main.rs            # GPUI Application bootstrap, theme init, Windows subsystem config
├── assets.rs          # Embedded SVG icon bundle (AssetSource)
├── config.rs          # Multi-repo TOML config + OS Credential Manager secret storage
├── dashboard.rs       # Backup health summary & freshness status calculations
├── rustic_service.rs  # rustic_core wrapper (progressive open, tree browse, diff, extract/restore, progress)
├── webdav.rs          # Local read-only WebDAV server & Windows drive mount/unmount
└── ui.rs              # Dashboard, resizable Browser, Compare modal, and Add/Edit Location modal
```

## Building & Running on Windows

### Prerequisites
- Rust stable toolchain (`rustc` / `cargo`)
- **Visual Studio Build Tools** with:
  1. **MSVC C++ build tools** (`link.exe`)
  2. **Windows 10 or Windows 11 SDK** (`kernel32.lib`)

### Build & Run
Run from a **Developer PowerShell for VS** (or after running `vcvars64.bat`):

```powershell
# Run tests
cargo test

# Build optimized release binary (no CMD console window)
cargo build --release

# Launch
.\target\release\backtrail.exe
```

### Free Windows Builds with GitHub Actions
The repository includes [`.github/workflows/windows-build.yml`](.github/workflows/windows-build.yml), which builds `backtrail-windows-x86_64.zip` on `windows-latest` runners automatically:
- Every push to `main`/`master` or pull request uploads a downloadable artifact in the **Actions** tab.
- Pushing a version tag (e.g. `git tag v0.1.0 && git push origin v0.1.0`) creates a **GitHub Release** with the zip attached.

## WebDAV Drive Mounting Note (Windows)
Direct drive letter mounting requires the built-in Windows **WebClient** service (`services.msc` → **WebClient**). If it is disabled, you can still open the WebDAV URL in your browser or copy the URL for any WebDAV client.

## Windows SmartScreen Note
Prebuilt binaries from GitHub Releases are not signed with a paid EV code-signing certificate, so Windows Defender SmartScreen may display *"Windows protected your PC"* on first launch. You can verify the downloaded archive against `SHA256SUMS.txt` attached to each release (or build from source locally).

## Security & Contributing
- See [SECURITY.md](SECURITY.md) for how credentials are stored and how to privately report security issues.
- See [CONTRIBUTING.md](CONTRIBUTING.md) for local development and PR guidelines.

## License

This project is licensed under the [MIT License](LICENSE).
