use std::cell::{Cell, RefCell};

use alumnus_sync_protocol::{
    InterfaceColor as Slot, InterfacePalette, InterfacePaletteBase, InterfaceTheme,
    InterfaceThemeSettings,
};
use gpui::{App, Global, Rgba, Window, WindowAppearance, px, rgb, rgba};
use gpui_component::{Theme, ThemeMode};

use super::CONTROL_RADIUS;

thread_local! {
    // GPUI builds and paints the app's elements on its UI thread, including helpers without an App.
    static ACTIVE_MODE: Cell<Option<ThemeMode>> = const { Cell::new(None) };
    static ACTIVE_PALETTE: RefCell<Option<InterfacePalette>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy)]
pub struct Color {
    dark: u32,
    light: u32,
    tint: Option<(Slot, u8)>,
}

impl Color {
    pub const fn new(dark: u32, light: u32) -> Self {
        Self {
            dark,
            light,
            tint: None,
        }
    }

    const fn tinted(mut self, slot: Slot, weight: u8) -> Self {
        self.tint = Some((slot, weight));
        self
    }

    const fn editable(self, slot: Slot) -> Self {
        self.tinted(slot, 255)
    }

    pub fn rgb(self) -> Rgba {
        let mode = ACTIVE_MODE.get().unwrap_or(ThemeMode::Dark);
        ACTIVE_PALETTE.with_borrow(|palette| rgb(self.value(mode, palette.as_ref())))
    }

    pub fn rgb_for(self, mode: ThemeMode) -> Rgba {
        rgb(self.value(mode, None))
    }

    fn value(self, mode: ThemeMode, palette: Option<&InterfacePalette>) -> u32 {
        let base = if mode.is_dark() {
            self.dark
        } else {
            self.light
        };
        self.tint
            .and_then(|(slot, weight)| {
                let custom = *palette?.colors.get(&slot)?;
                Some(blend(base, custom, weight))
            })
            .unwrap_or(base)
    }
}

fn blend(base: u32, custom: u32, weight: u8) -> u32 {
    let weight = u32::from(weight);
    let channel = |shift: u32| -> u32 {
        let base = (base >> shift) & 0xff_u32;
        let custom = (custom >> shift) & 0xff_u32;
        ((base * (255 - weight) + custom * weight + 127) / 255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

pub const CHROME: Color = Color::new(0x1b1e23, 0xe9edf5).editable(Slot::Chrome);
pub const CANVAS: Color = Color::new(0x21252b, 0xf8faff).editable(Slot::Canvas);
pub const SURFACE: Color = Color::new(0x282c34, 0xf0f3f9).editable(Slot::Surface);
pub const CONTROL: Color = Color::new(0x303540, 0xe7edf6).editable(Slot::Control);
pub const SELECTED: Color = Color::new(0x3b414f, 0xdce7f7).editable(Slot::Selected);
pub const BORDER: Color = Color::new(0x3d4352, 0xc2ccdc).editable(Slot::Border);
pub const DIVIDER: Color = Color::new(0x323743, 0xd9e0ec).tinted(Slot::Border, 160);
pub const TEXT: Color = Color::new(0xd8dde6, 0x18243b).editable(Slot::Text);
pub const MUTED: Color = Color::new(0xa8afbd, 0x4e5d77).editable(Slot::Muted);
pub const ACCENT: Color = Color::new(0x7db1c4, 0x0868c7).editable(Slot::Accent);
pub const ACCENT_TEXT: Color = Color::new(0xf0f4f7, 0xf8faff).editable(Slot::PrimaryText);
pub const ICON_ACCENT_BG: Color = Color::new(0x2a3c45, 0xd9ebff).tinted(Slot::Accent, 55);
pub const ERROR: Color = Color::new(0xe89ca2, 0xa12639).editable(Slot::Error);
pub const FAILURE_COLOR: Color = Color::new(0xe06c75, 0xbc2b43).tinted(Slot::Error, 210);
pub const SUCCESS: Color = Color::new(0x7ec29e, 0x146947).editable(Slot::Success);
pub const WARNING: Color = Color::new(0xdeb978, 0x805300).editable(Slot::Warning);
pub const INFO: Color = Color::new(0x8ec0d1, 0x185d9c).editable(Slot::Info);
pub const SUCCESS_SURFACE: Color = Color::new(0x22332d, 0xe2f3ed).tinted(Slot::Success, 50);
pub const STRONG_BORDER: Color = Color::new(0x565e70, 0x7c8da7).tinted(Slot::Border, 180);
pub const DROP_TARGET: Color = Color::new(0x26353d, 0xe3efff).tinted(Slot::Accent, 50);
pub const CLOSE_HOVER: Color = Color::new(0xa62632, 0xb1243a).tinted(Slot::Error, 125);
pub const QUICK_CONNECT_DISABLED_BG: Color =
    Color::new(0x2d3a42, 0xc4d7ef).tinted(Slot::Control, 180);
pub const QUICK_CONNECT_DISABLED_TEXT: Color =
    Color::new(0x93a8b3, 0x344b6b).tinted(Slot::Muted, 180);

const DANGER: Color = Color::new(0xa83b46, 0xb1243a).tinted(Slot::Error, 135);
const DANGER_HOVER: Color = Color::new(0x96323c, 0x9d1f34).tinted(Slot::Error, 110);
const DANGER_ACTIVE: Color = Color::new(0x822932, 0x89192b).tinted(Slot::Error, 85);
const SECONDARY_HOVER: Color = Color::new(0x454c5c, 0xcfdef3).tinted(Slot::Selected, 180);
pub const PRIMARY: Color = Color::new(0x3c6d80, 0x0865bf).editable(Slot::Primary);
pub const PRIMARY_HOVER: Color = Color::new(0x346173, 0x0758a7).tinted(Slot::Primary, 215);
const PRIMARY_ACTIVE: Color = Color::new(0x2c5464, 0x06498c).tinted(Slot::Primary, 170);
pub const PRIMARY_TEXT: Color = Color::new(0xf0f4f7, 0xfafcff).editable(Slot::PrimaryText);

pub fn palette_color(slot: Slot, palette: &InterfacePalette) -> u32 {
    let color = match slot {
        Slot::Chrome => CHROME,
        Slot::Canvas => CANVAS,
        Slot::Surface => SURFACE,
        Slot::Control => CONTROL,
        Slot::Selected => SELECTED,
        Slot::Border => BORDER,
        Slot::Text => TEXT,
        Slot::Muted => MUTED,
        Slot::Accent => ACCENT,
        Slot::Primary => PRIMARY,
        Slot::PrimaryText => PRIMARY_TEXT,
        Slot::Error => ERROR,
        Slot::Success => SUCCESS,
        Slot::Warning => WARNING,
        Slot::Info => INFO,
    };
    color.value(mode_for(palette.base), Some(palette))
}

fn mode_for(base: InterfacePaletteBase) -> ThemeMode {
    match base {
        InterfacePaletteBase::Dark => ThemeMode::Dark,
        InterfacePaletteBase::Light => ThemeMode::Light,
    }
}

pub fn interface_palette_base() -> InterfacePaletteBase {
    if ACTIVE_MODE.get() == Some(ThemeMode::Light) {
        InterfacePaletteBase::Light
    } else {
        InterfacePaletteBase::Dark
    }
}

struct ThemePreference(InterfaceTheme);
impl Global for ThemePreference {}

pub fn init(cx: &mut App) {
    ACTIVE_MODE.set(None);
    cx.set_global(ThemePreference(InterfaceTheme::Auto));
    apply_mode(cx.window_appearance().into(), None, cx);
}

pub fn observe_system_theme(window: &Window, cx: &mut App) {
    sync_system(window, cx);
    window
        .observe_window_appearance(|window, cx| sync_system(window, cx))
        .detach();
}

fn sync_system(window: &Window, cx: &mut App) {
    if cx.global::<ThemePreference>().0 == InterfaceTheme::Auto {
        apply_mode(window.appearance().into(), None, cx);
    }
}

pub fn set_theme_preference(settings: InterfaceThemeSettings, window: &Window, cx: &mut App) {
    cx.set_global(ThemePreference(settings.theme));
    let palette =
        (settings.theme == InterfaceTheme::Custom).then(|| settings.palette.unwrap_or_default());
    let forced = match settings.theme {
        InterfaceTheme::Light => Some(WindowAppearance::Light),
        InterfaceTheme::Dark => Some(WindowAppearance::Dark),
        InterfaceTheme::Auto => None,
        InterfaceTheme::Custom => Some(match palette.as_ref().map(|palette| palette.base) {
            Some(InterfacePaletteBase::Light) => WindowAppearance::Light,
            _ => WindowAppearance::Dark,
        }),
    };
    cx.set_window_appearance(forced);
    let appearance = forced.unwrap_or_else(|| {
        if cfg!(target_os = "macos") {
            cx.window_appearance()
        } else {
            window.appearance()
        }
    });
    apply_mode(appearance.into(), palette, cx);
}

fn apply_mode(mode: ThemeMode, palette: Option<InterfacePalette>, cx: &mut App) {
    let same_mode = ACTIVE_MODE.replace(Some(mode)) == Some(mode);
    if same_mode && ACTIVE_PALETTE.with_borrow(|active| *active == palette) {
        return;
    }
    let customized = palette
        .as_ref()
        .is_some_and(|palette| !palette.colors.is_empty());
    ACTIVE_PALETTE.replace(palette);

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
        if customized {
            colors.link = colors.primary;
            colors.link_hover = colors.primary;
            colors.link_active = colors.primary;
            // Selection is painted over the input background; using `accent` made it
            // identical to the search field's background on customized themes.
            colors.selection = ACCENT.rgb().into();
            colors.selection.a = 0.35;
            colors.switch = colors.button;
            colors.switch_thumb = colors.button_primary_foreground;
            colors.list = colors.popover;
            colors.list_active = colors.accent;
            colors.list_active_border = colors.ring;
            colors.list_hover = colors.accent;
            colors.list_highlight_foreground = colors.primary;
            colors.scrollbar_thumb = STRONG_BORDER.rgb().into();
            colors.scrollbar_thumb_hover = MUTED.rgb().into();
            colors.success = SUCCESS.rgb().into();
            colors.warning = WARNING.rgb().into();
            colors.info = INFO.rgb().into();
        }
        theme.radius = px(CONTROL_RADIUS);
    });
}
