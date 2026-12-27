use gpui::{App, Window, hsla};
use gpui_component::{Theme, ThemeMode};

/// Applies Backtrail's cohesive sage-green & warm-amber brand palette on top of
/// `gpui-component`'s base Light or Dark theme.
pub fn apply_backtrail_theme(is_dark: bool, window: Option<&mut Window>, cx: &mut App) {
    let mode = if is_dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, window, cx);

    let theme = Theme::global_mut(cx);
    let c = &mut theme.colors;

    if is_dark {
        // Dark mode: deep slate-forest canvas with crisp sage-green primary
        c.background = hsla(0.42, 0.10, 0.09, 1.0);
        c.sidebar = hsla(0.42, 0.11, 0.12, 1.0);
        c.popover = hsla(0.42, 0.11, 0.14, 1.0);
        c.border = hsla(0.42, 0.08, 0.22, 1.0);
        c.input = hsla(0.42, 0.08, 0.26, 1.0);

        c.foreground = hsla(0.38, 0.12, 0.93, 1.0);
        c.muted_foreground = hsla(0.38, 0.08, 0.65, 1.0);

        c.primary = hsla(0.42, 0.36, 0.48, 1.0);
        c.primary_hover = hsla(0.42, 0.38, 0.54, 1.0);
        c.primary_active = hsla(0.42, 0.40, 0.42, 1.0);
        c.primary_foreground = hsla(0.0, 0.0, 1.0, 1.0);

        c.secondary = hsla(0.42, 0.10, 0.18, 1.0);
        c.secondary_hover = hsla(0.42, 0.10, 0.23, 1.0);
        c.secondary_active = hsla(0.42, 0.10, 0.26, 1.0);
        c.secondary_foreground = hsla(0.38, 0.12, 0.90, 1.0);

        c.accent = hsla(0.09, 0.45, 0.22, 1.0);
        c.accent_foreground = hsla(0.09, 0.72, 0.78, 1.0);

        c.list = hsla(0.42, 0.10, 0.10, 1.0);
        c.list_even = hsla(0.42, 0.10, 0.115, 1.0);
        c.list_head = hsla(0.42, 0.11, 0.13, 1.0);
        c.list_hover = hsla(0.42, 0.14, 0.16, 1.0);
        c.list_active = hsla(0.42, 0.22, 0.18, 1.0);
        c.list_active_border = hsla(0.42, 0.36, 0.48, 1.0);

        c.ring = hsla(0.42, 0.36, 0.48, 1.0);
    } else {
        // Light mode: soft warm-sage canvas, crisp white cards, forest-green primary
        c.background = hsla(0.39, 0.10, 0.97, 1.0);
        c.sidebar = hsla(0.0, 0.0, 1.0, 1.0);
        c.popover = hsla(0.0, 0.0, 1.0, 1.0);
        c.border = hsla(0.40, 0.08, 0.89, 1.0);
        c.input = hsla(0.40, 0.09, 0.85, 1.0);

        c.foreground = hsla(0.44, 0.18, 0.14, 1.0);
        c.muted_foreground = hsla(0.42, 0.08, 0.44, 1.0);

        // Forest/sage green matching the Backtrail mountain icon (#2F6F56)
        c.primary = hsla(0.43, 0.40, 0.31, 1.0);
        c.primary_hover = hsla(0.43, 0.42, 0.26, 1.0);
        c.primary_active = hsla(0.43, 0.44, 0.22, 1.0);
        c.primary_foreground = hsla(0.0, 0.0, 1.0, 1.0);

        c.secondary = hsla(0.40, 0.14, 0.93, 1.0);
        c.secondary_hover = hsla(0.40, 0.14, 0.89, 1.0);
        c.secondary_active = hsla(0.40, 0.14, 0.85, 1.0);
        c.secondary_foreground = hsla(0.44, 0.18, 0.20, 1.0);

        // Warm amber tint matching the Backtrail box icon
        c.accent = hsla(0.09, 0.58, 0.92, 1.0);
        c.accent_foreground = hsla(0.08, 0.55, 0.28, 1.0);

        c.list = hsla(0.0, 0.0, 1.0, 1.0);
        c.list_even = hsla(0.39, 0.12, 0.985, 1.0);
        c.list_head = hsla(0.39, 0.12, 0.955, 1.0);
        c.list_hover = hsla(0.41, 0.22, 0.95, 1.0);
        c.list_active = hsla(0.42, 0.30, 0.92, 1.0);
        c.list_active_border = hsla(0.43, 0.40, 0.31, 1.0);

        c.ring = hsla(0.43, 0.40, 0.31, 1.0);
    }
}
