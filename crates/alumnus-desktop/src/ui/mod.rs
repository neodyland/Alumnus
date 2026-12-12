use crate::tr;
use gpui::{
    Anchor, Animation, AnimationExt as _, AnyElement, App, AvailableSpace, Bounds, DismissEvent,
    Div, Element, ElementId, Entity, FontWeight, GlobalElementId, InspectorElementId, LayoutId,
    PathBuilder, Pixels, Rgba, ScrollHandle, SpringAnimation, SpringConfig, Stateful, Subscription,
    Task, WeakEntity, Window, anchored, canvas, div, point, prelude::*, px, relative,
    transparent_black,
};
use gpui_component::{
    Disableable as _, Icon, Selectable as _, Sizable as _,
    animation::ease_out_cubic,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    input::{Input, InputState},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    scroll::Scrollbar,
    spinner::Spinner,
    tooltip::Tooltip,
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;
use std::{
    f32::consts::{FRAC_PI_2, TAU},
    time::{Duration, Instant},
};
pub mod confirmation_dialog;
mod floating_field;
pub mod remove_dialog;
pub mod search_select;
pub(crate) mod snippet_prompt;
pub(crate) mod ssh_compatibility;
pub mod storage_select;
mod theme;
pub mod value_menu;
pub use floating_field::FloatingField;
pub use theme::*;

mod components;

pub use components::*;
