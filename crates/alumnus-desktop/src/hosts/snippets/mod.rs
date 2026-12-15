use super::{Document, Hosts, Library, Uuid, storage::StoragePicker, tabs::RecentHost};
use crate::{
    terminal::{
        Terminal,
        history::{HistoryAccess, ShellHistory},
    },
    tr,
    ui::PanelMotion,
};
use alumnus_sync_protocol::{EntityKind, MAX_SNIPPET_TARGETS, SnippetInput};
use gpui::{App, Entity, FocusHandle, ScrollHandle, Subscription, Task, Window, prelude::*};
use gpui_component::{
    input::{InputEvent, InputState, TextareaState},
    menu::PopupMenu,
};
use std::collections::HashMap;
mod context_menu;
mod editor;
mod execution;
mod inputs;
mod run_inputs;
mod storage;
mod tools;
mod view;
use inputs::InputEditor;
use tools::SnippetRail;
pub(super) use tools::TerminalPanel;

mod library;

use execution::SnippetAction;
use library::SnippetEditor;
pub(in crate::hosts) use library::{Snippets, TerminalTools, snippet_matches, snippet_name};
