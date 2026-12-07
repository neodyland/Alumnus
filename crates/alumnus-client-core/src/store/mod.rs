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
mod platforms;
#[cfg(test)]
mod tests;

mod database;

pub use database::*;
