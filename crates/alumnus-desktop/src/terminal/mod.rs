pub(crate) mod appearance;
mod emulator;
pub(crate) mod encoding;
pub(crate) mod highlighting;
pub(crate) mod history;
mod ime;
mod keyboard;
mod keys;
pub(crate) mod local;
mod local_pty;
pub(crate) mod mosh;
mod mouse;
mod render;
mod search;
pub(crate) mod serial;

pub use appearance::TerminalAppearance;
pub use emulator::{START_SIZE, Terminal, TerminalFont};
