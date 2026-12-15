use super::{
    Document, Hosts, Library, Uuid, Workspace, quick_connect,
    serial::{SERIAL_ICON, SerialSetup},
    snippets::TerminalPanel,
};
use crate::{
    sessions::{ConfiguredCredentials, Session, SessionEvent, SessionHop},
    shortcuts::Shortcut,
    terminal::local::{LocalTerminal, Source},
    tr,
    ui::{self, CHROME, MUTED},
};
use alumnus_client_core::ssh::Target;
use alumnus_sync_protocol::{
    BackspaceMode, Forwarding, GroupSettings, TerminalEncoding, TerminalSettings,
};
use gpui::{
    App, Entity, FontWeight, KeyDownEvent, ScrollHandle, Subscription, Window, div, point,
    prelude::*, px,
};
use gpui_component::{
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit_assets::IconName;
use std::rc::Rc;
mod actions;
mod route;
mod sessions;
mod strip;
mod switcher;
pub(super) use crate::shortcuts::{
    CloseTab, Exit, FocusLauncher, JumpToTab, NewTab, OpenCloudSync, OpenHosts, OpenKeychain,
    OpenSettings, ToggleSidebar,
};
pub(super) use strip::{TAB_GAP, TabStrip};
pub(super) use switcher::TabSwitcher;

mod launcher;
mod state;

use launcher::Launcher;
pub(in crate::hosts) use sessions::ServiceSession;
pub(in crate::hosts) use state::{RecentHost, Tab, TabPane};
