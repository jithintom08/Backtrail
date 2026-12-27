# Rustic GUI

A native desktop GUI for browsing and navigating **restic / rustic** backup repositories, built in pure Rust with **`rustic_core`**, **`rustic_backend`**, **GPUI**, and **`gpui-component`**.

## Features

- **Multiple Backup Locations**: Configure, edit, persist, and switch between multiple repositories (local paths, `rest:`, `rclone:`, `opendal:`, S3, SFTP) with password or password-file support and optional `key=value` backend options.
  - Configuration is stored in your OS config directory (`%APPDATA%\rustic-gui\config\repositories.toml` on Windows).
- **Snapshot Listing & Filtering**: Lists all snapshots newest-first with short ID, timestamp, host/user, paths, tags, and summary stats, plus instant search/filtering.
- **Snapshot Tree Navigation & Metadata Inspector**:
  - Click any snapshot to browse its directory tree using `rustic_core`'s tree-indexed backend (`to_indexed_ids` + `get_tree`).
  - Click folders to drill down, use the breadcrumb bar or Up button to jump back, and filter files inside the current directory.
  - Select any file/symlink to inspect its full path, exact byte size, modification time, Unix permissions, owner/group, and symlink target.
- **Dark / Light Theme Toggle** and background async loading so the UI never freezes while indexing repositories.

## Project Structure

- `src/config.rs` — Multi-repository TOML configuration (`AppConfig`, `RepoConfig`, backend option parser)
- `src/rustic_service.rs` — Thread-safe wrapper over `rustic_core` & `rustic_backend` (open/index repo, list snapshots, list directory trees, format metadata) + end-to-end unit test
- `src/ui.rs` — 3-pane GPUI desktop interface (Backup Locations sidebar, Snapshots list, File Browser + Metadata Inspector, Add/Edit Location modal)
- `src/main.rs` — GPUI `Application` & `gpui_component::Root` bootstrap

## Building & Running on Windows

### Prerequisites
- Rust stable toolchain (`rustc` / `cargo`)
- **Visual Studio Build Tools** with both:
  1. **MSVC C++ build tools** (`link.exe`)
  2. **Windows 10 or Windows 11 SDK** (provides `kernel32.lib` and Windows import libraries)

> If `cargo build` reports `LNK1181: cannot open input file 'kernel32.lib'`, open **Visual Studio Installer → Modify** on your Build Tools installation and check **Windows 11 SDK** under **Desktop development with C++** (or Individual Components).

### Run
```powershell
cargo run
```

### Run Unit Tests
```powershell
cargo test
```
