use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) const COLUMNS: std::ops::RangeInclusive<usize> = 2..=500;
pub(crate) const ROWS: std::ops::RangeInclusive<usize> = 1..=250;

pub(crate) const MAX_INPUT: usize = 64 * 1024;
pub(crate) const MAX_OUTPUT: usize = 64 * 1024;

#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "tool", deny_unknown_fields)]
pub(crate) enum Pty {
    #[serde(rename = "pty_list")]
    List {},
    #[serde(rename = "pty_open")]
    Open { host: String },
    #[serde(rename = "pty_read")]
    Read {
        session: Uuid,
        #[serde(default)]
        offset: u64,
    },
    #[serde(rename = "pty_screen")]
    Screen { session: Uuid },
    #[serde(rename = "pty_write")]
    Write {
        session: Uuid,
        text: String,
        #[serde(default)]
        enter: bool,
    },
    #[serde(rename = "pty_interrupt")]
    Interrupt { session: Uuid },
    #[serde(rename = "pty_resize")]
    Resize {
        session: Uuid,
        columns: usize,
        rows: usize,
    },
    #[serde(rename = "pty_close")]
    Close { session: Uuid },
}

impl Pty {
    pub(crate) fn tool(&self) -> &'static str {
        match self {
            Self::List {} => "pty_list",
            Self::Open { .. } => "pty_open",
            Self::Read { .. } => "pty_read",
            Self::Screen { .. } => "pty_screen",
            Self::Write { .. } => "pty_write",
            Self::Interrupt { .. } => "pty_interrupt",
            Self::Resize { .. } => "pty_resize",
            Self::Close { .. } => "pty_close",
        }
    }

    pub(crate) fn session(&self) -> Option<Uuid> {
        match self {
            Self::Open { .. } | Self::List {} => None,
            Self::Read { session, .. }
            | Self::Screen { session }
            | Self::Write { session, .. }
            | Self::Interrupt { session }
            | Self::Resize { session, .. }
            | Self::Close { session } => Some(*session),
        }
    }
}
