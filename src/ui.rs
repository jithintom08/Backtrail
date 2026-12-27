use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, Image, ImageFormat, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, PathPromptOptions, Render, ScrollStrategy,
    SharedString, StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle,
    Window, div, hsla, img, px, relative, uniform_list,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::resizable::{h_resizable, resizable_panel};
use gpui_component::scroll::ScrollableElement;
use gpui_component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_component::switch::Switch;
use gpui_component::{
    ActiveTheme, Disableable, Icon, IconName, IndexPath, Sizable, StyledExt, WindowExt, h_flex,
    v_flex,
};
use rustic_core::TreeId;

use crate::config::{
    AppConfig, RepoConfig, format_options_text, parse_options_text, strip_quotes,
};
use crate::dashboard::{HealthStatus, RepoHealthSummary};
use crate::rustic_service::{
    BrowserEntry, DiffKind, EntryKind, FullRepo, OpenedRepo, ProgressSnapshot, SharedProgress,
    SnapshotDiff, SnapshotInfo, format_bytes, open_full_repository, open_repository_fast,
};
use crate::theme::apply_backtrail_theme;
use crate::webdav::{WebDavHandle, start_webdav_server};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppTab {
    Dashboard,
    Browser,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackendKind {
    Local,
    BackblazeB2,
    S3,
    Rest,
    Rclone,
    Custom,
}

impl BackendKind {
    fn all() -> Vec<Self> {
        vec![
            Self::Local,
            Self::BackblazeB2,
            Self::S3,
            Self::Rest,
            Self::Rclone,
            Self::Custom,
        ]
    }

    fn index(self) -> usize {
        match self {
            Self::Local => 0,
            Self::BackblazeB2 => 1,
            Self::S3 => 2,
            Self::Rest => 3,
            Self::Rclone => 4,
            Self::Custom => 5,
        }
    }

    fn detect(repo: &RepoConfig) -> Self {
        let lower = repo.repository.trim().to_ascii_lowercase();
        if lower == "opendal:b2" {
            Self::BackblazeB2
        } else if lower == "opendal:s3" {
            Self::S3
        } else if lower.starts_with("rest:") {
            Self::Rest
        } else if lower.starts_with("rclone:") {
            Self::Rclone
        } else if lower.starts_with("opendal:") {
            Self::Custom
        } else {
            Self::Local
        }
    }
}

impl SelectItem for BackendKind {
    type Value = Self;

    fn title(&self) -> SharedString {
        match self {
            Self::Local => "Local Folder".into(),
            Self::BackblazeB2 => "Backblaze B2 (Native)".into(),
            Self::S3 => "S3 / B2 S3-Compatible".into(),
            Self::Rest => "REST Server".into(),
            Self::Rclone => "Rclone Remote".into(),
            Self::Custom => "Custom / Advanced URI".into(),
        }
    }

    fn value(&self) -> &Self::Value {
        self
    }
}

#[derive(Clone, Debug)]
struct BreadcrumbItem {
    label: String,
    full_path: String,
    tree_id: TreeId,
}

/// Cached repository session + loaded directory trees for instant switching and navigation.
struct CachedRepo {
    opened: Arc<OpenedRepo>,
    full_repo: Option<FullRepo>,
    snapshots: Vec<SnapshotInfo>,
    trees: HashMap<TreeId, Vec<BrowserEntry>>,
}

fn entry_icon(entry: &BrowserEntry) -> IconName {
    match entry.kind {
        EntryKind::Directory => IconName::Folder,
        EntryKind::Symlink => IconName::ExternalLink,
        EntryKind::File => {
            let ext = entry
                .name
                .rsplit_once('.')
                .map(|(_, e)| e.to_ascii_lowercase())
                .unwrap_or_default();
            match ext.as_str() {
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "ico" => {
                    IconName::GalleryVerticalEnd
                }
                "md" | "txt" | "pdf" | "doc" | "docx" | "rtf" | "csv" | "log" => IconName::BookOpen,
                "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "cpp" | "h" | "go" | "java"
                | "sh" | "ps1" | "bat" | "json" | "toml" | "yaml" | "yml" | "xml" | "html"
                | "css" | "sql" => IconName::SquareTerminal,
                "zip" | "tar" | "gz" | "bz2" | "xz" | "7z" | "rar" | "zst" => IconName::Inbox,
                _ => IconName::File,
            }
        }
        EntryKind::Other(_) => IconName::File,
    }
}

#[derive(Clone)]
struct RepoFormModal {
    editing_id: Option<String>,
    backend_select: Entity<SelectState<Vec<BackendKind>>>,
    name_input: Entity<InputState>,
    repo_input: Entity<InputState>,
    bucket_input: Entity<InputState>,
    root_input: Entity<InputState>,
    b2_bucket_id_input: Entity<InputState>,
    b2_key_id_input: Entity<InputState>,
    b2_app_key_input: Entity<InputState>,
    s3_endpoint_input: Entity<InputState>,
    s3_region_input: Entity<InputState>,
    s3_access_key_input: Entity<InputState>,
    s3_secret_key_input: Entity<InputState>,
    options_input: Entity<InputState>,
    password_input: Entity<InputState>,
    password_file_input: Entity<InputState>,
    validation_error: Option<String>,
}

struct CompareModalState {
    base_snap: SnapshotInfo,
    target_snap: SnapshotInfo,
    loading: bool,
    error: Option<String>,
    diff: Option<SnapshotDiff>,
    filter_kind: Option<DiffKind>,
    filter_input: Entity<InputState>,
    filtered_indices: Vec<usize>,
    scroll_handle: UniformListScrollHandle,
    _sub: Subscription,
}

const MONO_FONT: &str = "Consolas";
const MAX_CONCURRENT_HEALTH_CHECKS: usize = 2;

pub struct RusticGuiApp {
    active_tab: AppTab,
    config: AppConfig,
    repo_health: HashMap<String, RepoHealthSummary>,
    health_queue: VecDeque<String>,
    health_in_flight: usize,
    selected_repo_id: Option<String>,
    opened_repo: Option<Arc<OpenedRepo>>,
    repo_cache: HashMap<String, CachedRepo>,

    snapshots: Vec<SnapshotInfo>,
    available_hosts: Vec<String>,
    selected_host_filter: Option<String>,
    filtered_snapshot_indices: Vec<usize>,
    selected_snapshot_id: Option<String>,
    pending_snapshot: Option<SnapshotInfo>,
    snapshots_scroll_handle: UniformListScrollHandle,
    compare_base: Option<SnapshotInfo>,
    compare_modal: Option<CompareModalState>,

    breadcrumbs: Vec<BreadcrumbItem>,
    entries: Vec<BrowserEntry>,
    filtered_entry_indices: Vec<usize>,
    selected_entry_path: Option<String>,
    entries_scroll_handle: UniformListScrollHandle,

    snapshot_filter_input: Entity<InputState>,
    file_filter_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
    _modal_subscription: Option<Subscription>,

    live_progress: SharedProgress,
    progress_snapshot: ProgressSnapshot,
    loading_message: Option<String>,
    error_message: Option<String>,
    status_message: String,
    is_dark: bool,

    webdav: Option<WebDavHandle>,
    repo_modal: Option<RepoFormModal>,
    logo_image: Arc<Image>,
}

fn clean_field(val: &str) -> String {
    strip_quotes(val.trim()).trim().to_string()
}

fn make_input(
    window: &mut Window,
    cx: &mut Context<RusticGuiApp>,
    placeholder: &str,
    initial: Option<String>,
    masked: bool,
    multi_line: bool,
) -> Entity<InputState> {
    let placeholder = placeholder.to_string();
    cx.new(|cx| {
        let mut s = InputState::new(window, cx).placeholder(placeholder);
        if masked {
            s = s.masked(true);
        }
        if multi_line {
            s = s.multi_line(true);
        }
        if let Some(val) = initial {
            if !val.is_empty() {
                s.set_value(val, window, cx);
            }
        }
        s
    })
}

fn render_field(
    label: &str,
    input: impl IntoElement,
    label_color: gpui::Hsla,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_medium()
                .text_color(label_color)
                .child(label.to_string()),
        )
        .child(input)
}

impl RusticGuiApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (config, load_err) = match AppConfig::load() {
            Ok(cfg) => (cfg, None),
            Err(err) => (
                AppConfig::default(),
                Some(format!("Config load error: {err:#}")),
            ),
        };

        let snapshot_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter snapshots (ID, host, tag, path)...")
        });
        let file_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter files in current folder...")
        });

        let sub1 = cx.subscribe(&snapshot_filter_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.recompute_snapshot_filter(cx);
                this.snapshots_scroll_handle
                    .scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        });
        let sub2 = cx.subscribe(&file_filter_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.recompute_entry_filter(cx);
                this.entries_scroll_handle
                    .scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        });

        let config_path_hint = AppConfig::config_path()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "repositories.toml".to_string());

        let status_message = if config.repositories.is_empty() {
            format!("Add a backup location to get started • Config: {config_path_hint}")
        } else {
            format!(
                "{} backup location(s) configured • Select a location to browse snapshots",
                config.repositories.len()
            )
        };

        let is_dark = config.is_dark_theme();
        let has_repos = !config.repositories.is_empty() && config.auto_check_enabled();
        let mut app = Self {
            active_tab: AppTab::Dashboard,
            config,
            repo_health: HashMap::new(),
            health_queue: VecDeque::new(),
            health_in_flight: 0,
            selected_repo_id: None,
            opened_repo: None,
            repo_cache: HashMap::new(),
            snapshots: Vec::new(),
            available_hosts: Vec::new(),
            selected_host_filter: None,
            filtered_snapshot_indices: Vec::new(),
            selected_snapshot_id: None,
            pending_snapshot: None,
            snapshots_scroll_handle: UniformListScrollHandle::new(),
            compare_base: None,
            compare_modal: None,
            breadcrumbs: Vec::new(),
            entries: Vec::new(),
            filtered_entry_indices: Vec::new(),
            selected_entry_path: None,
            entries_scroll_handle: UniformListScrollHandle::new(),
            snapshot_filter_input,
            file_filter_input,
            _subscriptions: vec![sub1, sub2],
            _modal_subscription: None,
            live_progress: SharedProgress::new(),
            progress_snapshot: ProgressSnapshot::default(),
            loading_message: None,
            error_message: load_err,
            status_message,
            is_dark,
            webdav: None,
            repo_modal: None,
            logo_image: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../assets/backtrail.png").to_vec(),
            )),
        };
        if has_repos {
            app.refresh_all_health(cx);
        }
        app
    }

    fn refresh_all_health(&mut self, cx: &mut Context<Self>) {
        self.health_queue.clear();
        let repo_ids: Vec<String> = self
            .config
            .repositories
            .iter()
            .map(|r| r.id.clone())
            .collect();
        for id in repo_ids {
            self.repo_health
                .insert(id.clone(), RepoHealthSummary::checking());
            self.health_queue.push_back(id);
        }
        cx.notify();
        self.pump_health_queue(cx);
    }

    fn refresh_repo_health(&mut self, repo_id: String, cx: &mut Context<Self>) {
        if !self.config.repositories.iter().any(|r| r.id == repo_id) {
            return;
        }
        self.repo_health
            .insert(repo_id.clone(), RepoHealthSummary::checking());
        if !self.health_queue.iter().any(|q| q == &repo_id) {
            self.health_queue.push_back(repo_id);
        }
        cx.notify();
        self.pump_health_queue(cx);
    }

    fn pump_health_queue(&mut self, cx: &mut Context<Self>) {
        while self.health_in_flight < MAX_CONCURRENT_HEALTH_CHECKS {
            let Some(repo_id) = self.health_queue.pop_front() else {
                break;
            };
            let Some(cfg) = self
                .config
                .repositories
                .iter()
                .find(|r| r.id == repo_id)
                .cloned()
            else {
                continue;
            };

            self.health_in_flight += 1;
            cx.spawn(async move |this, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let unindexed = open_repository_fast(&cfg, SharedProgress::new())?;
                        unindexed.list_snapshots()
                    })
                    .await;

                let _ = this.update(cx, |app, cx| {
                    app.health_in_flight = app.health_in_flight.saturating_sub(1);
                    let summary = match result {
                        Ok(snaps) => RepoHealthSummary::from_snapshots(&snaps),
                        Err(err) => RepoHealthSummary::failed(format!("{err:#}")),
                    };
                    if app.config.repositories.iter().any(|r| r.id == repo_id) {
                        app.repo_health.insert(repo_id, summary);
                    }
                    app.pump_health_queue(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn update_available_hosts(&mut self) {
        let mut hosts = BTreeSet::new();
        for s in &self.snapshots {
            if !s.hostname.is_empty() {
                hosts.insert(s.hostname.clone());
            }
        }
        self.available_hosts = hosts.into_iter().collect();
        if let Some(ref selected) = self.selected_host_filter {
            if !self.available_hosts.contains(selected) {
                self.selected_host_filter = None;
            }
        }
    }

    fn recompute_snapshot_filter(&mut self, cx: &App) {
        let query = self
            .snapshot_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let host_filter = self.selected_host_filter.as_deref();
        self.filtered_snapshot_indices = self
            .snapshots
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                if let Some(host) = host_filter {
                    if s.hostname != host {
                        return false;
                    }
                }
                if query.is_empty() {
                    return true;
                }
                s.id.to_ascii_lowercase().contains(&query)
                    || s.hostname.to_ascii_lowercase().contains(&query)
                    || s.username.to_ascii_lowercase().contains(&query)
                    || s.label.to_ascii_lowercase().contains(&query)
                    || s.time_display.to_ascii_lowercase().contains(&query)
                    || s.paths
                        .iter()
                        .any(|p| p.to_ascii_lowercase().contains(&query))
                    || s.tags
                        .iter()
                        .any(|t| t.to_ascii_lowercase().contains(&query))
            })
            .map(|(i, _)| i)
            .collect();
    }

    fn recompute_entry_filter(&mut self, cx: &App) {
        let query = self
            .file_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        if query.is_empty() {
            self.filtered_entry_indices = (0..self.entries.len()).collect();
            return;
        }
        self.filtered_entry_indices = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.name.to_ascii_lowercase().contains(&query))
            .map(|(i, _)| i)
            .collect();
    }

    fn open_repo_modal(
        &mut self,
        editing: Option<&RepoConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = editing
            .map(BackendKind::detect)
            .unwrap_or(BackendKind::Local);

        let backend_select = cx.new(|cx| {
            SelectState::new(
                BackendKind::all(),
                Some(IndexPath::default().row(kind.index())),
                window,
                cx,
            )
        });

        let modal_sub = cx.subscribe(
            &backend_select,
            |this, _, _event: &SelectEvent<Vec<BackendKind>>, cx| {
                if let Some(modal) = this.repo_modal.as_mut() {
                    modal.validation_error = None;
                }
                cx.notify();
            },
        );
        self._modal_subscription = Some(modal_sub);

        let opt = |key: &str| -> Option<String> {
            editing.and_then(|r| r.options.get(key).cloned())
        };

        let initial_repo_val = editing.map(|r| match kind {
            BackendKind::Rest => r
                .repository
                .strip_prefix("rest:")
                .unwrap_or(&r.repository)
                .to_string(),
            BackendKind::Rclone => r
                .repository
                .strip_prefix("rclone:")
                .unwrap_or(&r.repository)
                .to_string(),
            _ => r.repository.clone(),
        });

        let modal = RepoFormModal {
            editing_id: editing.map(|r| r.id.clone()),
            backend_select,
            name_input: make_input(
                window,
                cx,
                "e.g. Backblaze B2, Home NAS, Local Backup",
                editing.map(|r| r.name.clone()),
                false,
                false,
            ),
            repo_input: make_input(
                window,
                cx,
                "Path or URL for this backup location",
                initial_repo_val,
                false,
                false,
            ),
            bucket_input: make_input(
                window,
                cx,
                "e.g. my-backup-bucket",
                opt("bucket"),
                false,
                false,
            ),
            root_input: make_input(
                window,
                cx,
                "Optional subfolder inside bucket (leave blank for bucket root)",
                opt("root"),
                false,
                false,
            ),
            b2_bucket_id_input: make_input(
                window,
                cx,
                "e.g. 4a48fe8875c6214145260818 (from Backblaze Buckets page)",
                opt("bucket_id"),
                false,
                false,
            ),
            b2_key_id_input: make_input(
                window,
                cx,
                "e.g. 004a1b2c3d4e5f60000000001 (keyID, not keyName)",
                opt("application_key_id"),
                false,
                false,
            ),
            b2_app_key_input: make_input(
                window,
                cx,
                "Secret applicationKey (e.g. K004...)",
                opt("application_key"),
                true,
                false,
            ),
            s3_endpoint_input: make_input(
                window,
                cx,
                "e.g. https://s3.us-west-004.backblazeb2.com",
                opt("endpoint"),
                false,
                false,
            ),
            s3_region_input: make_input(
                window,
                cx,
                "e.g. us-west-004 or us-east-1",
                opt("region"),
                false,
                false,
            ),
            s3_access_key_input: make_input(
                window,
                cx,
                "Access Key ID (or B2 keyID)",
                opt("access_key_id"),
                false,
                false,
            ),
            s3_secret_key_input: make_input(
                window,
                cx,
                "Secret Access Key (or B2 applicationKey)",
                opt("secret_access_key"),
                true,
                false,
            ),
            options_input: make_input(
                window,
                cx,
                "Optional backend options (key=value per line)",
                editing.map(|r| format_options_text(&r.options)),
                false,
                true,
            ),
            password_input: make_input(
                window,
                cx,
                "Restic/rustic repository encryption password",
                editing.and_then(|r| r.password.clone()),
                true,
                false,
            ),
            password_file_input: make_input(
                window,
                cx,
                "Optional path to password file",
                editing.and_then(|r| r.password_file.clone()),
                false,
                false,
            ),
            validation_error: None,
        };

        self.repo_modal = Some(modal);
        cx.notify();
    }

    fn close_repo_modal(&mut self, cx: &mut Context<Self>) {
        self.repo_modal = None;
        self._modal_subscription = None;
        cx.notify();
    }

    fn save_repo_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.repo_modal.clone() else {
            return;
        };

        let kind = modal
            .backend_select
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or(BackendKind::Local);

        let name = clean_field(&modal.name_input.read(cx).value());
        let password = modal.password_input.read(cx).value().to_string();
        let password_file = clean_field(&modal.password_file_input.read(cx).value());

        let set_err = |this: &mut Self, msg: &str, cx: &mut Context<Self>| {
            if let Some(m) = this.repo_modal.as_mut() {
                m.validation_error = Some(msg.to_string());
            }
            cx.notify();
        };

        if name.is_empty() {
            set_err(self, "Please enter a Display Name for this backup location.", cx);
            return;
        }
        if password.is_empty() && password_file.is_empty() {
            set_err(
                self,
                "Please enter a repository password or a password file path.",
                cx,
            );
            return;
        }

        let mut options = BTreeMap::new();
        let repository: String;

        match kind {
            BackendKind::Local => {
                let path = clean_field(&modal.repo_input.read(cx).value());
                if path.is_empty() {
                    set_err(self, "Please enter the local repository folder path.", cx);
                    return;
                }
                repository = path;
            }
            BackendKind::BackblazeB2 => {
                let bucket = clean_field(&modal.bucket_input.read(cx).value());
                let bucket_id = clean_field(&modal.b2_bucket_id_input.read(cx).value());
                let key_id = clean_field(&modal.b2_key_id_input.read(cx).value());
                let app_key = clean_field(&modal.b2_app_key_input.read(cx).value());
                let root = clean_field(&modal.root_input.read(cx).value());

                if bucket.is_empty() {
                    set_err(self, "Backblaze B2 requires a Bucket Name.", cx);
                    return;
                }
                if bucket_id.is_empty() {
                    set_err(self, "Backblaze B2 requires a Bucket ID.", cx);
                    return;
                }
                if key_id.is_empty() {
                    set_err(self, "Backblaze B2 requires an Application Key ID (keyID).", cx);
                    return;
                }
                if app_key.is_empty() {
                    set_err(self, "Backblaze B2 requires an Application Key.", cx);
                    return;
                }

                repository = "opendal:b2".to_string();
                options.insert("bucket".into(), bucket);
                options.insert("bucket_id".into(), bucket_id);
                options.insert("application_key_id".into(), key_id);
                options.insert("application_key".into(), app_key);
                if !root.is_empty() {
                    options.insert("root".into(), root);
                }
            }
            BackendKind::S3 => {
                let endpoint = clean_field(&modal.s3_endpoint_input.read(cx).value());
                let region = clean_field(&modal.s3_region_input.read(cx).value());
                let bucket = clean_field(&modal.bucket_input.read(cx).value());
                let access_key = clean_field(&modal.s3_access_key_input.read(cx).value());
                let secret_key = clean_field(&modal.s3_secret_key_input.read(cx).value());
                let root = clean_field(&modal.root_input.read(cx).value());

                if endpoint.is_empty() {
                    set_err(self, "S3 requires an Endpoint URL.", cx);
                    return;
                }
                if region.is_empty() {
                    set_err(self, "S3 requires a Region.", cx);
                    return;
                }
                if bucket.is_empty() {
                    set_err(self, "S3 requires a Bucket Name.", cx);
                    return;
                }
                if access_key.is_empty() {
                    set_err(self, "S3 requires an Access Key ID.", cx);
                    return;
                }
                if secret_key.is_empty() {
                    set_err(self, "S3 requires a Secret Access Key.", cx);
                    return;
                }

                repository = "opendal:s3".to_string();
                options.insert("endpoint".into(), endpoint);
                options.insert("region".into(), region);
                options.insert("bucket".into(), bucket);
                options.insert("access_key_id".into(), access_key);
                options.insert("secret_access_key".into(), secret_key);
                if !root.is_empty() {
                    options.insert("root".into(), root);
                }
            }
            BackendKind::Rest => {
                let raw = clean_field(&modal.repo_input.read(cx).value());
                if raw.is_empty() {
                    set_err(self, "Please enter the REST server URL.", cx);
                    return;
                }
                repository = if raw.to_ascii_lowercase().starts_with("rest:") {
                    raw
                } else {
                    format!("rest:{raw}")
                };
            }
            BackendKind::Rclone => {
                let raw = clean_field(&modal.repo_input.read(cx).value());
                if raw.is_empty() {
                    set_err(self, "Please enter the Rclone remote and path.", cx);
                    return;
                }
                repository = if raw.to_ascii_lowercase().starts_with("rclone:") {
                    raw
                } else {
                    format!("rclone:{raw}")
                };
            }
            BackendKind::Custom => {
                let raw = clean_field(&modal.repo_input.read(cx).value());
                if raw.is_empty() {
                    set_err(self, "Please enter a repository path or backend URI.", cx);
                    return;
                }
                repository = raw;
                options = parse_options_text(&modal.options_input.read(cx).value());
            }
        }

        let mut cfg = RepoConfig::new(
            name,
            repository,
            if password.is_empty() {
                None
            } else {
                Some(password)
            },
            if password_file.is_empty() {
                None
            } else {
                Some(password_file)
            },
            options,
        );
        if let Some(editing_id) = modal.editing_id {
            cfg.id = editing_id;
        }

        let repo_id = cfg.id.clone();
        self.repo_cache.remove(&repo_id);
        self.config.upsert_repository(cfg);
        if let Err(err) = self.config.save() {
            self.error_message = Some(format!("Failed to save configuration: {err:#}"));
        } else {
            self.error_message = None;
        }

        self.close_repo_modal(cx);
        self.refresh_repo_health(repo_id.clone(), cx);
        if self.active_tab == AppTab::Browser {
            self.connect_repository(repo_id, true, cx);
        }
    }

    fn delete_repository(&mut self, repo_id: String, cx: &mut Context<Self>) {
        self.repo_cache.remove(&repo_id);
        self.repo_health.remove(&repo_id);
        self.config.remove_repository(&repo_id);
        if let Err(err) = self.config.save() {
            self.error_message = Some(format!("Failed to save configuration: {err:#}"));
        }

        if self.selected_repo_id.as_deref() == Some(repo_id.as_str()) {
            self.selected_repo_id = None;
            self.opened_repo = None;
            self.snapshots.clear();
            self.filtered_snapshot_indices.clear();
            self.selected_snapshot_id = None;
            self.pending_snapshot = None;
            self.breadcrumbs.clear();
            self.entries.clear();
            self.filtered_entry_indices.clear();
            self.selected_entry_path = None;
            self.status_message = "Backup location removed.".to_string();
        }
        cx.notify();
    }

    fn connect_repository(&mut self, repo_id: String, force_refresh: bool, cx: &mut Context<Self>) {
        let Some(cfg) = self
            .config
            .repositories
            .iter()
            .find(|r| r.id == repo_id)
            .cloned()
        else {
            return;
        };

        if force_refresh {
            self.repo_cache.remove(&repo_id);
        }

        // Fast path: reuse already opened & indexed repo from in-memory cache!
        if let Some(cached) = self.repo_cache.get(&repo_id) {
            let opened = cached.opened.clone();
            let snapshots = cached.snapshots.clone();
            let count = snapshots.len();
            let first_snap = snapshots.first().cloned();
            let repo_name = cfg.name.clone();

            self.selected_repo_id = Some(repo_id);
            self.opened_repo = Some(opened);
            self.snapshots = snapshots;
            self.selected_host_filter = None;
            self.update_available_hosts();
            self.recompute_snapshot_filter(cx);
            self.selected_snapshot_id = None;
            self.pending_snapshot = None;
            self.breadcrumbs.clear();
            self.entries.clear();
            self.filtered_entry_indices.clear();
            self.selected_entry_path = None;
            self.error_message = None;
            self.loading_message = None;
            self.status_message = format!("Connected to '{repo_name}' (cached) • {count} snapshot(s)");

            if let Some(snap) = first_snap {
                self.select_snapshot(snap, cx);
            } else {
                cx.notify();
            }
            return;
        }

        self.selected_repo_id = Some(repo_id.clone());
        self.opened_repo = None;
        self.snapshots.clear();
        self.filtered_snapshot_indices.clear();
        self.selected_snapshot_id = None;
        self.pending_snapshot = None;
        self.breadcrumbs.clear();
        self.entries.clear();
        self.filtered_entry_indices.clear();
        self.selected_entry_path = None;
        self.error_message = None;
        self.live_progress.set_manual(format!("Connecting to '{}'...", cfg.name));
        self.progress_snapshot = self.live_progress.snapshot();
        self.loading_message = Some(format!("Connecting to '{}'...", cfg.name));
        self.status_message = format!("Opening {}...", cfg.repository);
        self.snapshots_scroll_handle
            .scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();

        let progress_for_poll = self.live_progress.clone();
        let repo_id_for_poll = repo_id.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let snap = progress_for_poll.snapshot();
                let keep_polling = this
                    .update(cx, |app, cx| {
                        if app.selected_repo_id.as_deref() != Some(repo_id_for_poll.as_str())
                            || app.loading_message.is_none()
                        {
                            return false;
                        }
                        if app.progress_snapshot != snap {
                            app.progress_snapshot = snap;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_polling {
                    break;
                }
            }
        })
        .detach();

        let repo_name = cfg.name.clone();
        let progress_for_bg = self.live_progress.clone();
        cx.spawn(async move |this, cx| {
            // Phase 1: Open repo + list snapshots immediately (no tree indexing yet!)
            let progress_p1 = progress_for_bg.clone();
            let phase1 = cx
                .background_executor()
                .spawn(async move {
                    let unindexed = open_repository_fast(&cfg, progress_p1)?;
                    let snapshots = unindexed.list_snapshots()?;
                    Ok::<_, anyhow::Error>((unindexed, snapshots))
                })
                .await;

            let (unindexed, snapshots_for_cache) = match phase1 {
                Ok((unindexed, snapshots)) => {
                    let snaps_clone = snapshots.clone();
                    let still_selected = this
                        .update(cx, |app, cx| {
                            if app.selected_repo_id.as_deref() != Some(repo_id.as_str()) {
                                return false;
                            }
                            let count = snapshots.len();
                            let first_snap = snapshots.first().cloned();
                            app.repo_health.insert(
                                repo_id.clone(),
                                RepoHealthSummary::from_snapshots(&snapshots),
                            );
                            app.snapshots = snapshots;
                            app.selected_host_filter = None;
                            app.update_available_hosts();
                            app.recompute_snapshot_filter(cx);
                            app.pending_snapshot = first_snap.clone();
                            app.selected_snapshot_id = first_snap.map(|s| s.id);
                            app.live_progress
                                .set_manual(format!("Indexing trees for '{repo_name}'..."));
                            app.progress_snapshot = app.live_progress.snapshot();
                            app.loading_message =
                                Some(format!("Indexing trees for '{repo_name}'..."));
                            app.status_message =
                                format!("Loaded {count} snapshot(s) • Indexing trees...");
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);

                    if !still_selected {
                        return;
                    }
                    (unindexed, snaps_clone)
                }
                Err(err) => {
                    let _ = this.update(cx, |app, cx| {
                        if app.selected_repo_id.as_deref() != Some(repo_id.as_str()) {
                            return;
                        }
                        app.live_progress.clear();
                        app.progress_snapshot = ProgressSnapshot::default();
                        app.loading_message = None;
                        app.error_message = Some(format!("Could not open '{repo_name}': {err:#}"));
                        app.status_message = format!("Failed to open '{repo_name}'");
                        cx.notify();
                    });
                    return;
                }
            };

            // Phase 2: Build tree index in background while snapshots are already visible
            let phase2 = cx
                .background_executor()
                .spawn(async move { unindexed.into_indexed().map(Arc::new) })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.selected_repo_id.as_deref() != Some(repo_id.as_str()) {
                    return;
                }
                app.live_progress.clear();
                app.progress_snapshot = ProgressSnapshot::default();
                app.loading_message = None;
                match phase2 {
                    Ok(opened) => {
                        let count = snapshots_for_cache.len();
                        app.repo_cache.insert(
                            repo_id.clone(),
                            CachedRepo {
                                opened: opened.clone(),
                                full_repo: None,
                                snapshots: snapshots_for_cache,
                                trees: HashMap::new(),
                            },
                        );
                        app.opened_repo = Some(opened);
                        app.status_message =
                            format!("Connected to '{repo_name}' • {count} snapshot(s)");

                        let target_snap = app
                            .pending_snapshot
                            .take()
                            .or_else(|| app.snapshots.first().cloned());
                        if let Some(snap) = target_snap {
                            app.select_snapshot(snap, cx);
                        } else {
                            cx.notify();
                        }
                    }
                    Err(err) => {
                        app.error_message =
                            Some(format!("Failed to index '{repo_name}': {err:#}"));
                        app.status_message = format!("Indexing failed for '{repo_name}'");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn select_snapshot(&mut self, snap: SnapshotInfo, cx: &mut Context<Self>) {
        self.selected_snapshot_id = Some(snap.id.clone());
        self.selected_entry_path = None;

        let Some(repo) = self.opened_repo.clone() else {
            // Tree index is still loading in Phase 2 — queue this snapshot to open automatically
            self.pending_snapshot = Some(snap);
            cx.notify();
            return;
        };

        self.breadcrumbs = vec![BreadcrumbItem {
            label: "/".to_string(),
            full_path: "/".to_string(),
            tree_id: snap.tree_id,
        }];
        self.load_tree(repo, snap.tree_id, "/".to_string(), cx);
    }

    fn navigate_into_entry(&mut self, entry: &BrowserEntry, cx: &mut Context<Self>) {
        if entry.kind == EntryKind::Directory {
            let Some(subtree_id) = entry.subtree else {
                return;
            };
            let Some(repo) = self.opened_repo.clone() else {
                return;
            };
            self.breadcrumbs.push(BreadcrumbItem {
                label: entry.name.clone(),
                full_path: entry.full_path.clone(),
                tree_id: subtree_id,
            });
            self.selected_entry_path = None;
            self.load_tree(repo, subtree_id, entry.full_path.clone(), cx);
        } else {
            self.selected_entry_path = Some(entry.full_path.clone());
            cx.notify();
        }
    }

    fn navigate_to_breadcrumb(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx >= self.breadcrumbs.len() {
            return;
        }
        let Some(repo) = self.opened_repo.clone() else {
            return;
        };
        self.breadcrumbs.truncate(idx + 1);
        let target = self.breadcrumbs[idx].clone();
        self.selected_entry_path = None;
        self.load_tree(repo, target.tree_id, target.full_path, cx);
    }

    fn navigate_up(&mut self, cx: &mut Context<Self>) {
        if self.breadcrumbs.len() > 1 {
            let target_idx = self.breadcrumbs.len() - 2;
            self.navigate_to_breadcrumb(target_idx, cx);
        }
    }

    fn load_tree(
        &mut self,
        repo: Arc<OpenedRepo>,
        tree_id: TreeId,
        path: String,
        cx: &mut Context<Self>,
    ) {
        // Instant 0ms cache hit if we've already visited this TreeId!
        if let Some(cached_entries) = self
            .repo_cache
            .get(&repo.repo_id)
            .and_then(|c| c.trees.get(&tree_id))
            .cloned()
        {
            let count = cached_entries.len();
            self.entries = cached_entries;
            self.recompute_entry_filter(cx);
            self.entries_scroll_handle
                .scroll_to_item(0, ScrollStrategy::Top);
            self.loading_message = None;
            self.error_message = None;
            self.status_message = format!("{path} • {count} item(s)");
            cx.notify();
            return;
        }

        self.loading_message = Some(format!("Loading {path}..."));
        self.error_message = None;
        cx.notify();

        let expected_repo_id = repo.repo_id.clone();
        let expected_snap_id = self.selected_snapshot_id.clone();
        cx.spawn(async move |this, cx| {
            let path_for_bg = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { repo.list_tree(tree_id, &path_for_bg) })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.selected_repo_id.as_deref() != Some(expected_repo_id.as_str())
                    || app.selected_snapshot_id != expected_snap_id
                {
                    return;
                }
                app.loading_message = None;
                match result {
                    Ok(entries) => {
                        let count = entries.len();
                        if let Some(cache) = app.repo_cache.get_mut(&expected_repo_id) {
                            cache.trees.insert(tree_id, entries.clone());
                        }
                        app.entries = entries;
                        app.recompute_entry_filter(cx);
                        app.entries_scroll_handle
                            .scroll_to_item(0, ScrollStrategy::Top);
                        app.status_message = format!("{path} • {count} item(s)");
                    }
                    Err(err) => {
                        app.error_message = Some(format!("Failed to list {path}: {err:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn mount_or_unmount_webdav_drive(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.webdav.clone() else {
            return;
        };

        if handle.mounted_drive().is_some() {
            self.loading_message = Some("Unmounting drive...".to_string());
            cx.notify();
            cx.spawn(async move |this, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move { handle.unmount_drive() })
                    .await;
                let _ = this.update(cx, |app, cx| {
                    app.loading_message = None;
                    match res {
                        Ok(Some(letter)) => {
                            app.status_message = format!("Unmounted drive {letter}");
                        }
                        Ok(None) => {}
                        Err(err) => {
                            app.error_message = Some(format!("Unmount failed: {err:#}"));
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        self.error_message = None;
        self.loading_message = Some("Mounting WebDAV as Windows drive...".to_string());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { handle.mount_drive() })
                .await;
            let _ = this.update(cx, |app, cx| {
                app.loading_message = None;
                match res {
                    Ok(letter) => {
                        let drive_root = PathBuf::from(format!("{letter}\\"));
                        app.status_message = format!("Mounted snapshots at {letter}\\");
                        cx.open_with_system(&drive_root);
                    }
                    Err(err) => {
                        app.error_message = Some(format!("{err:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_webdav(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.webdav.take() {
            let url = handle.url();
            handle.stop();
            self.status_message = format!("Stopped WebDAV server ({url})");
            cx.notify();
            return;
        }

        let Some(repo_id) = self.selected_repo_id.clone() else {
            return;
        };
        let Some(cfg) = self
            .config
            .repositories
            .iter()
            .find(|r| r.id == repo_id)
            .cloned()
        else {
            return;
        };
        let cached_full = self
            .repo_cache
            .get(&repo_id)
            .and_then(|c| c.full_repo.clone());

        let label = format!("Starting WebDAV for '{}'...", cfg.name);
        self.error_message = None;
        self.live_progress.set_manual(label.clone());
        self.progress_snapshot = self.live_progress.snapshot();
        self.loading_message = Some(label);
        cx.notify();
        self.start_progress_poller(repo_id.clone(), cx);

        let progress_bg = self.live_progress.clone();
        cx.spawn(async move |this, cx| {
            let repo_name = cfg.name.clone();
            let repo_id_bg = repo_id.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let full = match cached_full {
                        Some(f) => f,
                        None => open_full_repository(&cfg, progress_bg.clone())?,
                    };
                    progress_bg.set_manual("Building WebDAV snapshot VFS...");
                    let handle = start_webdav_server(repo_id_bg, repo_name, full.clone(), 8088)?;
                    Ok::<_, anyhow::Error>((full, handle))
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.live_progress.clear();
                app.progress_snapshot = ProgressSnapshot::default();
                app.loading_message = None;
                match result {
                    Ok((full, handle)) => {
                        if let Some(cache) = app.repo_cache.get_mut(&repo_id) {
                            cache.full_repo = Some(full);
                        }
                        let url = handle.url();
                        let unc = handle.unc_path();
                        app.status_message =
                            format!("WebDAV running at {url} • Explorer: {unc}");
                        app.webdav = Some(handle);
                    }
                    Err(err) => {
                        app.error_message = Some(format!("Failed to start WebDAV: {err:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_dark = !self.is_dark;
        apply_backtrail_theme(self.is_dark, Some(window), cx);
        self.config.set_dark_theme(self.is_dark);
        let _ = self.config.save();
        cx.notify();
    }

    fn start_progress_poller(&self, repo_id: String, cx: &mut Context<Self>) {
        let progress_for_poll = self.live_progress.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let snap = progress_for_poll.snapshot();
                let keep_polling = this
                    .update(cx, |app, cx| {
                        if app.selected_repo_id.as_deref() != Some(repo_id.as_str())
                            || app.loading_message.is_none()
                        {
                            return false;
                        }
                        if app.progress_snapshot != snap {
                            app.progress_snapshot = snap;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_polling {
                    break;
                }
            }
        })
        .detach();
    }

    fn active_repo_and_snapshot(&self) -> Option<(RepoConfig, SnapshotInfo, Option<FullRepo>)> {
        let repo_id = self.selected_repo_id.as_ref()?;
        let cfg = self
            .config
            .repositories
            .iter()
            .find(|r| &r.id == repo_id)?
            .clone();
        let snap_id = self.selected_snapshot_id.as_ref()?;
        let snap = self.snapshots.iter().find(|s| &s.id == snap_id)?.clone();
        let cached_full = self
            .repo_cache
            .get(repo_id)
            .and_then(|c| c.full_repo.clone());
        Some((cfg, snap, cached_full))
    }

    fn open_selected_file(&mut self, entry: BrowserEntry, cx: &mut Context<Self>) {
        if entry.kind != EntryKind::File {
            return;
        }
        let Some((cfg, snap, cached_full)) = self.active_repo_and_snapshot() else {
            return;
        };

        let dest_file = std::env::temp_dir()
            .join("rustic-gui-preview")
            .join(&snap.short_id)
            .join(&entry.name);

        let repo_id = cfg.id.clone();
        let label = format!("Opening '{}'...", entry.name);
        self.error_message = None;
        self.live_progress.set_manual(label.clone());
        self.progress_snapshot = self.live_progress.snapshot();
        self.loading_message = Some(label);
        cx.notify();
        self.start_progress_poller(repo_id.clone(), cx);

        let progress_bg = self.live_progress.clone();
        cx.spawn(async move |this, cx| {
            let entry_path = entry.full_path.clone();
            let entry_name = entry.name.clone();
            let dest_for_bg = dest_file.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let full = match cached_full {
                        Some(f) => f,
                        None => open_full_repository(&cfg, progress_bg.clone())?,
                    };
                    progress_bg.set_manual(format!("Extracting '{entry_name}'..."));
                    let path = full.extract_file(snap.tree_id, &entry_path, &dest_for_bg)?;
                    Ok::<_, anyhow::Error>((full, path))
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.live_progress.clear();
                app.progress_snapshot = ProgressSnapshot::default();
                app.loading_message = None;
                match result {
                    Ok((full, path)) => {
                        if let Some(cache) = app.repo_cache.get_mut(&repo_id) {
                            cache.full_repo = Some(full);
                        }
                        app.status_message = format!("Opened {}", path.display());
                        cx.open_with_system(&path);
                    }
                    Err(err) => {
                        app.error_message = Some(format!("Failed to open file: {err:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn restore_selected_file(&mut self, entry: BrowserEntry, cx: &mut Context<Self>) {
        if entry.kind != EntryKind::File {
            return;
        }
        let Some((cfg, snap, cached_full)) = self.active_repo_and_snapshot() else {
            return;
        };

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select destination folder to restore file".into()),
        });

        let repo_id = cfg.id.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(dest_dir) = paths.into_iter().next() else {
                return;
            };
            let dest_file: PathBuf = dest_dir.join(&entry.name);

            let progress_bg = match this.update(cx, |app, cx| {
                let label = format!("Restoring '{}'...", entry.name);
                app.error_message = None;
                app.live_progress.set_manual(label.clone());
                app.progress_snapshot = app.live_progress.snapshot();
                app.loading_message = Some(label);
                cx.notify();
                app.start_progress_poller(repo_id.clone(), cx);
                app.live_progress.clone()
            }) {
                Ok(p) => p,
                Err(_) => return,
            };

            let entry_path = entry.full_path.clone();
            let entry_name = entry.name.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let full = match cached_full {
                        Some(f) => f,
                        None => open_full_repository(&cfg, progress_bg.clone())?,
                    };
                    progress_bg.set_manual(format!("Restoring '{entry_name}'..."));
                    let path = full.extract_file(snap.tree_id, &entry_path, &dest_file)?;
                    Ok::<_, anyhow::Error>((full, path))
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.live_progress.clear();
                app.progress_snapshot = ProgressSnapshot::default();
                app.loading_message = None;
                match result {
                    Ok((full, path)) => {
                        if let Some(cache) = app.repo_cache.get_mut(&repo_id) {
                            cache.full_repo = Some(full);
                        }
                        app.status_message = format!("Restored to {}", path.display());
                        cx.reveal_path(&path);
                    }
                    Err(err) => {
                        app.error_message = Some(format!("Failed to restore file: {err:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn download_current_directory(&mut self, cx: &mut Context<Self>) {
        let Some((cfg, snap, cached_full)) = self.active_repo_and_snapshot() else {
            return;
        };
        let current_bc = self.breadcrumbs.last().cloned();
        let repo_path = current_bc
            .as_ref()
            .map(|b| b.full_path.clone())
            .unwrap_or_else(|| "/".to_string());
        let folder_name = current_bc
            .as_ref()
            .filter(|b| b.label != "/")
            .map(|b| b.label.clone())
            .unwrap_or_else(|| format!("snapshot-{}", snap.short_id));

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select destination folder for directory download".into()),
        });

        let repo_id = cfg.id.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen_dir) = paths.into_iter().next() else {
                return;
            };
            let target_dir = chosen_dir.join(&folder_name);

            let progress_bg = match this.update(cx, |app, cx| {
                let label = format!("Downloading '{folder_name}'...");
                app.error_message = None;
                app.live_progress.set_manual(label.clone());
                app.progress_snapshot = app.live_progress.snapshot();
                app.loading_message = Some(label);
                cx.notify();
                app.start_progress_poller(repo_id.clone(), cx);
                app.live_progress.clone()
            }) {
                Ok(p) => p,
                Err(_) => return,
            };

            let result = cx
                .background_executor()
                .spawn(async move {
                    let full = match cached_full {
                        Some(f) => f,
                        None => open_full_repository(&cfg, progress_bg.clone())?,
                    };
                    progress_bg.set_manual(format!("Restoring '{folder_name}'..."));
                    let path = full.restore_directory(snap.tree_id, &repo_path, &target_dir)?;
                    Ok::<_, anyhow::Error>((full, path))
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                app.live_progress.clear();
                app.progress_snapshot = ProgressSnapshot::default();
                app.loading_message = None;
                match result {
                    Ok((full, path)) => {
                        if let Some(cache) = app.repo_cache.get_mut(&repo_id) {
                            cache.full_repo = Some(full);
                        }
                        app.status_message = format!("Downloaded folder to {}", path.display());
                        cx.reveal_path(&path);
                    }
                    Err(err) => {
                        app.error_message = Some(format!("Failed to download folder: {err:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_or_run_compare(
        &mut self,
        snap: SnapshotInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.opened_repo.is_none() {
            self.status_message = "Still indexing repository trees — wait a moment to compare.".into();
            cx.notify();
            return;
        }
        match self.compare_base.take() {
            None => {
                let short = snap.short_id.clone();
                self.compare_base = Some(snap);
                self.status_message =
                    format!("Compare base set to {short} • click 'vs' on another snapshot");
                cx.notify();
            }
            Some(base) if base.id == snap.id => {
                self.status_message = "Compare cancelled.".into();
                cx.notify();
            }
            Some(base) => {
                self.open_compare_modal(base, snap, window, cx);
            }
        }
    }

    fn open_compare_modal(
        &mut self,
        base_snap: SnapshotInfo,
        target_snap: SnapshotInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.opened_repo.clone() else {
            return;
        };

        let filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter changed paths...")
        });
        let sub = cx.subscribe(&filter_input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.recompute_compare_filter(cx);
                cx.notify();
            }
        });

        let left_tree = base_snap.tree_id;
        let right_tree = target_snap.tree_id;
        let expected_base = base_snap.id.clone();
        let expected_target = target_snap.id.clone();

        self.compare_modal = Some(CompareModalState {
            base_snap,
            target_snap,
            loading: true,
            error: None,
            diff: None,
            filter_kind: None,
            filter_input,
            filtered_indices: Vec::new(),
            scroll_handle: UniformListScrollHandle::new(),
            _sub: sub,
        });
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { repo.diff_trees(left_tree, right_tree) })
                .await;

            let _ = this.update(cx, |app, cx| {
                let Some(modal) = app.compare_modal.as_mut() else {
                    return;
                };
                if modal.base_snap.id != expected_base || modal.target_snap.id != expected_target {
                    return;
                }
                modal.loading = false;
                match result {
                    Ok(diff) => {
                        let count = diff.entries.len();
                        modal.diff = Some(diff);
                        modal.filtered_indices = (0..count).collect();
                    }
                    Err(err) => {
                        modal.error = Some(format!("Compare failed: {err:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn swap_compare_snapshots(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = self.compare_modal.take() else {
            return;
        };
        self.open_compare_modal(modal.target_snap, modal.base_snap, window, cx);
    }

    fn recompute_compare_filter(&mut self, cx: &App) {
        let Some(modal) = self.compare_modal.as_mut() else {
            return;
        };
        let Some(ref diff) = modal.diff else {
            modal.filtered_indices.clear();
            return;
        };
        let query = modal
            .filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let kind_filter = modal.filter_kind;
        modal.filtered_indices = diff
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                if let Some(k) = kind_filter {
                    if e.kind != k {
                        return false;
                    }
                }
                if !query.is_empty() && !e.path.to_ascii_lowercase().contains(&query) {
                    return false;
                }
                true
            })
            .map(|(i, _)| i)
            .collect();
        modal
            .scroll_handle
            .scroll_to_item(0, ScrollStrategy::Top);
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.repo_modal.is_some() || self.compare_modal.is_some() || self.active_tab != AppTab::Browser {
            return;
        }

        // Ctrl+F focuses the active filter input even if focus is elsewhere.
        if event.keystroke.modifiers.control && event.keystroke.key.eq_ignore_ascii_case("f") {
            let target = if self.selected_snapshot_id.is_some() {
                &self.file_filter_input
            } else {
                &self.snapshot_filter_input
            };
            target.update(cx, |input, cx| input.focus(window, cx));
            return;
        }

        if window.has_focused_input(cx) {
            return;
        }

        match event.keystroke.key.as_str() {
            "backspace" => {
                self.navigate_up(cx);
            }
            "down" => {
                if self.filtered_entry_indices.is_empty() {
                    return;
                }
                let next_row = match self.selected_entry_path.as_deref() {
                    Some(cur) => self
                        .filtered_entry_indices
                        .iter()
                        .position(|&i| self.entries.get(i).map(|e| e.full_path.as_str()) == Some(cur))
                        .map(|p| (p + 1).min(self.filtered_entry_indices.len() - 1))
                        .unwrap_or(0),
                    None => 0,
                };
                if let Some(&entry_idx) = self.filtered_entry_indices.get(next_row) {
                    if let Some(entry) = self.entries.get(entry_idx) {
                        self.selected_entry_path = Some(entry.full_path.clone());
                        self.entries_scroll_handle
                            .scroll_to_item(next_row, ScrollStrategy::Center);
                        cx.notify();
                    }
                }
            }
            "up" => {
                if self.filtered_entry_indices.is_empty() {
                    return;
                }
                let prev_row = match self.selected_entry_path.as_deref() {
                    Some(cur) => self
                        .filtered_entry_indices
                        .iter()
                        .position(|&i| self.entries.get(i).map(|e| e.full_path.as_str()) == Some(cur))
                        .map(|p| p.saturating_sub(1))
                        .unwrap_or(0),
                    None => 0,
                };
                if let Some(&entry_idx) = self.filtered_entry_indices.get(prev_row) {
                    if let Some(entry) = self.entries.get(entry_idx) {
                        self.selected_entry_path = Some(entry.full_path.clone());
                        self.entries_scroll_handle
                            .scroll_to_item(prev_row, ScrollStrategy::Center);
                        cx.notify();
                    }
                }
            }
            "enter" => {
                let selected = self
                    .selected_entry_path
                    .as_deref()
                    .and_then(|p| self.entries.iter().find(|e| e.full_path == p))
                    .cloned();
                if let Some(entry) = selected {
                    if entry.kind == EntryKind::Directory {
                        self.navigate_into_entry(&entry, cx);
                    } else if entry.kind == EntryKind::File {
                        self.open_selected_file(entry, cx);
                    }
                }
            }
            _ => {}
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().colors;
        let active_repo_name = self
            .selected_repo_id
            .as_ref()
            .and_then(|id| self.config.repositories.iter().find(|r| &r.id == id))
            .map(|r| r.name.clone())
            .unwrap_or_else(|| "No repository connected".to_string());

        let (progress_ratio, progress_text) = if self.loading_message.is_some() {
            let p = &self.progress_snapshot;
            let title = if !p.title.is_empty() {
                p.title.clone()
            } else {
                self.loading_message.clone().unwrap_or_default()
            };
            match p.total {
                Some(total) if total > 0 => {
                    let frac = (p.current as f32 / total as f32).clamp(0.0, 1.0);
                    let pct = (frac * 100.0).round() as u32;
                    let detail = if p.is_bytes {
                        format!(
                            "{title} ({} / {}, {pct}%)",
                            format_bytes(p.current),
                            format_bytes(total)
                        )
                    } else {
                        format!("{title} ({} / {}, {pct}%)", p.current, total)
                    };
                    (Some(frac), Some(detail))
                }
                _ => {
                    let detail = if p.current > 0 {
                        format!("{title} ({})", p.current)
                    } else {
                        title
                    };
                    (Some(0.35), Some(detail))
                }
            }
        } else {
            (None, None)
        };

        v_flex()
            .w_full()
            .bg(theme.sidebar)
            .child(
                h_flex()
                    .h(px(46.0))
                    .px_4()
                    .justify_between()
                    .items_center()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .flex_shrink_0()
                                    .child(
                                        img(self.logo_image.clone())
                                            .w(px(24.0))
                                            .h(px(24.0))
                                            .flex_shrink_0(),
                                    )
                                    .child(
                                        div()
                                            .font_semibold()
                                            .text_sm()
                                            .text_color(theme.foreground)
                                            .child("Backtrail"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .p(px(2.0))
                                    .gap_1()
                                    .rounded_md()
                                    .bg(theme.secondary)
                                    .child(
                                        Button::new("tab-dashboard")
                                            .xsmall()
                                            .icon(IconName::LayoutDashboard)
                                            .label("Dashboard")
                                            .when(self.active_tab == AppTab::Dashboard, |b| {
                                                b.primary()
                                            })
                                            .when(self.active_tab != AppTab::Dashboard, |b| {
                                                b.ghost()
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.active_tab = AppTab::Dashboard;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("tab-browser")
                                            .xsmall()
                                            .icon(IconName::FolderOpen)
                                            .label("Browser")
                                            .when(self.active_tab == AppTab::Browser, |b| {
                                                b.primary()
                                            })
                                            .when(self.active_tab != AppTab::Browser, |b| b.ghost())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.active_tab = AppTab::Browser;
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .when(self.active_tab == AppTab::Browser, |el| {
                                el.child(
                                    div()
                                        .px_2()
                                        .py(px(2.0))
                                        .rounded_md()
                                        .bg(theme.secondary)
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(active_repo_name),
                                )
                            })
                            .when_some(progress_text, |el, msg| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.primary)
                                        .truncate()
                                        .child(msg),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .flex_shrink_0()
                            .when_some(self.webdav.clone(), |el, dav| {
                                let url_open = dav.url();
                                let url_copy = dav.url();
                                let unc_copy = dav.unc_path();
                                let mounted = dav.mounted_drive();
                                el.when_some(mounted.clone(), |el, letter| {
                                    let drive_path = PathBuf::from(format!("{letter}\\"));
                                    el.child(
                                        Button::new("webdav-open-drive")
                                            .small()
                                            .primary()
                                            .icon(IconName::FolderOpen)
                                            .label(format!("Open {letter}"))
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                cx.open_with_system(&drive_path);
                                            })),
                                    )
                                    .child(
                                        Button::new("webdav-unmount")
                                            .small()
                                            .ghost()
                                            .label(format!("Unmount {letter}"))
                                            .disabled(self.loading_message.is_some())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.mount_or_unmount_webdav_drive(cx);
                                            })),
                                    )
                                })
                                .when(mounted.is_none(), |el| {
                                    el.child(
                                        Button::new("webdav-mount-drive")
                                            .small()
                                            .primary()
                                            .icon(IconName::Folder)
                                            .label("Mount Drive")
                                            .disabled(self.loading_message.is_some())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.mount_or_unmount_webdav_drive(cx);
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("webdav-open-browser")
                                        .small()
                                        .ghost()
                                        .icon(IconName::ExternalLink)
                                        .label(format!(":{}", dav.port))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.open_url(&url_open);
                                        })),
                                )
                                .child(
                                    Button::new("webdav-copy-url")
                                        .small()
                                        .ghost()
                                        .icon(IconName::Copy)
                                        .label("Copy DAV")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                url_copy.clone(),
                                            ));
                                            this.status_message = format!(
                                                "Copied {url_copy} (Explorer UNC: {unc_copy})"
                                            );
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("webdav-stop")
                                        .small()
                                        .danger()
                                        .label("Stop WebDAV")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toggle_webdav(cx);
                                        })),
                                )
                            })
                            .when(
                                self.active_tab == AppTab::Browser
                                    && self.webdav.is_none()
                                    && self.opened_repo.is_some(),
                                |el| {
                                    el.child(
                                        Button::new("webdav-start")
                                            .small()
                                            .ghost()
                                            .icon(IconName::Globe)
                                            .label("WebDAV")
                                            .disabled(self.loading_message.is_some())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.toggle_webdav(cx);
                                            })),
                                    )
                                },
                            )
                            .when(
                                self.active_tab == AppTab::Browser && self.selected_repo_id.is_some(),
                                |el| {
                                    let repo_id = self.selected_repo_id.clone().unwrap();
                                    el.child(
                                        Button::new("refresh-repo")
                                            .small()
                                            .ghost()
                                            .icon(IconName::Redo)
                                            .label("Refresh")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.connect_repository(repo_id.clone(), true, cx);
                                            })),
                                    )
                                },
                            )
                            .child(
                                Button::new("toggle-theme")
                                    .small()
                                    .ghost()
                                    .icon(if self.is_dark {
                                        IconName::Sun
                                    } else {
                                        IconName::Moon
                                    })
                                    .label(if self.is_dark { "Light" } else { "Dark" })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_theme(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("header-add-repo")
                                    .small()
                                    .primary()
                                    .icon(IconName::Plus)
                                    .label("Add Location")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_repo_modal(None, window, cx);
                                    })),
                            ),
                    ),
            )
            // Fixed 3px progress strip — never changes layout height (zero UI jump!)
            .child(
                div()
                    .h(px(3.0))
                    .w_full()
                    .bg(theme.border)
                    .overflow_hidden()
                    .when_some(progress_ratio, |el, frac| {
                        el.child(div().h_full().w(relative(frac)).bg(theme.primary))
                    }),
            )
    }

    fn render_locations_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().colors;
        let repos = self.config.repositories.clone();

        v_flex()
            .size_full()
            .min_w_0()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("BACKUP LOCATIONS"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{}", repos.len())),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p_2()
                    .child(if repos.is_empty() {
                        v_flex()
                            .gap_3()
                            .p_4()
                            .items_center()
                            .child(
                                Icon::new(IconName::FolderOpen)
                                    .large()
                                    .text_color(theme.muted_foreground),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("No backup locations yet."),
                            )
                            .child(
                                Button::new("empty-add-repo")
                                    .small()
                                    .primary()
                                    .icon(IconName::Plus)
                                    .label("Configure Location")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_repo_modal(None, window, cx);
                                    })),
                            )
                            .into_any_element()
                    } else {
                        v_flex()
                            .gap_1()
                            .children(repos.into_iter().map(|repo| {
                                let is_selected =
                                    self.selected_repo_id.as_deref() == Some(repo.id.as_str());
                                let repo_id_click = repo.id.clone();
                                let repo_for_edit = repo.clone();
                                let repo_id_del = repo.id.clone();
                                let badge = repo.backend_badge();
                                let subtitle = repo
                                    .options
                                    .get("bucket")
                                    .map(|b| format!("{}/{}", repo.repository, b))
                                    .unwrap_or_else(|| repo.repository.clone());

                                div()
                                    .id(SharedString::from(format!("repo-{}", repo.id)))
                                    .p_2()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(if is_selected {
                                        theme.primary
                                    } else {
                                        theme.sidebar
                                    })
                                    .bg(if is_selected {
                                        theme.list_active
                                    } else {
                                        theme.sidebar
                                    })
                                    .hover(|s| s.bg(theme.list_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.connect_repository(repo_id_click.clone(), false, cx);
                                    }))
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_medium()
                                                    .text_color(theme.foreground)
                                                    .truncate()
                                                    .child(repo.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded_sm()
                                                    .bg(theme.secondary)
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(badge),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .mt_1()
                                            .justify_between()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .font_family(MONO_FONT)
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .truncate()
                                                    .child(subtitle),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_shrink_0()
                                                    .gap(px(2.0))
                                                    .child(
                                                        Button::new(SharedString::from(format!(
                                                            "edit-{}",
                                                            repo.id
                                                        )))
                                                        .xsmall()
                                                        .ghost()
                                                        .icon(IconName::Settings2)
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                cx.stop_propagation();
                                                                this.open_repo_modal(
                                                                    Some(&repo_for_edit),
                                                                    window,
                                                                    cx,
                                                                );
                                                            },
                                                        )),
                                                    )
                                                    .child(
                                                        Button::new(SharedString::from(format!(
                                                            "del-{}",
                                                            repo.id
                                                        )))
                                                        .xsmall()
                                                        .ghost()
                                                        .icon(IconName::Delete)
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.delete_repository(
                                                                repo_id_del.clone(),
                                                                cx,
                                                            );
                                                        })),
                                                    ),
                                            ),
                                    )
                            }))
                            .into_any_element()
                    }),
            )
    }

    fn render_snapshots_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().colors;
        let total = self.snapshots.len();
        let shown = self.filtered_snapshot_indices.len();

        v_flex()
            .size_full()
            .min_w_0()
            .bg(theme.background)
            .border_r_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(theme.muted_foreground)
                            .child("SNAPSHOTS"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{shown}/{total}")),
                    ),
            )
            .child(
                v_flex()
                    .p_2()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(Input::new(&self.snapshot_filter_input).small().cleanable(true))
                    .when_some(self.compare_base.clone(), |el, base| {
                        el.child(
                            h_flex()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(theme.accent)
                                .justify_between()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .font_family(MONO_FONT)
                                        .text_xs()
                                        .text_color(theme.accent_foreground)
                                        .truncate()
                                        .child(format!("Base {} — click 'vs'", base.short_id)),
                                )
                                .child(
                                    Button::new("cancel-compare-base")
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.compare_base = None;
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .when(self.available_hosts.len() > 1, |el| {
                        let hosts = self.available_hosts.clone();
                        let selected = self.selected_host_filter.clone();
                        el.child(
                            h_flex()
                                .gap_1()
                                .flex_wrap()
                                .child(
                                    Button::new("host-all")
                                        .xsmall()
                                        .label("All Hosts")
                                        .when(selected.is_none(), |b| b.primary())
                                        .when(selected.is_some(), |b| b.ghost())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.selected_host_filter = None;
                                            this.recompute_snapshot_filter(cx);
                                            this.snapshots_scroll_handle
                                                .scroll_to_item(0, ScrollStrategy::Top);
                                            cx.notify();
                                        })),
                                )
                                .children(hosts.into_iter().enumerate().map(|(i, host)| {
                                    let is_sel = selected.as_deref() == Some(host.as_str());
                                    let host_click = host.clone();
                                    Button::new(SharedString::from(format!("host-{i}")))
                                        .xsmall()
                                        .label(host)
                                        .when(is_sel, |b| b.primary())
                                        .when(!is_sel, |b| b.ghost())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected_host_filter = Some(host_click.clone());
                                            this.recompute_snapshot_filter(cx);
                                            this.snapshots_scroll_handle
                                                .scroll_to_item(0, ScrollStrategy::Top);
                                            cx.notify();
                                        }))
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(if self.selected_repo_id.is_none() {
                        div()
                            .p_4()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Select a backup location on the left to list its snapshots.")
                            .into_any_element()
                    } else if shown == 0 {
                        div()
                            .p_4()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(if self.loading_message.is_some() {
                                "Loading snapshots..."
                            } else if total == 0 {
                                "This repository has no snapshots yet."
                            } else {
                                "No snapshots match your filter."
                            })
                            .into_any_element()
                    } else {
                        let scroll_handle = self.snapshots_scroll_handle.clone();
                        div()
                            .relative()
                            .size_full()
                            .child(
                                uniform_list(
                                    "snapshots-virtual-list",
                                    shown,
                                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                                        let theme = cx.theme().colors;
                                        let mut cards = Vec::with_capacity(range.len());
                                        for row_idx in range {
                                            let Some(&snap_idx) =
                                                this.filtered_snapshot_indices.get(row_idx)
                                            else {
                                                continue;
                                            };
                                            let Some(snap) = this.snapshots.get(snap_idx) else {
                                                continue;
                                            };

                                            let is_selected = this.selected_snapshot_id.as_deref()
                                                == Some(snap.id.as_str());
                                            let snap_click = snap.clone();
                                            let paths_line = if snap.paths.is_empty() {
                                                "(no paths)".to_string()
                                            } else {
                                                snap.paths.join(", ")
                                            };
                                            let host_user = if snap.username.is_empty() {
                                                snap.hostname.clone()
                                            } else {
                                                format!("{}@{}", snap.username, snap.hostname)
                                            };
                                            let stats_line =
                                                match (snap.total_files, snap.total_bytes) {
                                                    (Some(files), Some(bytes)) => Some(format!(
                                                        "{files} files • {}",
                                                        format_bytes(bytes)
                                                    )),
                                                    _ => None,
                                                };
                                            let tags_text = if snap.tags.is_empty() {
                                                None
                                            } else {
                                                Some(snap.tags.join(", "))
                                            };
                                            let delta_badge = match (snap.files_new, snap.files_changed) {
                                                (Some(n), Some(c)) if n > 0 || c > 0 => {
                                                    Some(format!("+{n} ~{c}"))
                                                }
                                                _ => None,
                                            };
                                            let err_count = snap.error_count;
                                            let snap_for_diff = snap.clone();
                                            let is_compare_base = this
                                                .compare_base
                                                .as_ref()
                                                .map(|b| b.id == snap.id)
                                                .unwrap_or(false);
                                            let diff_label = if is_compare_base {
                                                "Cancel"
                                            } else if this.compare_base.is_some() {
                                                "vs"
                                            } else {
                                                "Diff"
                                            };

                                            cards.push(
                                                div()
                                                    .px_2()
                                                    .py(px(3.0))
                                                    .h(px(108.0))
                                                    .w_full()
                                                    .child(
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "vsnap-{row_idx}"
                                                            )))
                                                            .size_full()
                                                            .overflow_hidden()
                                                            .p_2()
                                                            .rounded_md()
                                                            .cursor_pointer()
                                                            .border_1()
                                                            .border_color(if is_selected {
                                                                theme.primary
                                                            } else {
                                                                theme.border
                                                            })
                                                            .bg(if is_selected {
                                                                theme.list_active
                                                            } else {
                                                                theme.list
                                                            })
                                                            .hover(|s| s.bg(theme.list_hover))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.select_snapshot(
                                                                        snap_click.clone(),
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(
                                                                h_flex()
                                                                    .justify_between()
                                                                    .items_center()
                                                                    .gap_2()
                                                                    .child(
                                                                        div()
                                                                            .flex_shrink_0()
                                                                            .px(px(6.0))
                                                                            .py(px(1.0))
                                                                            .rounded_sm()
                                                                            .bg(theme.secondary)
                                                                            .font_family(MONO_FONT)
                                                                            .text_xs()
                                                                            .font_semibold()
                                                                            .text_color(
                                                                                theme.foreground,
                                                                            )
                                                                            .child(
                                                                                snap.short_id
                                                                                    .clone(),
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .flex_shrink_0()
                                                                            .font_family(MONO_FONT)
                                                                            .text_xs()
                                                                            .text_color(
                                                                                theme
                                                                                    .muted_foreground,
                                                                            )
                                                                            .child(
                                                                                snap.time_display
                                                                                    .clone(),
                                                                            ),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .mt_1()
                                                                    .text_xs()
                                                                    .font_medium()
                                                                    .text_color(theme.foreground)
                                                                    .truncate()
                                                                    .child(paths_line),
                                                            )
                                                            .child(
                                                                h_flex()
                                                                    .mt_1()
                                                                    .justify_between()
                                                                    .items_center()
                                                                    .gap_2()
                                                                    .child(
                                                                        div()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .text_xs()
                                                                            .text_color(
                                                                                theme
                                                                                    .muted_foreground,
                                                                            )
                                                                            .truncate()
                                                                            .child(host_user),
                                                                    )
                                                                    .when_some(
                                                                        stats_line,
                                                                        |el, s| {
                                                                            el.child(
                                                                                div()
                                                                                    .flex_shrink_0()
                                                                                    .text_xs()
                                                                                    .text_color(
                                                                                        theme
                                                                                            .muted_foreground,
                                                                                    )
                                                                                    .child(s),
                                                                            )
                                                                        },
                                                                    ),
                                                            )
                                                            .child(
                                                                h_flex()
                                                                    .mt(px(2.0))
                                                                    .justify_between()
                                                                    .items_center()
                                                                    .gap_2()
                                                                    .child(
                                                                        div()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .text_xs()
                                                                            .text_color(theme.primary)
                                                                            .truncate()
                                                                            .child(
                                                                                tags_text
                                                                                    .map(|t| format!("#{t}"))
                                                                                    .unwrap_or_default(),
                                                                            ),
                                                                    )
                                                                    .when_some(
                                                                        delta_badge,
                                                                        |el, d| {
                                                                            el.child(
                                                                                div()
                                                                                    .flex_shrink_0()
                                                                                    .px(px(4.0))
                                                                                    .rounded_sm()
                                                                                    .bg(theme.secondary)
                                                                                    .text_xs()
                                                                                    .text_color(
                                                                                        theme
                                                                                            .muted_foreground,
                                                                                    )
                                                                                    .child(d),
                                                                            )
                                                                        },
                                                                    )
                                                                    .when(err_count > 0, |el| {
                                                                        el.child(
                                                                            div()
                                                                                .flex_shrink_0()
                                                                                .px(px(4.0))
                                                                                .rounded_sm()
                                                                                .bg(theme.danger)
                                                                                .text_xs()
                                                                                .text_color(
                                                                                    theme
                                                                                        .danger_foreground,
                                                                                )
                                                                                .child(format!(
                                                                                    "!{err_count}"
                                                                                )),
                                                                        )
                                                                    })
                                                                    .child(
                                                                        Button::new(SharedString::from(format!(
                                                                            "diff-snap-{row_idx}"
                                                                        )))
                                                                        .xsmall()
                                                                        .when(is_compare_base, |b| b.danger())
                                                                        .when(!is_compare_base && this.compare_base.is_some(), |b| b.primary())
                                                                        .when(this.compare_base.is_none(), |b| b.ghost())
                                                                        .label(diff_label)
                                                                        .on_click(cx.listener(
                                                                            move |this, _, window, cx| {
                                                                                cx.stop_propagation();
                                                                                this.start_or_run_compare(
                                                                                    snap_for_diff.clone(),
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                    ),
                                                            ),
                                                    ),
                                            );
                                        }
                                        cards
                                    }),
                                )
                                .size_full()
                                .track_scroll(scroll_handle.clone()),
                            )
                            .vertical_scrollbar(&scroll_handle)
                            .into_any_element()
                    }),
            )
    }

    fn render_browser_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().colors;
        let can_go_up = self.breadcrumbs.len() > 1;
        let breadcrumbs = self.breadcrumbs.clone();
        let visible_count = self.filtered_entry_indices.len();

        let selected_entry = self
            .selected_entry_path
            .as_ref()
            .and_then(|p| self.entries.iter().find(|e| &e.full_path == p))
            .cloned();

        let mut folder_count = 0usize;
        let mut total_size = 0u64;
        for &idx in &self.filtered_entry_indices {
            if let Some(e) = self.entries.get(idx) {
                if e.kind == EntryKind::Directory {
                    folder_count += 1;
                } else {
                    total_size += e.size;
                }
            }
        }
        let file_count = visible_count.saturating_sub(folder_count);

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.background)
            .child(
                h_flex()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        Button::new("nav-up")
                            .small()
                            .ghost()
                            .icon(IconName::ArrowUp)
                            .disabled(!can_go_up)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.navigate_up(cx);
                            })),
                    )
                    .child(
                        {
                            // Keep the most recent folders visible so the current folder is never chopped off.
                            let total_bc = breadcrumbs.len();
                            let max_visible = 4usize;
                            let skip = total_bc.saturating_sub(max_visible);
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.0))
                                .items_center()
                                .overflow_hidden()
                                .when(skip > 0, |el| {
                                    el.child(
                                        Button::new("bc-root-jump")
                                            .xsmall()
                                            .ghost()
                                            .label("…")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.navigate_to_breadcrumb(0, cx);
                                            })),
                                    )
                                })
                                .children(breadcrumbs.into_iter().enumerate().skip(skip).map(
                                    |(idx, bc)| {
                                        let is_last = idx + 1 == total_bc;
                                        h_flex()
                                            .gap(px(2.0))
                                            .items_center()
                                            .flex_shrink_0()
                                            .when(idx > skip || skip > 0, |el| {
                                                el.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child("/"),
                                                )
                                            })
                                            .child(
                                                Button::new(SharedString::from(format!("bc-{idx}")))
                                                    .xsmall()
                                                    .ghost()
                                                    .label(bc.label)
                                                    .when(is_last, |b| b.font_semibold())
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.navigate_to_breadcrumb(idx, cx);
                                                    })),
                                            )
                                    },
                                ))
                        },
                    )
                    .child(
                        div()
                            .w(px(200.0))
                            .child(Input::new(&self.file_filter_input).small().cleanable(true)),
                    )
                    .when(self.opened_repo.is_some() && self.selected_snapshot_id.is_some(), |el| {
                        el.child(
                            Button::new("download-dir-btn")
                                .small()
                                .ghost()
                                .icon(IconName::ArrowDown)
                                .label("Download Folder")
                                .disabled(self.loading_message.is_some())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.download_current_directory(cx);
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .px_4()
                    .py_1()
                    .bg(theme.list_head)
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .font_semibold()
                    .text_color(theme.muted_foreground)
                    .child(div().flex_1().child("Name"))
                    .child(div().w(px(95.0)).text_right().child("Size"))
                    .child(div().w(px(140.0)).pl_4().child("Modified"))
                    .child(div().w(px(95.0)).child("Mode")),
            )
            // Virtualized file/folder list (renders only visible rows in viewport!)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(if self.selected_snapshot_id.is_none() {
                        div()
                            .p_6()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Select a snapshot to browse its files and folders.")
                            .into_any_element()
                    } else if self.opened_repo.is_none() {
                        div()
                            .p_6()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Indexing repository trees... folders will appear automatically.")
                            .into_any_element()
                    } else if visible_count == 0 {
                        div()
                            .p_6()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(if self.loading_message.is_some() {
                                "Loading folder..."
                            } else {
                                "Empty folder (or no items match your filter)."
                            })
                            .into_any_element()
                    } else {
                        let scroll_handle = self.entries_scroll_handle.clone();
                        div()
                            .relative()
                            .size_full()
                            .child(
                                uniform_list(
                                    "entries-virtual-list",
                                    visible_count,
                                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                                        let theme = cx.theme().colors;
                                        let mut rows = Vec::with_capacity(range.len());
                                        for row_idx in range {
                                            let Some(&entry_idx) =
                                                this.filtered_entry_indices.get(row_idx)
                                            else {
                                                continue;
                                            };
                                            let Some(entry) = this.entries.get(entry_idx) else {
                                                continue;
                                            };

                                            let is_selected = this.selected_entry_path.as_deref()
                                                == Some(entry.full_path.as_str());
                                            let is_dir = entry.kind == EntryKind::Directory;
                                            let entry_click = entry.clone();
                                            let icon_name = entry_icon(entry);
                                            let size_text = if is_dir {
                                                "—".to_string()
                                            } else {
                                                format_bytes(entry.size)
                                            };

                                            rows.push(
                                                h_flex()
                                                    .id(SharedString::from(format!(
                                                        "vrow-{row_idx}"
                                                    )))
                                                    .h(px(32.0))
                                                    .w_full()
                                                    .px_4()
                                                    .items_center()
                                                    .cursor_pointer()
                                                    .border_b_1()
                                                    .border_color(theme.border)
                                                    .bg(if is_selected {
                                                        theme.list_active
                                                    } else if row_idx % 2 == 1 {
                                                        theme.list_even
                                                    } else {
                                                        theme.list
                                                    })
                                                    .hover(|s| s.bg(theme.list_hover))
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.navigate_into_entry(
                                                                &entry_click,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .child(
                                                        h_flex()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .gap_2()
                                                            .items_center()
                                                            .child(
                                                                Icon::new(icon_name)
                                                                    .small()
                                                                    .text_color(if is_dir {
                                                                        theme.primary
                                                                    } else {
                                                                        theme.muted_foreground
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_sm()
                                                                    .text_color(theme.foreground)
                                                                    .font_medium()
                                                                    .truncate()
                                                                    .child(entry.name.clone()),
                                                            )
                                                            .when_some(
                                                                entry.symlink_target.clone(),
                                                                |el, tgt| {
                                                                    el.child(
                                                                        div()
                                                                            .text_xs()
                                                                            .text_color(
                                                                                theme
                                                                                    .muted_foreground,
                                                                            )
                                                                            .truncate()
                                                                            .child(format!(
                                                                                "→ {tgt}"
                                                                            )),
                                                                    )
                                                                },
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .w(px(95.0))
                                                            .font_family(MONO_FONT)
                                                            .text_xs()
                                                            .text_right()
                                                            .text_color(theme.muted_foreground)
                                                            .child(size_text),
                                                    )
                                                    .child(
                                                        div()
                                                            .w(px(140.0))
                                                            .pl_4()
                                                            .font_family(MONO_FONT)
                                                            .text_xs()
                                                            .text_color(theme.muted_foreground)
                                                            .child(entry.mtime_display.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .w(px(95.0))
                                                            .font_family(MONO_FONT)
                                                            .text_xs()
                                                            .text_color(theme.muted_foreground)
                                                            .child(entry.mode_display.clone()),
                                                    ),
                                            );
                                        }
                                        rows
                                    }),
                                )
                                .size_full()
                                .track_scroll(scroll_handle.clone()),
                            )
                            .vertical_scrollbar(&scroll_handle)
                            .into_any_element()
                    }),
            )
            .child(
                div()
                    .px_4()
                    .py_2()
                    .bg(theme.sidebar)
                    .border_t_1()
                    .border_color(theme.border)
                    .child(if let Some(entry) = selected_entry {
                        let is_regular_file = entry.kind == EntryKind::File;
                        let entry_open = entry.clone();
                        let entry_restore = entry.clone();
                        let path_to_copy = entry.full_path.clone();
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_3()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(
                                        div()
                                            .font_family(MONO_FONT)
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(entry.full_path.clone()),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_4()
                                            .font_family(MONO_FONT)
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format!(
                                                "Size: {} ({} B)",
                                                format_bytes(entry.size),
                                                entry.size
                                            ))
                                            .child(format!("Modified: {}", entry.mtime_display))
                                            .child(format!("Mode: {}", entry.mode_display))
                                            .child(format!("Owner: {}:{}", entry.user, entry.group)),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .flex_shrink_0()
                                    .child(
                                        Button::new("copy-selected-path")
                                            .small()
                                            .ghost()
                                            .icon(IconName::Copy)
                                            .label("Copy Path")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    path_to_copy.clone(),
                                                ));
                                                this.status_message =
                                                    format!("Copied path: {path_to_copy}");
                                                cx.notify();
                                            })),
                                    )
                                    .when(is_regular_file, |el| {
                                        el.child(
                                            Button::new("open-selected-file")
                                                .small()
                                                .ghost()
                                                .icon(IconName::ExternalLink)
                                                .label("Open File")
                                                .disabled(self.loading_message.is_some())
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.open_selected_file(entry_open.clone(), cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("restore-selected-file")
                                                .small()
                                                .primary()
                                                .icon(IconName::ArrowDown)
                                                .label("Restore File")
                                                .disabled(self.loading_message.is_some())
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.restore_selected_file(
                                                        entry_restore.clone(),
                                                        cx,
                                                    );
                                                })),
                                        )
                                    }),
                            )
                            .into_any_element()
                    } else {
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_4()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(MONO_FONT)
                                    .truncate()
                                    .child(self.status_message.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(MONO_FONT)
                                    .child(format!(
                                        "{folder_count} folder(s), {file_count} file(s) • {}",
                                        format_bytes(total_size)
                                    )),
                            )
                            .into_any_element()
                    }),
            )
    }

    fn render_dashboard(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().colors;
        let repos = self.config.repositories.clone();

        let mut healthy_count = 0usize;
        let mut attention_count = 0usize;
        let mut total_snapshots = 0usize;
        for repo in &repos {
            if let Some(h) = self.repo_health.get(&repo.id) {
                total_snapshots += h.snapshot_count;
                match h.status {
                    HealthStatus::Healthy => healthy_count += 1,
                    HealthStatus::Warning | HealthStatus::Stale | HealthStatus::Error => {
                        attention_count += 1
                    }
                    _ => {}
                }
            }
        }

        let green = hsla(0.39, 0.72, 0.42, 1.0);
        let amber = hsla(0.10, 0.85, 0.48, 1.0);
        let red = hsla(0.0, 0.75, 0.52, 1.0);

        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(theme.background)
            .overflow_y_scrollbar()
            .p_6()
            .gap_5()
            // Dashboard Header + Refresh All
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_lg()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child("Backup Health Overview"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child("Index-free quick monitoring across all configured backup locations"),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                Switch::new("dash-auto-check")
                                    .small()
                                    .checked(self.config.auto_check_enabled())
                                    .label("Auto-check on startup")
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.config.auto_check_on_startup = Some(*checked);
                                        if let Err(err) = this.config.save() {
                                            this.error_message =
                                                Some(format!("Failed to save setting: {err:#}"));
                                        }
                                        this.status_message = if *checked {
                                            "Dashboard will auto-check all locations on startup".into()
                                        } else {
                                            "Auto-check disabled • use Refresh All when needed".into()
                                        };
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("dash-refresh-all")
                                    .small()
                                    .ghost()
                                    .icon(IconName::Redo)
                                    .label("Refresh All")
                                    .disabled(repos.is_empty())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.refresh_all_health(cx);
                                    })),
                            ),
                    ),
            )
            // KPI Summary Strip
            .child(
                h_flex()
                    .mt_2()
                    .gap_4()
                    .flex_wrap()
                    .child(render_kpi_card(
                        "Backup Locations",
                        format!("{}", repos.len()),
                        theme.foreground,
                        theme.sidebar,
                        theme.border,
                        theme.muted_foreground,
                    ))
                    .child(render_kpi_card(
                        "Healthy (< 24h)",
                        format!("{healthy_count}"),
                        green,
                        theme.sidebar,
                        theme.border,
                        theme.muted_foreground,
                    ))
                    .child(render_kpi_card(
                        "Needs Attention",
                        format!("{attention_count}"),
                        if attention_count > 0 { amber } else { theme.muted_foreground },
                        theme.sidebar,
                        theme.border,
                        theme.muted_foreground,
                    ))
                    .child(render_kpi_card(
                        "Total Snapshots",
                        format!("{total_snapshots}"),
                        theme.primary,
                        theme.sidebar,
                        theme.border,
                        theme.muted_foreground,
                    )),
            )
            // Location Health Cards Grid
            .child(if repos.is_empty() {
                v_flex()
                    .p_8()
                    .gap_3()
                    .items_center()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.sidebar)
                    .child(
                        div()
                            .text_base()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child("No backup locations configured yet"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Add a Local, Backblaze B2, S3, REST, or Rclone repository to monitor its backup health."),
                    )
                    .child(
                        Button::new("dash-empty-add")
                            .primary()
                            .label("+ Add First Backup Location")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_repo_modal(None, window, cx);
                            })),
                    )
                    .into_any_element()
            } else {
                h_flex()
                    .mt_5()
                    .gap_4()
                    .flex_wrap()
                    .items_start()
                    .children(repos.into_iter().map(|repo| {
                        let health = self
                            .repo_health
                            .get(&repo.id)
                            .cloned()
                            .unwrap_or_default();

                        let checking_blue = hsla(0.58, 0.72, 0.48, 1.0);
                        let (dot_color, status_label) = match health.status {
                            HealthStatus::Healthy => (green, format!("Healthy • {}", health.last_backup_age)),
                            HealthStatus::Warning => (amber, format!("Aging • {}", health.last_backup_age)),
                            HealthStatus::Stale => (red, format!("Stale • {}", health.last_backup_age)),
                            HealthStatus::Error => (red, "Connection Error".to_string()),
                            HealthStatus::Checking => (checking_blue, "Checking...".to_string()),
                            HealthStatus::Unchecked => (theme.muted_foreground, "Not checked".to_string()),
                        };

                        let subtitle = repo
                            .options
                            .get("bucket")
                            .map(|b| format!("{}/{}", repo.repository, b))
                            .unwrap_or_else(|| repo.repository.clone());

                        let max_day = health
                            .daily_activity_14d
                            .iter()
                            .copied()
                            .max()
                            .unwrap_or(1)
                            .max(1);

                        let repo_id_browse = repo.id.clone();
                        let repo_id_refresh = repo.id.clone();
                        let repo_id_delete = repo.id.clone();
                        let repo_for_edit = repo.clone();
                        let subtitle_for_copy = subtitle.clone();
                        let host_pills: Vec<String> = health.hosts.iter().take(4).cloned().collect();
                        let extra_hosts = health.hosts.len().saturating_sub(host_pills.len());

                        div()
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_w(px(340.0))
                            .max_w(px(540.0))
                            .h(px(360.0))
                            .rounded_lg()
                            .bg(theme.sidebar)
                            .border_1()
                            .border_color(theme.border)
                            .shadow_xs()
                            // Clean inset left health accent pill (stretches cleanly with card height)
                            .child(
                                div()
                                    .w(px(4.0))
                                    .my(px(12.0))
                                    .ml(px(6.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(dot_color),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .h_full()
                                    .min_w_0()
                                    .pl_3()
                                    .pr_4()
                                    .py_4()
                                    .gap_3()
                            // Card Title + Status Pill
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_base()
                                                    .font_semibold()
                                                    .text_color(theme.foreground)
                                                    .truncate()
                                                    .child(repo.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(6.0))
                                                    .py(px(1.0))
                                                    .rounded_sm()
                                                    .bg(theme.secondary)
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(repo.backend_badge()),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_shrink_0()
                                            .gap_1()
                                            .items_center()
                                            .px_2()
                                            .py(px(2.0))
                                            .rounded_full()
                                            .bg(theme.background)
                                            .border_1()
                                            .border_color(theme.border)
                                            .child(
                                                div()
                                                    .w(px(8.0))
                                                    .h(px(8.0))
                                                    .rounded_full()
                                                    .bg(dot_color),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_medium()
                                                    .text_color(theme.foreground)
                                                    .child(status_label),
                                            ),
                                    ),
                            )
                            // Subtitle + Copy Path button
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family(MONO_FONT)
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(subtitle),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "dash-copy-{}",
                                            repo.id
                                        )))
                                        .xsmall()
                                        .ghost()
                                        .icon(IconName::Copy)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                subtitle_for_copy.clone(),
                                            ));
                                            this.status_message =
                                                format!("Copied repository path: {subtitle_for_copy}");
                                            cx.notify();
                                        })),
                                    ),
                            )
                            // Host Pills
                            .when(!host_pills.is_empty(), |el| {
                                el.child(
                                    h_flex()
                                        .gap_1()
                                        .flex_wrap()
                                        .children(host_pills.into_iter().map(|h| {
                                            div()
                                                .px(px(6.0))
                                                .py(px(1.0))
                                                .rounded_sm()
                                                .bg(theme.background)
                                                .border_1()
                                                .border_color(theme.border)
                                                .font_family(MONO_FONT)
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(h)
                                        }))
                                        .when(extra_hosts > 0, |el| {
                                            el.child(
                                                div()
                                                    .px(px(6.0))
                                                    .py(px(1.0))
                                                    .rounded_sm()
                                                    .bg(theme.secondary)
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(format!("+{extra_hosts}")),
                                            )
                                        }),
                                )
                            })
                            // Error detail if any
                            .when_some(health.error_detail.clone(), |el, err| {
                                el.child(
                                    div()
                                        .p_2()
                                        .rounded_md()
                                        .bg(theme.danger)
                                        .text_xs()
                                        .text_color(theme.danger_foreground)
                                        .max_h(px(56.0))
                                        .overflow_hidden()
                                        .child(err),
                                )
                            })
                            // 3 Metric Boxes
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(render_mini_metric(
                                        "Snapshots",
                                        format!("{}", health.snapshot_count),
                                        theme.background,
                                        theme.border,
                                        theme.foreground,
                                        theme.muted_foreground,
                                    ))
                                    .child(render_mini_metric(
                                        "Latest Size",
                                        health.latest_size_display.clone(),
                                        theme.background,
                                        theme.border,
                                        theme.foreground,
                                        theme.muted_foreground,
                                    ))
                                    .child(render_mini_metric(
                                        "Hosts",
                                        format!("{}", health.host_count),
                                        theme.background,
                                        theme.border,
                                        theme.foreground,
                                        theme.muted_foreground,
                                    )),
                            )
                            // Latest Delta & Timestamp
                            .child(
                                v_flex()
                                    .gap(px(2.0))
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("Last snapshot")
                                            .child(
                                                div()
                                                    .font_family(MONO_FONT)
                                                    .child(health.last_backup_time.clone()),
                                            ),
                                    )
                                    .when_some(health.latest_delta_display.clone(), |el, delta| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .truncate()
                                                .child(delta),
                                        )
                                    })
                                    .when(health.latest_error_count > 0, |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(red)
                                                .child(format!(
                                                    "Warning: {} file read error(s) in latest backup",
                                                    health.latest_error_count
                                                )),
                                        )
                                    }),
                            )
                            // 14-Day Activity Sparkline (pinned near bottom so all cards align evenly)
                            .child(
                                v_flex()
                                    .mt_auto()
                                    .gap_1()
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child("14-day activity")
                                            .child("Today"),
                                    )
                                    .child(
                                        h_flex()
                                            .h(px(28.0))
                                            .gap(px(3.0))
                                            .items_end()
                                            .children(health.daily_activity_14d.iter().map(|&cnt| {
                                                let frac = if cnt == 0 {
                                                    0.15
                                                } else {
                                                    (0.3 + 0.7 * (cnt as f32 / max_day as f32))
                                                        .clamp(0.3, 1.0)
                                                };
                                                div()
                                                    .flex_1()
                                                    .h(relative(frac))
                                                    .rounded_sm()
                                                    .bg(if cnt > 0 { green } else { theme.secondary })
                                            })),
                                    ),
                            )
                            // Card Footer Actions
                            .child(
                                h_flex()
                                    .pt_1()
                                    .justify_between()
                                    .items_center()
                                    .border_t_1()
                                    .border_color(theme.border)
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "dash-ref-{}",
                                                    repo.id
                                                )))
                                                .xsmall()
                                                .ghost()
                                                .icon(IconName::Redo)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.refresh_repo_health(
                                                        repo_id_refresh.clone(),
                                                        cx,
                                                    );
                                                })),
                                            )
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "dash-edit-{}",
                                                    repo.id
                                                )))
                                                .xsmall()
                                                .ghost()
                                                .icon(IconName::Settings2)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.open_repo_modal(
                                                            Some(&repo_for_edit),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                            )
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "dash-del-{}",
                                                    repo.id
                                                )))
                                                .xsmall()
                                                .ghost()
                                                .icon(IconName::Delete)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.delete_repository(
                                                        repo_id_delete.clone(),
                                                        cx,
                                                    );
                                                })),
                                            ),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "dash-browse-{}",
                                            repo.id
                                        )))
                                        .small()
                                        .primary()
                                        .icon(IconName::FolderOpen)
                                        .label("Browse")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.active_tab = AppTab::Browser;
                                            this.connect_repository(
                                                repo_id_browse.clone(),
                                                false,
                                                cx,
                                            );
                                        })),
                                    ),
                            ),
                            )
                    }))
                    .into_any_element()
            })
    }

    fn render_compare_modal(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().colors;
        let Some(modal) = self.compare_modal.as_ref() else {
            return div().into_any_element();
        };

        let amber = hsla(0.10, 0.85, 0.48, 1.0);
        let red = hsla(0.0, 0.75, 0.52, 1.0);

        let base_id = modal.base_snap.short_id.clone();
        let base_time = modal.base_snap.time_display.clone();
        let target_id = modal.target_snap.short_id.clone();
        let target_time = modal.target_snap.time_display.clone();
        let loading = modal.loading;
        let error = modal.error.clone();
        let filter_kind = modal.filter_kind;
        let filter_input = modal.filter_input.clone();
        let scroll_handle = modal.scroll_handle.clone();
        let shown_count = modal.filtered_indices.len();

        let (added, removed, modified, size_delta_str, truncated) = match modal.diff.as_ref() {
            Some(d) => {
                let sign = if d.size_delta >= 0 { "+" } else { "-" };
                let abs_bytes = d.size_delta.unsigned_abs();
                (
                    d.added_count,
                    d.removed_count,
                    d.modified_count,
                    format!("{sign}{}", format_bytes(abs_bytes)),
                    d.truncated,
                )
            }
            None => (0, 0, 0, "—".to_string(), false),
        };

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(0.0, 0.0, 0.0, 0.55))
            .child(
                v_flex()
                    .w(px(860.0))
                    .h(px(620.0))
                    .p_5()
                    .gap_3()
                    .rounded_lg()
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    // Header
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_semibold()
                                            .text_color(theme.foreground)
                                            .child("Compare Snapshots"),
                                    )
                                    .child(
                                        div()
                                            .px_2()
                                            .py(px(1.0))
                                            .rounded_sm()
                                            .bg(theme.secondary)
                                            .font_family(MONO_FONT)
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child(format!("{base_id} ({base_time})")),
                                    )
                                    .child(div().text_xs().text_color(theme.muted_foreground).child("→"))
                                    .child(
                                        div()
                                            .px_2()
                                            .py(px(1.0))
                                            .rounded_sm()
                                            .bg(theme.secondary)
                                            .font_family(MONO_FONT)
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child(format!("{target_id} ({target_time})")),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .flex_shrink_0()
                                    .child(
                                        Button::new("cmp-swap")
                                            .xsmall()
                                            .ghost()
                                            .label("Swap A ↔ B")
                                            .disabled(loading)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.swap_compare_snapshots(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("cmp-close")
                                            .xsmall()
                                            .ghost()
                                            .icon(IconName::Close)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.compare_modal = None;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    // Summary + Filters
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        Button::new("cmp-f-all")
                                            .xsmall()
                                            .when(filter_kind.is_none(), |b| b.primary())
                                            .when(filter_kind.is_some(), |b| b.ghost())
                                            .label(format!("All ({})", added + removed + modified))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(m) = this.compare_modal.as_mut() {
                                                    m.filter_kind = None;
                                                }
                                                this.recompute_compare_filter(cx);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("cmp-f-add")
                                            .xsmall()
                                            .when(filter_kind == Some(DiffKind::Added), |b| b.primary())
                                            .when(filter_kind != Some(DiffKind::Added), |b| b.ghost())
                                            .label(format!("+{added} Added"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(m) = this.compare_modal.as_mut() {
                                                    m.filter_kind = Some(DiffKind::Added);
                                                }
                                                this.recompute_compare_filter(cx);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("cmp-f-mod")
                                            .xsmall()
                                            .when(filter_kind == Some(DiffKind::Modified), |b| b.primary())
                                            .when(filter_kind != Some(DiffKind::Modified), |b| b.ghost())
                                            .label(format!("~{modified} Modified"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(m) = this.compare_modal.as_mut() {
                                                    m.filter_kind = Some(DiffKind::Modified);
                                                }
                                                this.recompute_compare_filter(cx);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("cmp-f-rem")
                                            .xsmall()
                                            .when(filter_kind == Some(DiffKind::Removed), |b| b.primary())
                                            .when(filter_kind != Some(DiffKind::Removed), |b| b.ghost())
                                            .label(format!("-{removed} Removed"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(m) = this.compare_modal.as_mut() {
                                                    m.filter_kind = Some(DiffKind::Removed);
                                                }
                                                this.recompute_compare_filter(cx);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .ml_2()
                                            .font_family(MONO_FONT)
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format!("Net: {size_delta_str}")),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(230.0))
                                    .child(Input::new(&filter_input).small().cleanable(true)),
                            ),
                    )
                    // Results list
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .rounded_md()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .overflow_hidden()
                            .child(if loading {
                                div()
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("Comparing snapshot trees (skipping unchanged subtrees)...")
                                    .into_any_element()
                            } else if let Some(err) = error {
                                div()
                                    .p_4()
                                    .text_xs()
                                    .text_color(red)
                                    .child(err)
                                    .into_any_element()
                            } else if shown_count == 0 {
                                div()
                                    .size_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(if added + removed + modified == 0 {
                                        "No differences — both snapshots have identical trees."
                                    } else {
                                        "No changed paths match your current filter."
                                    })
                                    .into_any_element()
                            } else {
                                div()
                                    .relative()
                                    .size_full()
                                    .child(
                                        uniform_list(
                                            "compare-diff-list",
                                            shown_count,
                                            cx.processor(
                                                |this, range: std::ops::Range<usize>, _window, cx| {
                                                    let theme = cx.theme().colors;
                                                    let green = hsla(0.39, 0.72, 0.42, 1.0);
                                                    let amber = hsla(0.10, 0.85, 0.48, 1.0);
                                                    let red = hsla(0.0, 0.75, 0.52, 1.0);
                                                    let mut rows = Vec::with_capacity(range.len());
                                                    let Some(modal) = this.compare_modal.as_ref() else {
                                                        return rows;
                                                    };
                                                    let Some(diff) = modal.diff.as_ref() else {
                                                        return rows;
                                                    };
                                                    for row_idx in range {
                                                        let Some(&entry_idx) =
                                                            modal.filtered_indices.get(row_idx)
                                                        else {
                                                            continue;
                                                        };
                                                        let Some(entry) = diff.entries.get(entry_idx)
                                                        else {
                                                            continue;
                                                        };
                                                        let (badge, color) = match entry.kind {
                                                            DiffKind::Added => ("+", green),
                                                            DiffKind::Removed => ("-", red),
                                                            DiffKind::Modified => ("~", amber),
                                                        };
                                                        let size_info = match (entry.old_size, entry.new_size) {
                                                            (None, Some(n)) => format_bytes(n),
                                                            (Some(o), None) => format_bytes(o),
                                                            (Some(o), Some(n)) => {
                                                                format!(
                                                                    "{} → {}",
                                                                    format_bytes(o),
                                                                    format_bytes(n)
                                                                )
                                                            }
                                                            (None, None) => {
                                                                if entry.is_dir {
                                                                    "folder".to_string()
                                                                } else {
                                                                    "—".to_string()
                                                                }
                                                            }
                                                        };
                                                        let display_path = if entry.is_dir {
                                                            format!("{}/", entry.path)
                                                        } else {
                                                            entry.path.clone()
                                                        };

                                                        rows.push(
                                                            h_flex()
                                                                .h(px(28.0))
                                                                .w_full()
                                                                .px_3()
                                                                .gap_2()
                                                                .items_center()
                                                                .border_b_1()
                                                                .border_color(theme.border)
                                                                .bg(if row_idx % 2 == 1 {
                                                                    theme.list_even
                                                                } else {
                                                                    theme.list
                                                                })
                                                                .child(
                                                                    div()
                                                                        .w(px(18.0))
                                                                        .flex_shrink_0()
                                                                        .font_family(MONO_FONT)
                                                                        .text_xs()
                                                                        .font_semibold()
                                                                        .text_color(color)
                                                                        .child(badge),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .flex_1()
                                                                        .min_w_0()
                                                                        .font_family(MONO_FONT)
                                                                        .text_xs()
                                                                        .text_color(theme.foreground)
                                                                        .truncate()
                                                                        .child(display_path),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .flex_shrink_0()
                                                                        .font_family(MONO_FONT)
                                                                        .text_xs()
                                                                        .text_color(theme.muted_foreground)
                                                                        .child(size_info),
                                                                ),
                                                        );
                                                    }
                                                    rows
                                                },
                                            ),
                                        )
                                        .size_full()
                                        .track_scroll(scroll_handle.clone()),
                                    )
                                    .vertical_scrollbar(&scroll_handle)
                                    .into_any_element()
                            }),
                    )
                    // Footer note
                    .when(truncated, |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(amber)
                                .child("Diff truncated at 50,000 changed entries for performance."),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_repo_modal(&self, modal: &RepoFormModal, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().colors;
        let title = if modal.editing_id.is_some() {
            "Edit Backup Location"
        } else {
            "Add Backup Location"
        };
        let kind = modal
            .backend_select
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or(BackendKind::Local);

        let backend_fields = match kind {
            BackendKind::Local => v_flex()
                .gap_3()
                .child(render_field(
                    "Local Repository Path *",
                    Input::new(&modal.repo_input),
                    theme.muted_foreground,
                ))
                .into_any_element(),

            BackendKind::BackblazeB2 => v_flex()
                .gap_3()
                .child(render_field(
                    "Bucket Name *",
                    Input::new(&modal.bucket_input),
                    theme.muted_foreground,
                ))
                .child(render_field(
                    "Bucket ID *",
                    Input::new(&modal.b2_bucket_id_input),
                    theme.muted_foreground,
                ))
                .child(render_field(
                    "Application Key ID (keyID) *",
                    Input::new(&modal.b2_key_id_input),
                    theme.muted_foreground,
                ))
                .child(render_field(
                    "Application Key (applicationKey) *",
                    Input::new(&modal.b2_app_key_input).mask_toggle(),
                    theme.muted_foreground,
                ))
                .child(render_field(
                    "Subfolder / Root (optional)",
                    Input::new(&modal.root_input),
                    theme.muted_foreground,
                ))
                .into_any_element(),

            BackendKind::S3 => v_flex()
                .gap_3()
                .child(render_field(
                    "Endpoint URL *",
                    Input::new(&modal.s3_endpoint_input),
                    theme.muted_foreground,
                ))
                .child(render_field(
                    "Region *",
                    Input::new(&modal.s3_region_input),
                    theme.muted_foreground,
                ))
                .child(render_field(
                    "Bucket Name *",
                    Input::new(&modal.bucket_input),
                    theme.muted_foreground,
                ))
                .child(render_field(
                    "Access Key ID *",
                    Input::new(&modal.s3_access_key_input),
                    theme.muted_foreground,
                ))
                .child(render_field(
                    "Secret Access Key *",
                    Input::new(&modal.s3_secret_key_input).mask_toggle(),
                    theme.muted_foreground,
                ))
                .child(render_field(
                    "Subfolder / Root (optional)",
                    Input::new(&modal.root_input),
                    theme.muted_foreground,
                ))
                .into_any_element(),

            BackendKind::Rest => v_flex()
                .gap_3()
                .child(render_field(
                    "REST Server URL * (e.g. https://user:pass@host:8000/repo)",
                    Input::new(&modal.repo_input),
                    theme.muted_foreground,
                ))
                .into_any_element(),

            BackendKind::Rclone => v_flex()
                .gap_3()
                .child(render_field(
                    "Rclone Remote & Path * (e.g. b2remote:my-bucket/path)",
                    Input::new(&modal.repo_input),
                    theme.muted_foreground,
                ))
                .into_any_element(),

            BackendKind::Custom => v_flex()
                .gap_3()
                .child(render_field(
                    "Repository Path or Backend URI *",
                    Input::new(&modal.repo_input),
                    theme.muted_foreground,
                ))
                .child(render_field(
                    "Backend Options (optional key=value per line)",
                    Input::new(&modal.options_input).h(px(88.0)),
                    theme.muted_foreground,
                ))
                .into_any_element(),
        };

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0.0, 0.0, 0.0, 0.55))
            .child(
                v_flex()
                    .w(px(540.0))
                    .max_h(px(680.0))
                    .p_5()
                    .gap_3()
                    .rounded_lg()
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .text_base()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                            .child(
                                Button::new("close-modal")
                                    .xsmall()
                                    .ghost()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_repo_modal(cx);
                                    })),
                            ),
                    )
                    .when_some(modal.validation_error.clone(), |el, err| {
                        el.child(
                            div()
                                .p_2()
                                .rounded_md()
                                .bg(theme.danger)
                                .text_xs()
                                .text_color(theme.danger_foreground)
                                .child(err),
                        )
                    })
                    .child(
                        v_flex()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .gap_3()
                            .pr_1()
                            .child(render_field(
                                "Display Name *",
                                Input::new(&modal.name_input),
                                theme.muted_foreground,
                            ))
                            .child(render_field(
                                "Backend Type *",
                                Select::new(&modal.backend_select),
                                theme.muted_foreground,
                            ))
                            .child(backend_fields)
                            .child(
                                div()
                                    .h(px(1.0))
                                    .w_full()
                                    .bg(theme.border)
                                    .my_1(),
                            )
                            .child(render_field(
                                "Repository Password *",
                                Input::new(&modal.password_input).mask_toggle(),
                                theme.muted_foreground,
                            ))
                            .child(render_field(
                                "Password File (optional alternative to password)",
                                Input::new(&modal.password_file_input),
                                theme.muted_foreground,
                            )),
                    )
                    .child(
                        h_flex()
                            .mt_2()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("cancel-modal")
                                    .ghost()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_repo_modal(cx);
                                    })),
                            )
                            .child(
                                Button::new("save-modal")
                                    .primary()
                                    .label("Save & Connect")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_repo_modal(cx);
                                    })),
                            ),
                    ),
            )
    }
}

impl Render for RusticGuiApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().colors;

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_key_down(cx.listener(|this, event, window, cx| {
                this.handle_key_down(event, window, cx);
            }))
            .child(self.render_header(cx))
            .when_some(self.error_message.clone(), |el, err| {
                el.child(
                    h_flex()
                        .px_4()
                        .py_2()
                        .gap_3()
                        .justify_between()
                        .items_start()
                        .bg(theme.danger)
                        .text_color(theme.danger_foreground)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .max_h(px(120.0))
                                .overflow_y_scrollbar()
                                .text_xs()
                                .child(err),
                        )
                        .child(
                            Button::new("dismiss-err")
                                .xsmall()
                                .ghost()
                                .icon(IconName::Close)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.error_message = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(match self.active_tab {
                AppTab::Dashboard => self.render_dashboard(cx).into_any_element(),
                AppTab::Browser => div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        h_resizable("browser-split-panes")
                            .child(
                                resizable_panel()
                                    .size(px(250.0))
                                    .size_range(px(180.0)..px(420.0))
                                    .child(self.render_locations_sidebar(cx)),
                            )
                            .child(
                                resizable_panel()
                                    .size(px(340.0))
                                    .size_range(px(240.0)..px(560.0))
                                    .child(self.render_snapshots_pane(cx)),
                            )
                            .child(
                                resizable_panel()
                                    .size_range(px(360.0)..px(4000.0))
                                    .child(self.render_browser_pane(cx)),
                            ),
                    )
                    .into_any_element(),
            })
            .when_some(self.repo_modal.clone(), |el, modal| {
                el.child(self.render_repo_modal(&modal, cx))
            })
            .when(self.compare_modal.is_some(), |el| {
                el.child(self.render_compare_modal(cx))
            })
    }
}

fn render_kpi_card(
    label: &str,
    value: String,
    value_color: gpui::Hsla,
    bg: gpui::Hsla,
    border: gpui::Hsla,
    muted: gpui::Hsla,
) -> impl IntoElement {
    v_flex()
        .min_w(px(170.0))
        .flex_1()
        .p_4()
        .gap_1()
        .rounded_lg()
        .bg(bg)
        .border_1()
        .border_color(border)
        .shadow_xs()
        .child(div().text_xs().text_color(muted).child(label.to_string()))
        .child(
            div()
                .font_family(MONO_FONT)
                .text_xl()
                .font_semibold()
                .text_color(value_color)
                .child(value),
        )
}

fn render_mini_metric(
    label: &str,
    value: String,
    bg: gpui::Hsla,
    border: gpui::Hsla,
    fg: gpui::Hsla,
    muted: gpui::Hsla,
) -> impl IntoElement {
    v_flex()
        .flex_1()
        .min_w_0()
        .px_2()
        .py(px(6.0))
        .rounded_md()
        .bg(bg)
        .border_1()
        .border_color(border)
        .child(div().text_xs().text_color(muted).child(label.to_string()))
        .child(
            div()
                .font_family(MONO_FONT)
                .text_sm()
                .font_semibold()
                .text_color(fg)
                .truncate()
                .child(value),
        )
}
