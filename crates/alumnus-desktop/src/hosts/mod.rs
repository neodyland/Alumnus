use crate::{
    appearance::Appearance,
    keychain::{ExportKeyRequested, Keychain, PersonalVaultUnlocked},
    logs::Logs,
    tr,
    ui::{MUTED, PanelMotion, field},
};
use alumnus_client_core::{
    replica::Replica,
    ssh::{DEFAULT_PORT, Sessions},
    store::{Store, StoreError},
};
use alumnus_sync_protocol::{Document, EntityKey, InvalidField, Mutation};
use gpui::{App, Entity, FocusHandle, Subscription, Window, div, prelude::*};
use gpui_component::{
    button::Button,
    input::{Input, InputEvent, InputState},
};
use mf2::{Message, native::NativeI18n};
use std::{collections::VecDeque, path::PathBuf, rc::Rc};
use tokio::runtime::Handle;
use uuid::Uuid;
mod agent_forwarding;
mod ai_agents;
mod autosave;
mod backspace;
mod cloud_panel;
mod connection_picker;
mod context_menu;
mod details;
mod environment;
mod forwarding;
mod group_picker;
mod group_settings;
mod host_chain;
mod host_credentials;
mod host_export;
mod host_import;
mod key_export;
mod known_hosts;
mod library;
mod membership_move;
mod mosh;
mod probe;
mod profile_search;
mod proxy;
mod remove;
mod selection;
mod serial;
mod sftp;
mod shutdown;
mod snippets;
mod startup_snippet;
mod storage;
mod storage_dependencies;
mod storage_picker;
mod tabs;
mod tag_filter;
mod tags;
mod telnet;
mod terminal_options;
mod vault_filter;
use alumnus_client_core::quick_connect;
use group_picker::{Pick, Picker};
use host_credentials::{CredentialForm, CredentialWrites};
use tabs::{RecentHost, Tab};
pub(crate) mod platform;

mod editor;
mod workspace;

use editor::{Editor, ProfileFields};
pub use workspace::*;
