use super::{
    Document, Hosts, Library, ProfileFields, Workspace,
    group_picker::{Pick, Picker},
};
use crate::{
    credentials::{self, ProfileCredentials},
    tr,
    ui::{self, ERROR, MUTED, SURFACE},
};
use alumnus_client_core::private_vault::{Identity, IdentityLink};
use alumnus_client_core::ssh::Target;
use gpui::{App, Div, Entity, Window, div, prelude::*, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputState},
};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;
use std::collections::VecDeque;
use uuid::Uuid;
use zeroize::Zeroizing;
mod fields;
mod identity_picker;
mod inheritance;
mod team;
mod team_dialog;
mod telnet;
pub(in crate::hosts) use telnet::load_login as load_telnet_login;

mod form;
mod identity_matches;

pub(in crate::hosts) use form::{CredentialForm, CredentialWrites};
