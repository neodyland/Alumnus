use std::cell::Cell;

use alumnus_client_core::store::InterfaceTheme;
use gpui::{App, Global, Rgba, Window, WindowAppearance, px, rgb, rgba};
use gpui_component::{Theme, ThemeMode};

use super::CONTROL_RADIUS;

thread_local! {
    // GPUI builds and paints the app's elements on its UI thread, including helpers without an App.
    static ACTIVE_MODE: Cell<Option<ThemeMode>> = const { Cell::new(None) };
}

#[derive(Clone, Copy)]
pub struct Color {
    dark: u32,
    light: u32,
}

impl Color {
    pub const fn new(dark: u32, light: u32) -> Self {
        Self { dark, light }
    }

    pub fn rgb(self) -> Rgba {
        self.rgb_for(ACTIVE_MODE.get().unwrap_or(ThemeMode::Dark))
    }

    pub fn rgb_for(self, mode: ThemeMode) -> Rgba {
        rgb(if mode.is_dark() {
            self.dark
        } else {
            self.light
        })
    }
}

pub const CHROME: Color = Color::new(0x1b1e23, 0xe9edf5);
pub const CANVAS: Color = Color::new(0x21252b, 0xf8faff);
pub const SURFACE: Color = Color::new(0x282c34, 0xf0f3f9);
pub const CONTROL: Color = Color::new(0x303540, 0xe7edf6);
pub const SELECTED: Color = Color::new(0x3b414f, 0xdce7f7);
pub const BORDER: Color = Color::new(0x3d4352, 0xc2ccdc);
pub const DIVIDER: Color = Color::new(0x323743, 0xd9e0ec);
pub const TEXT: Color = Color::new(0xd8dde6, 0x18243b);
pub const MUTED: Color = Color::new(0xa8afbd, 0x4e5d77);
pub const ACCENT: Color = Color::new(0x7db1c4, 0x0868c7);
pub const ACCENT_TEXT: Color = Color::new(0xf0f4f7, 0xf8faff);
pub const ICON_ACCENT_BG: Color = Color::new(0x2a3c45, 0xd9ebff);
pub const ERROR: Color = Color::new(0xe89ca2, 0xa12639);
pub const FAILURE_COLOR: Color = Color::new(0xe06c75, 0xbc2b43);
pub const SUCCESS: Color = Color::new(0x7ec29e, 0x146947);
pub const WARNING: Color = Color::new(0xdeb978, 0x805300);
pub const INFO: Color = Color::new(0x8ec0d1, 0x185d9c);
pub const SUCCESS_SURFACE: Color = Color::new(0x22332d, 0xe2f3ed);
pub const STRONG_BORDER: Color = Color::new(0x565e70, 0x7c8da7);
pub const DROP_TARGET: Color = Color::new(0x26353d, 0xe3efff);
pub const CLOSE_HOVER: Color = Color::new(0xa62632, 0xb1243a);
pub const QUICK_CONNECT_DISABLED_BG: Color = Color::new(0x2d3a42, 0xc4d7ef);
pub const QUICK_CONNECT_DISABLED_TEXT: Color = Color::new(0x93a8b3, 0x344b6b);

const DANGER: Color = Color::new(0xa83b46, 0xb1243a);
const DANGER_HOVER: Color = Color::new(0x96323c, 0x9d1f34);
const DANGER_ACTIVE: Color = Color::new(0x822932, 0x89192b);
const SECONDARY_HOVER: Color = Color::new(0x454c5c, 0xcfdef3);
pub const PRIMARY: Color = Color::new(0x3c6d80, 0x0865bf);
pub const PRIMARY_HOVER: Color = Color::new(0x346173, 0x0758a7);
const PRIMARY_ACTIVE: Color = Color::new(0x2c5464, 0x06498c);
pub const PRIMARY_TEXT: Color = Color::new(0xf0f4f7, 0xfafcff);

struct ThemePreference(InterfaceTheme);
impl Global for ThemePreference {}

pub fn init(cx: &mut App) {
    ACTIVE_MODE.set(None);
    cx.set_global(ThemePreference(InterfaceTheme::Auto));
    apply_mode(cx.window_appearance().into(), cx);
}

pub fn observe_system_theme(window: &Window, cx: &mut App) {
    sync_system(window, cx);
    window
        .observe_window_appearance(|window, cx| sync_system(window, cx))
        .detach();
}

fn sync_system(window: &Window, cx: &mut App) {
    if cx.global::<ThemePreference>().0 == InterfaceTheme::Auto {
        apply_mode(window.appearance().into(), cx);
    }
}

pub fn set_theme_preference(preference: InterfaceTheme, window: &Window, cx: &mut App) {
    cx.set_global(ThemePreference(preference));
    let forced = match preference {
        InterfaceTheme::Light => Some(WindowAppearance::Light),
        InterfaceTheme::Dark => Some(WindowAppearance::Dark),
        InterfaceTheme::Auto => None,
    };
    cx.set_window_appearance(forced);
    let appearance = forced.unwrap_or_else(|| {
        if cfg!(target_os = "macos") {
            cx.window_appearance()
        } else {
            window.appearance()
        }
    });
    apply_mode(appearance.into(), cx);
}

fn apply_mode(mode: ThemeMode, cx: &mut App) {
    if ACTIVE_MODE.replace(Some(mode)) == Some(mode) {
        return;
    }

    let interface_font = Theme::global(cx).font_family.clone();
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = interface_font;
        let colors = &mut theme.colors;
        colors.background = CANVAS.rgb().into();
        colors.foreground = TEXT.rgb().into();
        colors.muted = CONTROL.rgb().into();
        colors.muted_foreground = MUTED.rgb().into();
        colors.border = BORDER.rgb().into();
        colors.input = BORDER.rgb().into();
        colors.caret = TEXT.rgb().into();
        colors.ring = ACCENT.rgb().into();
        colors.accent = SELECTED.rgb().into();
        colors.accent_foreground = TEXT.rgb().into();
        colors.popover = SURFACE.rgb().into();
        colors.popover_foreground = TEXT.rgb().into();
        colors.overlay = if mode.is_dark() {
            rgba(0x0c0e1299)
        } else {
            rgba(0x18243b55)
        }
        .into();
        colors.title_bar = CHROME.rgb().into();
        colors.title_bar_border = DIVIDER.rgb().into();
        colors.button = CONTROL.rgb().into();
        colors.button_hover = SELECTED.rgb().into();
        colors.button_active = BORDER.rgb().into();
        colors.button_foreground = TEXT.rgb().into();
        colors.button_secondary = SELECTED.rgb().into();
        colors.button_secondary_hover = SECONDARY_HOVER.rgb().into();
        colors.button_secondary_active = CONTROL.rgb().into();
        colors.button_secondary_foreground = TEXT.rgb().into();
        colors.primary = ACCENT.rgb().into();
        colors.button_primary = PRIMARY.rgb().into();
        colors.button_primary_hover = PRIMARY_HOVER.rgb().into();
        colors.button_primary_active = PRIMARY_ACTIVE.rgb().into();
        colors.button_primary_foreground = PRIMARY_TEXT.rgb().into();
        colors.danger = DANGER.rgb().into();
        colors.danger_hover = DANGER_HOVER.rgb().into();
        colors.danger_active = DANGER_ACTIVE.rgb().into();
        colors.danger_foreground = ACCENT_TEXT.rgb().into();
        colors.button_danger = colors.danger;
        colors.button_danger_hover = colors.danger_hover;
        colors.button_danger_active = colors.danger_active;
        colors.button_danger_foreground = colors.danger_foreground;
        theme.radius = px(CONTROL_RADIUS);
    });
}
