use super::state::State;
use super::state::{Draft, group_key, group_reference};
use super::*;
use crate::{store::Store, sync_api::SyncApi};
use alumnus_sync_protocol::{Change, Changes, Document, EntityKey, EntityKind, Mutation, Snapshot};
use std::collections::HashMap;
use uuid::Uuid;

mod fixtures;
mod imports;
mod movement;
mod reconciliation;
mod snippet_movement;
mod validation;

use fixtures::*;
