use super::{
    AuthChoice, Credential, KeyChoice, Phase, SHELL_FADE_DURATION, SHELL_PROGRESS_DURATION,
    Session, SessionEvent, progress::ProgressState,
};
use crate::{
    tr,
    ui::{self, CHROME, CONTROL, ERROR, MUTED},
};
use alumnus_client_core::ssh::MethodKind;
use gpui::{
    Animation, AnimationExt as _, AnyElement, Div, Entity, FontWeight, SharedString, Stateful,
    Window, div, prelude::*, px, rgb,
};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Selectable as _,
    animation::ease_out_cubic,
    button::{Button, ButtonVariants as _},
    input::Input,
    switch::Switch,
};
use gpui_kit_assets::IconName;
use std::time::{Duration, Instant};
mod appearance;
mod failure;
mod identities;

mod screen;
