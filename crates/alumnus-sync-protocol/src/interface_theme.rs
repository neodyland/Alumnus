use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceTheme {
    #[default]
    Auto,
    Light,
    Dark,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfacePaletteBase {
    #[default]
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceColor {
    Chrome,
    Canvas,
    Surface,
    Control,
    Selected,
    Border,
    Text,
    Muted,
    Accent,
    Primary,
    PrimaryText,
    Error,
    Success,
    Warning,
    Info,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct InterfacePalette {
    pub base: InterfacePaletteBase,
    pub colors: BTreeMap<InterfaceColor, u32>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct InterfaceThemeSettings {
    pub theme: InterfaceTheme,
    pub palette: Option<InterfacePalette>,
}

impl InterfaceThemeSettings {
    pub fn is_valid(&self) -> bool {
        self.palette
            .as_ref()
            .is_none_or(|palette| palette.colors.values().all(|color| *color <= 0xff_ffff))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct InterfaceThemeExchange {
    pub settings: InterfaceThemeSettings,
    pub publish: bool,
}
