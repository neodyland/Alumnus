use super::*;
pub use alumnus_sync_protocol::InterfaceTheme;
use alumnus_sync_protocol::{InterfacePalette, InterfaceThemeSettings};

#[derive(Clone, Default, serde::Deserialize, serde::Serialize)]
pub struct AppearancePreferences {
    #[serde(default)]
    pub library_sort: BTreeMap<library_usage::Page, library_usage::Order>,
    pub interface_font: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interface_font_fallbacks: Vec<String>,
    pub terminal_font: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal_font_fallbacks: Vec<String>,
    pub reduce_motion: bool,
    #[serde(default)]
    pub theme: InterfaceTheme,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface_palette: Option<InterfacePalette>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_sync: Option<ThemeSyncPreference>,
    #[serde(default)]
    pub terminal: TerminalPreferences,
    #[serde(default)]
    pub local_terminal_path: Option<std::path::PathBuf>,
    #[serde(default)]
    pub shortcuts: ShortcutPreferences,
}

impl AppearancePreferences {
    pub fn interface_theme(&self) -> InterfaceThemeSettings {
        InterfaceThemeSettings {
            theme: self.theme,
            palette: self.interface_palette.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct ThemeSyncPreference {
    pub connection: Uuid,
    pub change: Uuid,
    pub dirty: bool,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct ShortcutPreferences {
    pub enabled: bool,
    pub bindings: BTreeMap<String, Option<String>>,
}

impl Default for ShortcutPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            bindings: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
pub struct TerminalPreferences {
    pub autoreconnect: bool,
    pub copy_on_selection: bool,
    pub allow_osc52_copy: bool,
    pub record_session_output: bool,
    pub session_log_days: u32,
    pub bell_sound: bool,
    pub bright_bold: bool,
    pub clear_snippet_inputs_on_success: bool,
    pub emulation: crate::ssh::TerminalType,
    pub colorterm: crate::ssh::ColorTerm,
    pub font_size: u8,
    pub theme: TerminalTheme,
    pub keyword_highlighting: KeywordHighlighting,
    pub detect_os: bool,
    pub keepalive_interval_secs: u32,
    pub scrollback_rows: u32,
    pub post_quantum_key_exchange: bool,
    pub save_connected_hosts: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct KeywordHighlighting {
    pub enabled: bool,
    pub error: u32,
    pub warning: u32,
    pub ok: u32,
    pub info: u32,
    pub debug: u32,
    pub address: u32,
}

impl Default for KeywordHighlighting {
    fn default() -> Self {
        Self {
            enabled: true,
            error: 0xf65e63,
            warning: 0xffc700,
            ok: 0x82d14d,
            info: 0x1b90ed,
            debug: 0x8d84f5,
            address: 0xd2529b,
        }
    }
}

impl TerminalPreferences {
    pub const FONT_RANGE: std::ops::RangeInclusive<u8> = 10..=24;
    pub const MAX_SCROLLBACK_ROWS: u32 = 100_000;

    pub fn adjusted_font_size(size: u8, step: i8) -> u8 {
        size.saturating_add_signed(step)
            .clamp(*Self::FONT_RANGE.start(), *Self::FONT_RANGE.end())
    }

    pub fn scrollback_limit(self) -> usize {
        (match self.scrollback_rows {
            0 => Self::MAX_SCROLLBACK_ROWS,
            rows => rows.min(Self::MAX_SCROLLBACK_ROWS),
        }) as usize
    }
}

impl Default for TerminalPreferences {
    fn default() -> Self {
        Self {
            autoreconnect: true,
            copy_on_selection: false,
            allow_osc52_copy: false,
            record_session_output: false,
            session_log_days: 30,
            bell_sound: false,
            bright_bold: true,
            clear_snippet_inputs_on_success: true,
            emulation: crate::ssh::TerminalType::default(),
            colorterm: crate::ssh::ColorTerm::default(),
            font_size: 13,
            theme: TerminalTheme::default(),
            keyword_highlighting: KeywordHighlighting::default(),
            detect_os: true,
            keepalive_interval_secs: 0,
            scrollback_rows: 40_000,
            post_quantum_key_exchange: true,
            save_connected_hosts: false,
        }
    }
}
