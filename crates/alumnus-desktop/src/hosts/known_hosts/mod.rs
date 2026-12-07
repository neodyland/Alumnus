use super::Hosts;
use crate::{
    tr,
    ui::{self, ERROR, MUTED, SELECTED},
};
use alumnus_client_core::known_hosts::{ImportPreview, KnownHost};
use gpui::{Div, FontWeight, SharedString, div, prelude::*, px, uniform_list};
use gpui_component::{
    Disableable as _, Selectable as _,
    button::{Button, ButtonVariants as _},
    menu::ContextMenuExt as _,
    scroll::ScrollableElement as _,
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;
use std::{rc::Rc, sync::Arc};
mod actions;

mod browser;

pub(in crate::hosts) use actions::WriteFinished;
pub(in crate::hosts) use browser::KnownHosts;
use browser::Notice;
