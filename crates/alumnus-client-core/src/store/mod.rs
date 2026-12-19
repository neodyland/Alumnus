use alumnus_sync_protocol::{Document, EntityKey, EntityKind, InvalidField, TerminalTheme};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
    types::Json,
};
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    path::Path,
    time::Duration,
};
use uuid::Uuid;
mod host_stars;
pub mod library_usage;
mod platforms;
pub mod session_logs;
#[cfg(test)]
mod tests;

mod database;
mod preferences;

pub use database::*;
pub use host_stars::HostStar;
pub use preferences::*;
