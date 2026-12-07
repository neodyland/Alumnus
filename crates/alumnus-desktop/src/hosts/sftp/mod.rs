use super::{
    Document, EntityKey, Hosts, Library, Uuid, Workspace,
    connection_picker::{Picker, PickerTarget},
    group_settings,
    platform::PlatformBadge,
};
use crate::{
    sessions::{Session, SessionEvent},
    sftp::{FilePane, PaneEvent, TransferBar},
    tr,
    ui::{
        self,
        confirmation_dialog::{Confirmation, confirm_action},
    },
};
use alumnus_client_core::ssh::sftp::{Location, Remote};
use gpui::{AnyElement, App, Div, Entity, Subscription, Window, div, prelude::*};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit_assets::IconName;
use std::{
    ops::{Index, IndexMut},
    sync::Arc,
};

mod workspace;

pub(in crate::hosts) use workspace::{Destination, SftpWorkspace, Side};
