use crate::{
    terminal::{
        TerminalFont,
        appearance::{THEMES, font_size_stepper, theme_button},
    },
    tr,
    ui::{self, ERROR, MUTED},
};
use alumnus_client_core::{
    ssh::{ColorTerm, TerminalType},
    store::{AppearancePreferences, InterfaceTheme, Store, TerminalPreferences},
};
use gpui::{
    Anchor, AnyElement, App, Div, Entity, FontWeight, Global, SharedString, Subscription,
    TextSystem, Window, div, font, prelude::*, px,
};
use gpui_component::{
    Disableable as _, IndexPath, Theme,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
    switch::Switch,
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;
use std::rc::Rc;
use tokio::runtime::Handle;
mod about;
mod color_picker;
mod data;
mod fonts;
mod highlighting;
mod interface_theme;
mod library_sort;
mod local_terminal;
mod os_detection;
mod shortcuts;
mod terminal_limits;
use fonts::{FontKind, FontSetting, available_fonts};
use shortcuts::ShortcutEditor;
use terminal_limits::{NumberSetting, TerminalNumber};

mod settings;

pub use settings::*;
