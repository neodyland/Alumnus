use crate::{ssh::Target, store::canonical_host};
use keyring::Entry;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use uuid::Uuid;
use zeroize::Zeroizing;
mod cleanup;
mod membership;
mod movement;
pub use membership::ProfilePortMove;
mod removal;
pub use cleanup::forget_profile;
pub use movement::{
    CredentialMove, MoveFailure, MovedIdentityLogin, ProfilePreferences, profile_target,
    profile_target_in, profile_target_with_port,
};
pub use removal::{RecordRemoval, RemovalError, RemovalOutcome};

pub(crate) mod local_secrets;
mod storage;
mod windows_text;

pub use local_secrets::use_local_secrets;

pub use storage::*;
