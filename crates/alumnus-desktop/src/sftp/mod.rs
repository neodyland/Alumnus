mod editor;
mod file_edit;
mod file_rows;
pub(crate) use file_edit::CopyCheck;
mod operations;
mod transfer;
mod view;
mod working_file;
use alumnus_client_core::ssh::sftp::{Entry, Location};
use gpui::{
    Entity, EventEmitter, FocusHandle, Focusable as _, Subscription, UniformListScrollHandle,
    WeakEntity, Window, prelude::*,
};
use gpui_component::input::{InputEvent, InputState};
use mf2::{Message, native::NativeI18n};
use std::{collections::HashSet, ffi::OsString, path::PathBuf, rc::Rc};
use tokio::runtime::Handle;
pub(crate) use transfer::TransferBar;
use uuid::Uuid;

mod pane;

pub(crate) use pane::{FilePane, FilePaneOptions, PaneEvent};

mod working_copies;
