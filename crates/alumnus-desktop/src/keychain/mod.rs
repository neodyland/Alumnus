mod actions;
mod identities;
mod identity_links;
mod key_import;
pub(crate) use identities::{
    ConnectionIdentity, InheritedIdentityLink, MovingIdentityLink, RelinkedIdentity,
};
mod private;
mod private_unlock;
mod view;
#[cfg(all(windows, any(feature = "windows-hello", feature = "fido2")))]
pub(crate) mod webauthn;
use crate::{
    tr,
    ui::{
        PanelMotion, confirmation_dialog::confirm_discard, debounce_save_in,
        storage_select::StorageSelect,
    },
};
use alumnus_client_core::keychain as storage;
use alumnus_client_core::keys::{self, EcdsaCurve, KeyGeneration, MlDsaParameterSet};
use alumnus_client_core::store::Store;
use gpui::{App, Entity, EntityId, PathPromptOptions, Subscription, Task, Window, prelude::*};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use mf2::{Message, native::NativeI18n};
pub(crate) use private::{KeySources, PersonalCredentials, PersonalVaultUnlocked, PrivateLocation};
use std::{path::PathBuf, rc::Rc};
use storage::{Error, KeyUpdate};
pub use storage::{KeyEntry, Vault};
use tokio::runtime::Handle;
use uuid::Uuid;
use zeroize::Zeroizing;

mod editor;
mod key_save;

pub use editor::*;

mod identity_view;

mod private_sync;
