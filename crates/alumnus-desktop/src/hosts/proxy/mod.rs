use super::{Hosts, Library, Workspace};
use crate::{keychain::PrivateLocation, sessions::ProxyProfile, tr};
use alumnus_client_core::ssh::proxy::{ProxyCredentials, ProxyLogin};
use alumnus_sync_protocol::{ProxyKind, ProxySettings};
use gpui::{App, Context, Entity, ScrollHandle, Subscription, Task, Window, prelude::*};
use gpui_component::input::InputState;
use mf2::native::NativeI18n;
use uuid::Uuid;
use zeroize::Zeroizing;
mod view;

mod settings;

pub(in crate::hosts) use settings::ProxyField;
use settings::ProxyForm;
