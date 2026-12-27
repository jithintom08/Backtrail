#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod config;
mod dashboard;
mod rustic_service;
mod ui;
mod webdav;

use gpui::{
    AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use gpui_component::{Root, Theme, ThemeMode};

use crate::assets::RusticAssets;
use crate::config::AppConfig;
use crate::ui::RusticGuiApp;

fn main() {
    let app = Application::new().with_assets(RusticAssets);

    app.run(move |cx| {
        gpui_component::init(cx);

        let initial_dark = AppConfig::load()
            .ok()
            .map(|c| c.is_dark_theme())
            .unwrap_or(false);
        Theme::change(
            if initial_dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            None,
            cx,
        );

        let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Backtrail".into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| RusticGuiApp::new(window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })
        .expect("Failed to open Backtrail window");

        cx.activate(true);
    });
}
