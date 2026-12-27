use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use rustic_backend::BackendOptions;
use rustic_core::repofile::{Node, NodeType, SnapshotFile};
use rustic_core::{
    CredentialOptions, Credentials, IndexedFullStatus, IndexedIdsStatus, LocalDestination,
    LsOptions, OpenStatus, Progress, ProgressBars, ProgressType, Repository, RepositoryOptions,
    RestoreOptions, RusticProgress, TreeId,
};

use crate::config::RepoConfig;

/// Snapshot of current `rustic_core` background operation progress for the UI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgressSnapshot {
    pub active: bool,
    pub title: String,
    pub current: u64,
    pub total: Option<u64>,
    pub is_bytes: bool,
}

/// Thread-safe progress receiver implementing `rustic_core::ProgressBars`.
#[derive(Clone, Debug, Default)]
pub struct SharedProgress(Arc<Mutex<ProgressSnapshot>>);

impl SharedProgress {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> ProgressSnapshot {
        self.0
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_manual(&self, title: impl Into<String>) {
        if let Ok(mut g) = self.0.lock() {
            g.active = true;
            g.title = title.into();
            g.current = 0;
            g.total = None;
            g.is_bytes = false;
        }
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.0.lock() {
            g.active = false;
            g.title.clear();
            g.current = 0;
            g.total = None;
            g.is_bytes = false;
        }
    }
}

#[derive(Debug)]
struct GuiProgressHandle {
    state: Arc<Mutex<ProgressSnapshot>>,
}

impl RusticProgress for GuiProgressHandle {
    fn is_hidden(&self) -> bool {
        false
    }

    fn set_length(&self, len: u64) {
        if let Ok(mut g) = self.state.lock() {
            g.total = if len > 0 { Some(len) } else { None };
        }
    }

    fn set_title(&self, title: &str) {
        if let Ok(mut g) = self.state.lock() {
            if !title.is_empty() {
                g.title = title.to_string();
            }
        }
    }

    fn inc(&self, inc: u64) {
        if let Ok(mut g) = self.state.lock() {
            g.current = g.current.saturating_add(inc);
        }
    }

    fn finish(&self) {
        if let Ok(mut g) = self.state.lock() {
            if let Some(total) = g.total {
                g.current = total;
            }
        }
    }
}

impl ProgressBars for SharedProgress {
    fn progress(&self, progress_type: ProgressType, prefix: &str) -> Progress {
        if let Ok(mut g) = self.0.lock() {
            g.active = true;
            if !prefix.is_empty() {
                g.title = prefix.to_string();
            }
            g.current = 0;
            g.total = None;
            g.is_bytes = matches!(progress_type, ProgressType::Bytes);
        }
        Progress::new(GuiProgressHandle {
            state: self.0.clone(),
        })
    }
}

/// An opened (not yet tree-indexed) repository handle — enough to list snapshots fast.
pub struct UnindexedRepo {
    pub repo_id: String,
    pub repo_name: String,
    inner: Repository<OpenStatus>,
}

/// An opened, tree-indexed rustic/restic repository handle.
#[derive(Clone)]
pub struct OpenedRepo {
    pub repo_id: String,
    #[allow(dead_code)]
    pub repo_name: String,
    inner: Arc<Repository<IndexedIdsStatus>>,
}

/// UI-friendly metadata for a snapshot.
#[derive(Clone, Debug)]
pub struct SnapshotInfo {
    pub id: String,
    pub short_id: String,
    pub tree_id: TreeId,
    pub time_display: String,
    pub timestamp_secs: i64,
    pub hostname: String,
    pub username: String,
    pub label: String,
    pub paths: Vec<String>,
    pub tags: Vec<String>,
    pub total_files: Option<u64>,
    pub total_bytes: Option<u64>,
    pub files_new: Option<u64>,
    pub files_changed: Option<u64>,
    pub data_added_packed: Option<u64>,
    pub error_count: u64,
}

/// Type of a node inside a snapshot directory tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    File,
    Symlink,
    Other(String),
}

/// UI-friendly representation of a file/folder inside a snapshot tree.
#[derive(Clone, Debug)]
pub struct BrowserEntry {
    pub name: String,
    pub full_path: String,
    pub kind: EntryKind,
    pub size: u64,
    pub mtime_display: String,
    pub mode_display: String,
    pub user: String,
    pub group: String,
    pub symlink_target: Option<String>,
    pub subtree: Option<TreeId>,
}

/// Phase 1 (fast): Opens a repository without downloading the tree index yet.
pub fn open_repository_fast(cfg: &RepoConfig, progress: SharedProgress) -> Result<UnindexedRepo> {
    let mut backend_opts = BackendOptions::default().repository(cfg.repository.clone());
    if !cfg.options.is_empty() {
        backend_opts = backend_opts.options(cfg.options.clone());
    }

    let backends = backend_opts
        .to_backends()
        .with_context(|| format!("Failed to initialize backend for '{}'", cfg.repository))?;

    let mut cred_opts = CredentialOptions::default();
    if let Some(ref pw) = cfg.password {
        if !pw.is_empty() {
            cred_opts = cred_opts.password(pw.clone());
        }
    }
    if let Some(ref pw_file) = cfg.password_file {
        if !pw_file.trim().is_empty() {
            cred_opts = cred_opts.password_file(PathBuf::from(pw_file.trim()));
        }
    }

    let credentials: Credentials = cred_opts
        .credentials()
        .context("Failed to resolve repository credentials")?
        .context("No password or password file configured for this repository")?;

    // Uses rustic's persistent local disk cache by default (`no_cache: false`)
    let repo_opts = RepositoryOptions::default();
    let repo = Repository::new_with_progress(&repo_opts, &backends, progress)
        .context("Failed to create repository handle")?
        .open(&credentials)
        .context("Failed to open repository (check path and password)")?;

    Ok(UnindexedRepo {
        repo_id: cfg.id.clone(),
        repo_name: cfg.name.clone(),
        inner: repo,
    })
}

impl UnindexedRepo {
    /// Lists all snapshots in the repository without needing the tree index.
    pub fn list_snapshots(&self) -> Result<Vec<SnapshotInfo>> {
        let mut snaps = self
            .inner
            .get_all_snapshots()
            .context("Failed to read snapshots from repository")?;

        snaps.sort_by(|a, b| b.time.cmp(&a.time));

        Ok(snaps.into_iter().map(snapshot_to_info).collect())
    }

    /// Phase 2: Downloads/loads the tree index so snapshot directories can be browsed.
    pub fn into_indexed(self) -> Result<OpenedRepo> {
        let indexed = self
            .inner
            .to_indexed_ids()
            .context("Failed to index repository trees")?;

        Ok(OpenedRepo {
            repo_id: self.repo_id,
            repo_name: self.repo_name,
            inner: Arc::new(indexed),
        })
    }
}

/// An opened, fully data-indexed repository handle used for opening/restoring files & folders.
#[derive(Clone)]
pub struct FullRepo {
    inner: Arc<Repository<IndexedFullStatus>>,
}

/// Lazily opens a fully indexed repository for file extraction and directory restore.
pub fn open_full_repository(cfg: &RepoConfig, progress: SharedProgress) -> Result<FullRepo> {
    let unindexed = open_repository_fast(cfg, progress)?;
    let full = unindexed
        .inner
        .to_indexed()
        .context("Failed to build full data index for restore")?;
    Ok(FullRepo {
        inner: Arc::new(full),
    })
}

impl FullRepo {
    pub fn inner(&self) -> &Repository<IndexedFullStatus> {
        &self.inner
    }

    /// Extracts a single regular file from `root_tree` at `repo_path` to `dest_file`.
    pub fn extract_file(
        &self,
        root_tree: TreeId,
        repo_path: &str,
        dest_file: &Path,
    ) -> Result<PathBuf> {
        let rel = repo_path.trim_start_matches('/');
        let node = self
            .inner
            .node_from_path(root_tree, Path::new(rel))
            .with_context(|| format!("Could not locate '{repo_path}' in snapshot"))?;

        if let Some(parent) = dest_file.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!("Failed to create destination folder {}", parent.display())
            })?;
        }
        let mut out = File::create(dest_file)
            .with_context(|| format!("Failed to create file {}", dest_file.display()))?;
        self.inner
            .dump(&node, &mut out)
            .with_context(|| format!("Failed to extract '{repo_path}'"))?;
        Ok(dest_file.to_path_buf())
    }

    /// Restores a directory (or entire snapshot root when `repo_path` is `"/"` or empty) to `dest_dir`.
    pub fn restore_directory(
        &self,
        root_tree: TreeId,
        repo_path: &str,
        dest_dir: &Path,
    ) -> Result<PathBuf> {
        let rel = repo_path.trim_start_matches('/');
        let node = self
            .inner
            .node_from_path(root_tree, Path::new(rel))
            .with_context(|| format!("Could not locate directory '{repo_path}' in snapshot"))?;

        let dest_str = dest_dir.to_string_lossy().to_string();
        let dest = LocalDestination::new(&dest_str, true, false)
            .with_context(|| format!("Failed to prepare destination {}", dest_dir.display()))?;
        let opts = RestoreOptions::default();
        let ls = self
            .inner
            .ls(&node, &LsOptions::default())
            .with_context(|| format!("Failed to stream directory '{repo_path}'"))?;
        let plan = self
            .inner
            .prepare_restore(&opts, ls.clone(), &dest, false)
            .context("Failed to prepare restore plan")?;
        self.inner
            .restore(plan, &opts, ls, &dest)
            .context("Failed to restore directory contents")?;

        Ok(dest_dir.to_path_buf())
    }
}

/// Convenience helper for opening and indexing in one step (used in tests).
#[cfg(test)]
pub fn open_repository(cfg: &RepoConfig) -> Result<OpenedRepo> {
    open_repository_fast(cfg, SharedProgress::new())?.into_indexed()
}

/// Kind of change detected when comparing two snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Added,
    Removed,
    Modified,
}

/// A single changed path between a base snapshot (A) and a target snapshot (B).
#[derive(Clone, Debug)]
pub struct DiffEntry {
    pub path: String,
    pub kind: DiffKind,
    pub is_dir: bool,
    pub old_size: Option<u64>,
    pub new_size: Option<u64>,
}

/// Summary and sorted list of differences between two snapshot trees.
#[derive(Clone, Debug, Default)]
pub struct SnapshotDiff {
    pub entries: Vec<DiffEntry>,
    pub added_count: usize,
    pub removed_count: usize,
    pub modified_count: usize,
    pub size_delta: i64,
    pub truncated: bool,
}

const MAX_DIFF_ENTRIES: usize = 50_000;

impl OpenedRepo {
    /// Lists all snapshots in the repository, sorted newest-first.
    #[cfg(test)]
    pub fn list_snapshots(&self) -> Result<Vec<SnapshotInfo>> {
        let mut snaps = self
            .inner
            .get_all_snapshots()
            .context("Failed to read snapshots from repository")?;

        snaps.sort_by(|a, b| b.time.cmp(&a.time));

        Ok(snaps.into_iter().map(snapshot_to_info).collect())
    }

    /// Compares two snapshot root trees (`base_tree` -> `target_tree`) using only the tree index.
    /// Identical subtrees are skipped in O(1) via their content-addressed `TreeId`.
    pub fn diff_trees(&self, base_tree: TreeId, target_tree: TreeId) -> Result<SnapshotDiff> {
        let mut diff = SnapshotDiff::default();
        if base_tree == target_tree {
            return Ok(diff);
        }
        self.diff_trees_recursive(base_tree, target_tree, "", &mut diff)?;
        Ok(diff)
    }

    fn diff_trees_recursive(
        &self,
        left_id: TreeId,
        right_id: TreeId,
        prefix: &str,
        diff: &mut SnapshotDiff,
    ) -> Result<()> {
        if left_id == right_id || diff.entries.len() >= MAX_DIFF_ENTRIES {
            if diff.entries.len() >= MAX_DIFF_ENTRIES {
                diff.truncated = true;
            }
            return Ok(());
        }

        let left_tree = self
            .inner
            .get_tree(&left_id)
            .with_context(|| format!("Failed to load base tree {left_id}"))?;
        let right_tree = self
            .inner
            .get_tree(&right_id)
            .with_context(|| format!("Failed to load target tree {right_id}"))?;

        let mut left_map: BTreeMap<String, Node> = BTreeMap::new();
        for node in left_tree.nodes {
            left_map.insert(node.name().to_string_lossy().to_string(), node);
        }

        let mut right_map: BTreeMap<String, Node> = BTreeMap::new();
        for node in right_tree.nodes {
            right_map.insert(node.name().to_string_lossy().to_string(), node);
        }

        let all_names: std::collections::BTreeSet<String> = left_map
            .keys()
            .chain(right_map.keys())
            .cloned()
            .collect();

        for name in all_names {
            if diff.entries.len() >= MAX_DIFF_ENTRIES {
                diff.truncated = true;
                return Ok(());
            }

            let full_path = if prefix.is_empty() {
                format!("/{name}")
            } else {
                format!("{prefix}/{name}")
            };

            match (left_map.get(&name), right_map.get(&name)) {
                (None, Some(r)) => {
                    let is_dir = matches!(r.node_type, NodeType::Dir);
                    let new_size = if is_dir { None } else { Some(r.meta.size) };
                    diff.added_count += 1;
                    if let Some(sz) = new_size {
                        diff.size_delta = diff.size_delta.saturating_add(sz as i64);
                    }
                    diff.entries.push(DiffEntry {
                        path: full_path,
                        kind: DiffKind::Added,
                        is_dir,
                        old_size: None,
                        new_size,
                    });
                }
                (Some(l), None) => {
                    let is_dir = matches!(l.node_type, NodeType::Dir);
                    let old_size = if is_dir { None } else { Some(l.meta.size) };
                    diff.removed_count += 1;
                    if let Some(sz) = old_size {
                        diff.size_delta = diff.size_delta.saturating_sub(sz as i64);
                    }
                    diff.entries.push(DiffEntry {
                        path: full_path,
                        kind: DiffKind::Removed,
                        is_dir,
                        old_size,
                        new_size: None,
                    });
                }
                (Some(l), Some(r)) => {
                    let l_is_dir = matches!(l.node_type, NodeType::Dir);
                    let r_is_dir = matches!(r.node_type, NodeType::Dir);
                    if l_is_dir && r_is_dir {
                        if let (Some(lt), Some(rt)) = (l.subtree, r.subtree) {
                            if lt != rt {
                                self.diff_trees_recursive(lt, rt, &full_path, diff)?;
                            }
                        }
                    } else if l_is_dir != r_is_dir {
                        diff.modified_count += 1;
                        diff.entries.push(DiffEntry {
                            path: full_path,
                            kind: DiffKind::Modified,
                            is_dir: r_is_dir,
                            old_size: if l_is_dir { None } else { Some(l.meta.size) },
                            new_size: if r_is_dir { None } else { Some(r.meta.size) },
                        });
                    } else {
                        let same_content = l.content == r.content && l.meta.size == r.meta.size;
                        let same_type = l.node_type == r.node_type;
                        if !same_content || !same_type {
                            diff.modified_count += 1;
                            diff.size_delta = diff
                                .size_delta
                                .saturating_add(r.meta.size as i64 - l.meta.size as i64);
                            diff.entries.push(DiffEntry {
                                path: full_path,
                                kind: DiffKind::Modified,
                                is_dir: false,
                                old_size: Some(l.meta.size),
                                new_size: Some(r.meta.size),
                            });
                        }
                    }
                }
                (None, None) => {}
            }
        }

        Ok(())
    }

    /// Lists all direct children of a snapshot directory `TreeId`.
    pub fn list_tree(&self, tree_id: TreeId, parent_path: &str) -> Result<Vec<BrowserEntry>> {
        let tree = self
            .inner
            .get_tree(&tree_id)
            .with_context(|| format!("Failed to load tree {tree_id}"))?;

        let mut entries: Vec<BrowserEntry> = tree
            .nodes
            .into_iter()
            .map(|node| node_to_entry(node, parent_path))
            .collect();

        // Sort directories first, then alphabetically (case-insensitive)
        entries.sort_by(|a, b| {
            let a_dir = matches!(a.kind, EntryKind::Directory);
            let b_dir = matches!(b.kind, EntryKind::Directory);
            match (a_dir, b_dir) {
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                _ => a
                    .name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
                    .then_with(|| a.name.cmp(&b.name)),
            }
        });

        Ok(entries)
    }
}

fn snapshot_to_info(snap: SnapshotFile) -> SnapshotInfo {
    let id = snap.id.to_string();
    let short_id = id.chars().take(8).collect();
    let timestamp_secs = snap.time.timestamp().as_second();
    let time_display = snap.time.strftime("%Y-%m-%d %H:%M:%S").to_string();

    let (total_files, total_bytes, files_new, files_changed, data_added_packed, error_count) =
        match snap.summary {
            Some(ref s) => (
                Some(s.total_files_processed),
                Some(s.total_bytes_processed),
                Some(s.files_new),
                Some(s.files_changed),
                Some(s.data_added_packed),
                s.error_count,
            ),
            None => (None, None, None, None, None, 0),
        };

    let paths: Vec<String> = snap.paths.iter().cloned().collect();
    let tags: Vec<String> = snap.tags.iter().cloned().collect();

    SnapshotInfo {
        id,
        short_id,
        tree_id: snap.tree,
        time_display,
        timestamp_secs,
        hostname: snap.hostname,
        username: snap.username,
        label: snap.label,
        paths,
        tags,
        total_files,
        total_bytes,
        files_new,
        files_changed,
        data_added_packed,
        error_count,
    }
}

/// Formats a Unix timestamp as a concise human-readable relative age (e.g. `"2h ago"`, `"3d ago"`).
pub fn format_relative_age(timestamp_secs: i64) -> String {
    let now = chrono::Utc::now().timestamp();
    let diff = (now - timestamp_secs).max(0);
    if diff < 60 {
        "just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86_400)
    }
}

/// Computes snapshot counts for each of the last `days` calendar days (oldest -> today).
pub fn compute_daily_activity(snapshots: &[SnapshotInfo], days: usize) -> Vec<u32> {
    let mut counts = vec![0u32; days];
    let today = chrono::Local::now().date_naive();
    for snap in snapshots {
        if let Some(dt) = chrono::DateTime::<chrono::Utc>::from_timestamp(snap.timestamp_secs, 0) {
            let local_date = dt.with_timezone(&chrono::Local).date_naive();
            let days_ago = (today - local_date).num_days();
            if days_ago >= 0 && (days_ago as usize) < days {
                let idx = days - 1 - (days_ago as usize);
                counts[idx] = counts[idx].saturating_add(1);
            }
        }
    }
    counts
}

fn node_to_entry(node: Node, parent_path: &str) -> BrowserEntry {
    let name = node.name().to_string_lossy().to_string();
    let full_path = if parent_path.is_empty() || parent_path == "/" {
        format!("/{name}")
    } else {
        format!("{}/{name}", parent_path.trim_end_matches('/'))
    };

    let (kind, symlink_target) = match &node.node_type {
        NodeType::Dir => (EntryKind::Directory, None),
        NodeType::File => (EntryKind::File, None),
        NodeType::Symlink { .. } => {
            let target = node.node_type.to_link().to_string_lossy().to_string();
            (EntryKind::Symlink, Some(target))
        }
        other => (EntryKind::Other(other.to_string()), None),
    };

    let mtime_display = node
        .meta
        .mtime
        .map(|ts| {
            chrono::DateTime::<chrono::Utc>::from_timestamp(ts.as_second(), 0)
                .map(|dt| {
                    dt.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| ts.to_string())
        })
        .unwrap_or_else(|| "-".to_string());

    let mode_display = format_mode(node.meta.mode, &kind);

    let user = node
        .meta
        .user
        .clone()
        .or_else(|| node.meta.uid.map(|u| u.to_string()))
        .unwrap_or_else(|| "-".to_string());

    let group = node
        .meta
        .group
        .clone()
        .or_else(|| node.meta.gid.map(|g| g.to_string()))
        .unwrap_or_else(|| "-".to_string());

    BrowserEntry {
        name,
        full_path,
        kind,
        size: node.meta.size,
        mtime_display,
        mode_display,
        user,
        group,
        symlink_target,
        subtree: node.subtree,
    }
}

/// Formats a byte count into human-readable units (B, KiB, MiB, GiB, TiB).
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64;
    let mut unit_idx = 0;
    while size >= 1024.0 && unit_idx < UNITS.len() - 1 {
        size /= 1024.0;
        unit_idx += 1;
    }
    format!("{size:.1} {}", UNITS[unit_idx])
}

/// Formats Unix permission bits into an `rwxr-xr-x`-style string.
pub fn format_mode(mode: Option<u32>, kind: &EntryKind) -> String {
    let prefix = match kind {
        EntryKind::Directory => 'd',
        EntryKind::Symlink => 'l',
        EntryKind::File => '-',
        EntryKind::Other(_) => '?',
    };
    let Some(m) = mode else {
        return format!("{prefix}---------");
    };
    let perms = m & 0o777;
    let mut out = String::with_capacity(10);
    out.push(prefix);
    for shift in [6, 3, 0] {
        let bits = (perms >> shift) & 0o7;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustic_core::{BackupOptions, ConfigOptions, KeyOptions, PathList, SnapshotOptions};
    use std::collections::BTreeMap;
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn open_and_browse_real_rustic_repository() {
        let base = std::env::temp_dir().join(format!("rustic_gui_test_{}", Uuid::new_v4()));
        let repo_dir = base.join("repo");
        let data_dir = base.join("data");
        let sub_dir = data_dir.join("notes");
        fs::create_dir_all(&sub_dir).unwrap();
        fs::write(data_dir.join("hello.txt"), b"hello rustic").unwrap();
        fs::write(sub_dir.join("todo.md"), b"- test browse").unwrap();

        let password = "test-password-123";
        let backends = BackendOptions::default()
            .repository(repo_dir.to_string_lossy().to_string())
            .to_backends()
            .unwrap();
        let repo = Repository::new(&RepositoryOptions::default(), &backends)
            .unwrap()
            .init(
                &Credentials::password(password),
                &KeyOptions::default(),
                &ConfigOptions::default(),
            )
            .unwrap()
            .to_indexed_ids()
            .unwrap();

        let snap = SnapshotOptions::default()
            .add_tags("gui-test")
            .unwrap()
            .to_snapshot()
            .unwrap();
        let source = PathList::from_string(data_dir.to_str().unwrap())
            .unwrap()
            .sanitize()
            .unwrap();
        repo.backup(&BackupOptions::default(), &source, snap)
            .unwrap();
        drop(repo);

        // Now test our service layer!
        let cfg = RepoConfig::new(
            "Test Local",
            repo_dir.to_string_lossy().to_string(),
            Some(password.to_string()),
            None,
            BTreeMap::new(),
        );
        let opened = open_repository(&cfg).unwrap();
        let snaps = opened.list_snapshots().unwrap();
        assert_eq!(snaps.len(), 1);
        assert!(snaps[0].tags.contains(&"gui-test".to_string()));

        // Walk down the tree from root until we reach hello.txt and notes/todo.md
        let mut current_tree = snaps[0].tree_id;
        let mut current_path = String::new();
        let mut hello_path = None;
        let mut notes_path = None;
        let mut found_todo = false;
        for _ in 0..10 {
            let entries = opened.list_tree(current_tree, &current_path).unwrap();
            if let Some(hello) = entries.iter().find(|e| e.name == "hello.txt") {
                hello_path = Some(hello.full_path.clone());
                if let Some(notes_dir) = entries.iter().find(|e| e.name == "notes") {
                    notes_path = Some(notes_dir.full_path.clone());
                    let notes_entries = opened
                        .list_tree(notes_dir.subtree.unwrap(), &notes_dir.full_path)
                        .unwrap();
                    found_todo = notes_entries.iter().any(|e| e.name == "todo.md");
                }
                break;
            }
            if let Some(first_dir) = entries.iter().find(|e| e.subtree.is_some()) {
                current_tree = first_dir.subtree.unwrap();
                current_path = first_dir.full_path.clone();
            } else {
                break;
            }
        }

        assert!(hello_path.is_some(), "Expected to find hello.txt in snapshot tree");
        assert!(found_todo, "Expected to find notes/todo.md in snapshot tree");

        // Verify FullRepo file extraction & directory restore
        let full = open_full_repository(&cfg, SharedProgress::new()).unwrap();
        let extracted_file = base.join("extracted_hello.txt");
        full.extract_file(snaps[0].tree_id, hello_path.as_deref().unwrap(), &extracted_file)
            .unwrap();
        assert_eq!(fs::read_to_string(&extracted_file).unwrap(), "hello rustic");

        let restored_notes = base.join("restored_notes");
        full.restore_directory(
            snaps[0].tree_id,
            notes_path.as_deref().unwrap(),
            &restored_notes,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(restored_notes.join("todo.md")).unwrap(),
            "- test browse"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn diff_snapshots_detects_added_removed_modified() {
        let base = std::env::temp_dir().join(format!("rustic_gui_diff_test_{}", Uuid::new_v4()));
        let repo_dir = base.join("repo");
        let data_dir = base.join("data");
        fs::create_dir_all(&data_dir).unwrap();
        fs::write(data_dir.join("keep.txt"), b"unchanged").unwrap();
        fs::write(data_dir.join("edit.txt"), b"version 1").unwrap();
        fs::write(data_dir.join("gone.txt"), b"bye").unwrap();

        let password = "diff-password-123";
        let backends = BackendOptions::default()
            .repository(repo_dir.to_string_lossy().to_string())
            .to_backends()
            .unwrap();
        let repo = Repository::new(&RepositoryOptions::default(), &backends)
            .unwrap()
            .init(
                &Credentials::password(password),
                &KeyOptions::default(),
                &ConfigOptions::default(),
            )
            .unwrap()
            .to_indexed_ids()
            .unwrap();

        let source = PathList::from_string(data_dir.to_str().unwrap())
            .unwrap()
            .sanitize()
            .unwrap();
        let snap1 = repo
            .backup(
                &BackupOptions::default(),
                &source,
                SnapshotOptions::default().to_snapshot().unwrap(),
            )
            .unwrap();

        // Mutate directory: modify edit.txt, remove gone.txt, add added.txt
        fs::write(data_dir.join("edit.txt"), b"version 2 longer").unwrap();
        fs::remove_file(data_dir.join("gone.txt")).unwrap();
        fs::write(data_dir.join("added.txt"), b"new file").unwrap();

        let snap2 = repo
            .backup(
                &BackupOptions::default(),
                &source,
                SnapshotOptions::default().to_snapshot().unwrap(),
            )
            .unwrap();
        drop(repo);

        let cfg = RepoConfig::new(
            "Diff Test",
            repo_dir.to_string_lossy().to_string(),
            Some(password.to_string()),
            None,
            BTreeMap::new(),
        );
        let opened = open_repository(&cfg).unwrap();
        let diff = opened.diff_trees(snap1.tree, snap2.tree).unwrap();

        let _ = fs::remove_dir_all(&base);

        assert_eq!(diff.added_count, 1);
        assert_eq!(diff.removed_count, 1);
        assert_eq!(diff.modified_count, 1);
        assert!(diff.entries.iter().any(|e| e.kind == DiffKind::Added && e.path.ends_with("added.txt")));
        assert!(diff.entries.iter().any(|e| e.kind == DiffKind::Removed && e.path.ends_with("gone.txt")));
        assert!(diff.entries.iter().any(|e| e.kind == DiffKind::Modified && e.path.ends_with("edit.txt")));
        assert!(!diff.entries.iter().any(|e| e.path.ends_with("keep.txt")));
    }
}
