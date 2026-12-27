use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use rustic_backend::BackendOptions;
use rustic_core::repofile::{Node, NodeType, SnapshotFile};
use rustic_core::{
    CredentialOptions, Credentials, IndexedIdsStatus, Repository, RepositoryOptions, TreeId,
};

use crate::config::RepoConfig;

/// An opened, tree-indexed rustic/restic repository handle.
#[derive(Clone)]
pub struct OpenedRepo {
    pub repo_id: String,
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
    pub description: Option<String>,
    pub total_files: Option<u64>,
    pub total_bytes: Option<u64>,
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

/// Opens and tree-indexes a repository using `rustic_core` and `rustic_backend`.
pub fn open_repository(cfg: &RepoConfig) -> Result<OpenedRepo> {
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

    let repo_opts = RepositoryOptions::default();
    let repo = Repository::new(&repo_opts, &backends)
        .context("Failed to create repository handle")?
        .open(&credentials)
        .context("Failed to open repository (check path and password)")?
        .to_indexed_ids()
        .context("Failed to index repository trees")?;

    Ok(OpenedRepo {
        repo_id: cfg.id.clone(),
        repo_name: cfg.name.clone(),
        inner: Arc::new(repo),
    })
}

impl OpenedRepo {
    /// Lists all snapshots in the repository, sorted newest-first.
    pub fn list_snapshots(&self) -> Result<Vec<SnapshotInfo>> {
        let mut snaps = self
            .inner
            .get_all_snapshots()
            .context("Failed to read snapshots from repository")?;

        snaps.sort_by(|a, b| b.time.cmp(&a.time));

        Ok(snaps.into_iter().map(snapshot_to_info).collect())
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

    let (total_files, total_bytes) = match snap.summary {
        Some(ref s) => (Some(s.total_files_processed), Some(s.total_bytes_processed)),
        None => (None, None),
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
        description: snap.description,
        total_files,
        total_bytes,
    }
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

/// Formats a byte count into human-readable units (B, KB, MB, GB, TB).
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
        let mut found_hello = false;
        let mut found_todo = false;
        for _ in 0..10 {
            let entries = opened.list_tree(current_tree, "").unwrap();
            if entries.iter().any(|e| e.name == "hello.txt") {
                found_hello = true;
                if let Some(notes_dir) = entries.iter().find(|e| e.name == "notes") {
                    let notes_entries = opened
                        .list_tree(notes_dir.subtree.unwrap(), "/notes")
                        .unwrap();
                    found_todo = notes_entries.iter().any(|e| e.name == "todo.md");
                }
                break;
            }
            if let Some(first_dir) = entries.iter().find(|e| e.subtree.is_some()) {
                current_tree = first_dir.subtree.unwrap();
            } else {
                break;
            }
        }

        let _ = fs::remove_dir_all(&base);
        assert!(found_hello, "Expected to find hello.txt in snapshot tree");
        assert!(found_todo, "Expected to find notes/todo.md in snapshot tree");
    }
}
