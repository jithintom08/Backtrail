use std::sync::Arc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::scroll::ScrollableElement;
use gpui_component::{
    ActiveTheme, Disableable, Icon, IconName, Sizable, Theme, ThemeMode, h_flex, v_flex,
};
use rustic_core::TreeId;

use crate::config::{AppConfig, RepoConfig, format_options_text, parse_options_text};
use crate::rustic_service::{
    BrowserEntry, EntryKind, OpenedRepo, SnapshotInfo, format_bytes, open_repository,
};

#[derive(Clone, Debug)]
struct BreadcrumbItem {
    label: String,
    full_path: String,
    tree_id: TreeId,
}

#[derive(Clone, Debug)]
struct RepoFormModal {
    editing_id: Option<String>,
    name_input: Entity<InputState>,
    repo_input: Entity<InputState>,
    password_input: Entity<InputState>,
    password_file_input: Entity<InputState>,
    options_input: Entity<InputState>,
    validation_error: Option<String>,
}

pub struct RusticGuiApp {
    config: AppConfig,
    selected_repo_id: Option<String>,
    opened_repo: Option<Arc<OpenedRepo>>,

    snapshots: Vec<SnapshotInfo>,
    selected_snapshot_id: Option<String>,

    breadcrumbs: Vec<BreadcrumbItem>,
    entries: Vec<BrowserEntry>,
    selected_entry_path: Option<String>,

    snapshot_filter_input: Entity<InputState>,
    file_filter_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,

    loading_message: Option<String>,
    error_message: Option<String>,
    status_message: String,
    is_dark: bool,

    repo_modal: Option<RepoFormModal>,
}

impl RusticGuiApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (config, load_err) = match AppConfig::load() {
            Ok(cfg) => (cfg, None),
            Err(err) => (AppConfig::default(), Some(format!("Config load error: {err:#}"))),
        };

        let snapshot_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter snapshots (ID, host, tag, path)...")
        });
        let file_filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Filter files in current folder...")
        });

        let sub1 = cx.subscribe(&snapshot_filter_input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let sub2 = cx.subscribe(&file_filter_input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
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

        Self {
            config,
            selected_repo_id: None,
            opened_repo: None,
            snapshots: Vec::new(),
            selected_snapshot_id: None,
            breadcrumbs: Vec::new(),
            entries: Vec::new(),
            selected_entry_path: None,
            snapshot_filter_input,
            file_filter_input,
            _subscriptions: vec![sub1, sub2],
            loading_message: None,
            error_message: load_err,
            status_message,
            is_dark: true,
            repo_modal: None,
        }
    }

    fn open_add_repo_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("e.g. Home NAS, Local Documents, Backblaze B2")
        });
        let repo_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("e.g. D:\\Backups\\repo, rest:https://..., rclone:remote:path")
        });
        let password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Repository password (optional if using password file)")
                .masked(true)
        });
        let password_file_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Optional path to password file")
        });
        let options_input = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .placeholder("Optional backend options (one key=value per line)\nExample:\nbucket=my-bucket\nregion=us-east-1")
        });

        self.repo_modal = Some(RepoFormModal {
            editing_id: None,
            name_input,
            repo_input,
            password_input,
            password_file_input,
            options_input,
            validation_error: None,
        });
        cx.notify();
    }

    fn open_edit_repo_modal(
        &mut self,
        repo: &RepoConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_val = repo.name.clone();
        let repo_val = repo.repository.clone();
        let pass_val = repo.password.clone().unwrap_or_default();
        let pass_file_val = repo.password_file.clone().unwrap_or_default();
        let opts_val = format_options_text(&repo.options);

        let name_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Backup location name");
            s.set_value(name_val, window, cx);
            s
        });
        let repo_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Repository path or URI");
            s.set_value(repo_val, window, cx);
            s
        });
        let password_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder("Repository password")
                .masked(true);
            s.set_value(pass_val, window, cx);
            s
        });
        let password_file_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Optional path to password file");
            s.set_value(pass_file_val, window, cx);
            s
        });
        let options_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .multi_line(true)
                .placeholder("Optional key=value backend options");
            s.set_value(opts_val, window, cx);
            s
        });

        self.repo_modal = Some(RepoFormModal {
            editing_id: Some(repo.id.clone()),
            name_input,
            repo_input,
            password_input,
            password_file_input,
            options_input,
            validation_error: None,
        });
        cx.notify();
    }

    fn save_repo_modal(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.repo_modal.as_mut() else {
            return;
        };

        let name = modal.name_input.read(cx).value().trim().to_string();
        let repository = modal.repo_input.read(cx).value().trim().to_string();
        let password = modal.password_input.read(cx).value().to_string();
        let password_file = modal.password_file_input.read(cx).value().trim().to_string();
        let options_text = modal.options_input.read(cx).value().to_string();

        if name.is_empty() {
            modal.validation_error = Some("Please enter a friendly name for this backup location.".into());
            cx.notify();
            return;
        }
        if repository.is_empty() {
            modal.validation_error = Some("Please enter a repository path or backend URL.".into());
            cx.notify();
            return;
        }
        if password.is_empty() && password_file.is_empty() {
            modal.validation_error =
                Some("Please provide either a password or a password file path.".into());
            cx.notify();
            return;
        }

        let options = parse_options_text(&options_text);
        let mut cfg = RepoConfig::new(
            name,
            repository,
            if password.is_empty() { None } else { Some(password) },
            if password_file.is_empty() {
                None
            } else {
                Some(password_file)
            },
            options,
        );
        if let Some(editing_id) = modal.editing_id.clone() {
            cfg.id = editing_id;
        }

        let repo_id = cfg.id.clone();
        self.config.upsert_repository(cfg.clone());
        if let Err(err) = self.config.save() {
            self.error_message = Some(format!("Failed to save configuration: {err:#}"));
        } else {
            self.error_message = None;
        }

        self.repo_modal = None;
        self.connect_repository(repo_id, cx);
    }

    fn delete_repository(&mut self, repo_id: String, cx: &mut Context<Self>) {
        self.config.remove_repository(&repo_id);
        if let Err(err) = self.config.save() {
            self.error_message = Some(format!("Failed to save configuration: {err:#}"));
        }

        if self.selected_repo_id.as_deref() == Some(repo_id.as_str()) {
            self.selected_repo_id = None;
            self.opened_repo = None;
            self.snapshots.clear();
            self.selected_snapshot_id = None;
            self.breadcrumbs.clear();
            self.entries.clear();
            self.selected_entry_path = None;
            self.status_message = "Backup location removed.".to_string();
        }
        cx.notify();
    }

    fn connect_repository(&mut self, repo_id: String, cx: &mut Context<Self>) {
        let Some(cfg) = self
            .config
            .repositories
            .iter()
            .find(|r| r.id == repo_id)
            .cloned()
        else {
            return;
        };

        self.selected_repo_id = Some(repo_id.clone());
        self.opened_repo = None;
        self.snapshots.clear();
        self.selected_snapshot_id = None;
        self.breadcrumbs.clear();
        self.entries.clear();
        self.selected_entry_path = None;
        self.error_message = None;
        self.loading_message = Some(format!("Opening & indexing '{}'...", cfg.name));
        self.status_message = format!("Connecting to {}...", cfg.repository);
        cx.notify();

        let repo_name = cfg.name.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let opened = open_repository(&cfg)?;
                    let snapshots = opened.list_snapshots()?;
                    Ok::<_, anyhow::Error>((Arc::new(opened), snapshots))
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                if app.selected_repo_id.as_deref() != Some(repo_id.as_str()) {
                    return;
                }
                app.loading_message = None;
                match result {
                    Ok((opened, snapshots)) => {
                        let count = snapshots.len();
                        let first_snap = snapshots.first().cloned();
                        app.opened_repo = Some(opened);
                        app.snapshots = snapshots;
                        app.status_message =
                            format!("Connected to '{repo_name}' • {count} snapshot(s)");
                        if let Some(snap) = first_snap {
                            app.select_snapshot(snap, cx);
                        } else {
                            cx.notify();
                        }
                    }
                    Err(err) => {
                        app.error_message = Some(format!("Could not open '{repo_name}': {err:#}"));
                        app.status_message = format!("Failed to open '{repo_name}'");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn select_snapshot(&mut self, snap: SnapshotInfo, cx: &mut Context<Self>) {
        let Some(repo) = self.opened_repo.clone() else {
            return;
        };

        self.selected_snapshot_id = Some(snap.id.clone());
        self.selected_entry_path = None;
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
                        app.entries = entries;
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

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_dark = !self.is_dark;
        let mode = if self.is_dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, Some(window), cx);
        cx.notify();
    }

    fn filtered_snapshots(&self, cx: &App) -> Vec<SnapshotInfo> {
        let query = self
            .snapshot_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        if query.is_empty() {
            return self.snapshots.clone();
        }
        self.snapshots
            .iter()
            .filter(|s| {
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
            .cloned()
            .collect()
    }

    fn filtered_entries(&self, cx: &App) -> Vec<BrowserEntry> {
        let query = self
            .file_filter_input
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        if query.is_empty() {
            return self.entries.clone();
        }
        self.entries
            .iter()
            .filter(|e| e.name.to_ascii_lowercase().contains(&query))
            .cloned()
            .collect()
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let active_repo_name = self
            .opened_repo
            .as_ref()
            .map(|r| r.repo_name.clone())
            .unwrap_or_else(|| "No repository connected".to_string());

        h_flex()
            .h(px(48.0))
            .px_4()
            .justify_between()
            .items_center()
            .bg(theme.sidebar)
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(
                        div()
                            .font_semibold()
                            .text_sm()
                            .text_color(theme.foreground)
                            .child("Rustic GUI"),
                    )
                    .child(
                        div()
                            .px_2()
                            .py(px(2.0))
                            .rounded_md()
                            .bg(theme.secondary)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(active_repo_name),
                    )
                    .when_some(self.loading_message.clone(), |el, msg| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.primary)
                                .child(msg),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .when(self.selected_repo_id.is_some(), |el| {
                        let repo_id = self.selected_repo_id.clone().unwrap();
                        el.child(
                            Button::new("refresh-repo")
                                .small()
                                .ghost()
                                .label("Refresh")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.connect_repository(repo_id.clone(), cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("toggle-theme")
                            .small()
                            .ghost()
                            .icon(if self.is_dark {
                                IconName::Sun
                            } else {
                                IconName::Moon
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_theme(window, cx);
                            })),
                    )
                    .child(
                        Button::new("header-add-repo")
                            .small()
                            .primary()
                            .label("+ Add Location")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_add_repo_modal(window, cx);
                            })),
                    ),
            )
    }

    fn render_locations_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let repos = self.config.repositories.clone();

        v_flex()
            .w(px(260.0))
            .flex_shrink_0()
            .h_full()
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
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("No backup locations yet."),
                            )
                            .child(
                                Button::new("empty-add-repo")
                                    .small()
                                    .primary()
                                    .label("+ Configure Location")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_add_repo_modal(window, cx);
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
                                        this.connect_repository(repo_id_click.clone(), cx);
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
                                        div()
                                            .mt_1()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .truncate()
                                            .child(repo.repository.clone()),
                                    )
                                    .child(
                                        h_flex()
                                            .mt_1()
                                            .gap_1()
                                            .justify_end()
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "edit-{}",
                                                    repo.id
                                                )))
                                                .xsmall()
                                                .ghost()
                                                .label("Edit")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.open_edit_repo_modal(
                                                            &repo_for_edit,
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
                                                .label("Remove")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.delete_repository(
                                                        repo_id_del.clone(),
                                                        cx,
                                                    );
                                                })),
                                            ),
                                    )
                            }))
                            .into_any_element()
                    }),
            )
    }

    fn render_snapshots_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let filtered = self.filtered_snapshots(cx);
        let total = self.snapshots.len();

        v_flex()
            .w(px(330.0))
            .flex_shrink_0()
            .h_full()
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
                            .child(format!("{}/{total}", filtered.len())),
                    ),
            )
            .child(
                div()
                    .p_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(Input::new(&self.snapshot_filter_input).small().cleanable(true)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .p_2()
                    .child(if self.opened_repo.is_none() {
                        div()
                            .p_4()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Select a backup location on the left to list its snapshots.")
                            .into_any_element()
                    } else if filtered.is_empty() {
                        div()
                            .p_4()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(if total == 0 {
                                "This repository has no snapshots yet."
                            } else {
                                "No snapshots match your filter."
                            })
                            .into_any_element()
                    } else {
                        v_flex()
                            .gap_1()
                            .children(filtered.into_iter().map(|snap| {
                                let is_selected = self.selected_snapshot_id.as_deref()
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
                                let stats_line = match (snap.total_files, snap.total_bytes) {
                                    (Some(files), Some(bytes)) => {
                                        Some(format!("{files} files • {}", format_bytes(bytes)))
                                    }
                                    _ => None,
                                };

                                div()
                                    .id(SharedString::from(format!("snap-{}", snap.id)))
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
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.select_snapshot(snap_click.clone(), cx);
                                    }))
                                    .child(
                                        h_flex()
                                            .justify_between()
                                            .items_center()
                                            .child(
                                                div()
                                                    .px(px(6.0))
                                                    .py(px(1.0))
                                                    .rounded_sm()
                                                    .bg(theme.secondary)
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(theme.foreground)
                                                    .child(snap.short_id.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(snap.time_display.clone()),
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
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .truncate()
                                                    .child(host_user),
                                            )
                                            .when_some(stats_line, |el, s| {
                                                el.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .child(s),
                                                )
                                            }),
                                    )
                                    .when(!snap.tags.is_empty(), |el| {
                                        el.child(
                                            h_flex().mt_1().gap_1().flex_wrap().children(
                                                snap.tags.iter().map(|tag| {
                                                    div()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded_sm()
                                                        .bg(theme.accent)
                                                        .text_xs()
                                                        .text_color(theme.accent_foreground)
                                                        .child(tag.clone())
                                                }),
                                            ),
                                        )
                                    })
                            }))
                            .into_any_element()
                    }),
            )
    }

    fn render_browser_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let entries = self.filtered_entries(cx);
        let can_go_up = self.breadcrumbs.len() > 1;
        let breadcrumbs = self.breadcrumbs.clone();

        let selected_entry = self
            .selected_entry_path
            .as_ref()
            .and_then(|p| self.entries.iter().find(|e| &e.full_path == p))
            .cloned();

        let folder_count = entries
            .iter()
            .filter(|e| e.kind == EntryKind::Directory)
            .count();
        let file_count = entries.len().saturating_sub(folder_count);
        let total_size: u64 = entries
            .iter()
            .filter(|e| e.kind != EntryKind::Directory)
            .map(|e| e.size)
            .sum();

        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.background)
            // Navigation & Breadcrumb toolbar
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
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .items_center()
                            .overflow_hidden()
                            .children(breadcrumbs.into_iter().enumerate().map(|(idx, bc)| {
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .when(idx > 0, |el| {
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
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.navigate_to_breadcrumb(idx, cx);
                                            })),
                                    )
                            })),
                    )
                    .child(
                        div()
                            .w(px(220.0))
                            .child(Input::new(&self.file_filter_input).small().cleanable(true)),
                    ),
            )
            // Column headers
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
            // File & folder list
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(if self.selected_snapshot_id.is_none() {
                        div()
                            .p_6()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Select a snapshot to browse its files and folders.")
                            .into_any_element()
                    } else if entries.is_empty() {
                        div()
                            .p_6()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("Empty folder (or no items match your filter).")
                            .into_any_element()
                    } else {
                        v_flex()
                            .children(entries.into_iter().enumerate().map(|(idx, entry)| {
                                let is_selected = self.selected_entry_path.as_deref()
                                    == Some(entry.full_path.as_str());
                                let is_dir = entry.kind == EntryKind::Directory;
                                let entry_click = entry.clone();
                                let icon_name = match entry.kind {
                                    EntryKind::Directory => IconName::Folder,
                                    EntryKind::Symlink => IconName::ExternalLink,
                                    _ => IconName::File,
                                };
                                let size_text = if is_dir {
                                    "—".to_string()
                                } else {
                                    format_bytes(entry.size)
                                };

                                h_flex()
                                    .id(SharedString::from(format!("entry-{idx}")))
                                    .px_4()
                                    .py(px(6.0))
                                    .items_center()
                                    .cursor_pointer()
                                    .border_b_1()
                                    .border_color(theme.border)
                                    .bg(if is_selected {
                                        theme.list_active
                                    } else if idx % 2 == 1 {
                                        theme.list_even
                                    } else {
                                        theme.list
                                    })
                                    .hover(|s| s.bg(theme.list_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.navigate_into_entry(&entry_click, cx);
                                    }))
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap_2()
                                            .items_center()
                                            .child(Icon::new(icon_name).small().text_color(
                                                if is_dir {
                                                    theme.primary
                                                } else {
                                                    theme.muted_foreground
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(theme.foreground)
                                                    .font_medium()
                                                    .truncate()
                                                    .child(entry.name.clone()),
                                            )
                                            .when_some(entry.symlink_target.clone(), |el, tgt| {
                                                el.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme.muted_foreground)
                                                        .truncate()
                                                        .child(format!("→ {tgt}")),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .w(px(95.0))
                                            .text_xs()
                                            .text_right()
                                            .text_color(theme.muted_foreground)
                                            .child(size_text),
                                    )
                                    .child(
                                        div()
                                            .w(px(140.0))
                                            .pl_4()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(entry.mtime_display.clone()),
                                    )
                                    .child(
                                        div()
                                            .w(px(95.0))
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(entry.mode_display.clone()),
                                    )
                            }))
                            .into_any_element()
                    }),
            )
            // Bottom metadata inspector strip
            .child(
                div()
                    .px_4()
                    .py_2()
                    .bg(theme.sidebar)
                    .border_t_1()
                    .border_color(theme.border)
                    .child(if let Some(entry) = selected_entry {
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(entry.full_path.clone()),
                            )
                            .child(
                                h_flex()
                                    .gap_4()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!(
                                        "Size: {} ({} bytes)",
                                        format_bytes(entry.size),
                                        entry.size
                                    ))
                                    .child(format!("Modified: {}", entry.mtime_display))
                                    .child(format!("Mode: {}", entry.mode_display))
                                    .child(format!("Owner: {}:{}", entry.user, entry.group)),
                            )
                            .into_any_element()
                    } else {
                        h_flex()
                            .justify_between()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(self.status_message.clone())
                            .child(format!(
                                "{folder_count} folder(s), {file_count} file(s) • {}",
                                format_bytes(total_size)
                            ))
                            .into_any_element()
                    }),
            )
    }

    fn render_repo_modal(&self, modal: &RepoFormModal, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let title = if modal.editing_id.is_some() {
            "Edit Backup Location"
        } else {
            "Add Backup Location"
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
                    .w(px(520.0))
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
                                        this.repo_modal = None;
                                        cx.notify();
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
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.muted_foreground)
                                    .child("Display Name"),
                            )
                            .child(Input::new(&modal.name_input)),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.muted_foreground)
                                    .child("Repository Path or URL"),
                            )
                            .child(Input::new(&modal.repo_input)),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.muted_foreground)
                                    .child("Password"),
                            )
                            .child(Input::new(&modal.password_input).mask_toggle()),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.muted_foreground)
                                    .child("Password File (optional alternative to password)"),
                            )
                            .child(Input::new(&modal.password_file_input)),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.muted_foreground)
                                    .child("Backend Options (optional key=value per line)"),
                            )
                            .child(Input::new(&modal.options_input).h(px(88.0))),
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
                                        this.repo_modal = None;
                                        cx.notify();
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
        let theme = cx.theme();

        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(self.render_header(cx))
            .when_some(self.error_message.clone(), |el, err| {
                el.child(
                    h_flex()
                        .px_4()
                        .py_2()
                        .justify_between()
                        .items_center()
                        .bg(theme.danger)
                        .text_color(theme.danger_foreground)
                        .child(div().text_xs().child(err))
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
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.render_locations_sidebar(cx))
                    .child(self.render_snapshots_pane(cx))
                    .child(self.render_browser_pane(cx)),
            )
            .when_some(self.repo_modal.clone(), |el, modal| {
                el.child(self.render_repo_modal(&modal, cx))
            })
    }
}
