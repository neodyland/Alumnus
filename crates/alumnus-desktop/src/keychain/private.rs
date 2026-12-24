use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use alumnus_client_core::{
    cloud::{Authorization, Status},
    keychain::{self, KeyMaterial},
    private_vault::{Credential, Identity, PrivateVault},
    replica::{Replica, SyncIssue, SyncIssueKind},
};
use alumnus_sync_protocol::{Document, EntityKey, EntityKind};
use gpui_kit_assets::IconName;
use tokio::sync::Mutex;

use super::*;
use crate::library_usage::Item;
use crate::ui::storage_select::{StorageChoice, StorageOptions};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum PrivateLocation {
    #[default]
    Local,
    Personal(Uuid),
}

impl PrivateLocation {
    fn connection(self) -> Option<Uuid> {
        match self {
            Self::Local => None,
            Self::Personal(id) => Some(id),
        }
    }
}

pub(crate) struct PersonalVaultUnlocked;

impl gpui::EventEmitter<PersonalVaultUnlocked> for Keychain {}

#[derive(Clone)]
pub(crate) struct PersonalCredentials {
    pub id: Uuid,
    pub name: String,
    pub vault: PrivateVault,
    pub replica: Arc<Replica>,
    pub authorization: Arc<Mutex<Authorization>>,
}

#[derive(Clone)]
pub(super) struct Destination {
    pub vault: PrivateVault,
    pub authorization: Option<Arc<Mutex<Authorization>>>,
}

pub(super) struct StoredIdentity {
    pub location: PrivateLocation,
    pub document: Document,
    pub identity: Identity,
}

impl StoredIdentity {
    pub(super) fn usage_item(&self) -> Item {
        Item::Identity(self.location.connection(), self.document.key().id)
    }
}

#[derive(Clone)]
pub(crate) struct KeySources {
    local: Option<Vault>,
    cloud: Vec<(Uuid, PrivateVault, Document)>,
}

impl KeySources {
    pub async fn material(&self, id: Uuid) -> Result<(KeyEntry, KeyMaterial), Error> {
        if let Some((_, vault, document)) = self.cloud.iter().find(|(key, _, _)| *key == id) {
            return cloud_key(vault, document).await;
        }
        self.local
            .as_ref()
            .ok_or(Error::InvalidKey)?
            .named_material(id)
            .await
    }
}

pub(super) struct Unlock {
    pub(super) id: Uuid,
    pub(super) input: Entity<InputState>,
    pub(super) method: UnlockMethod,
    pub(super) apply: Option<LocationApply>,
    pub(super) _submit: Subscription,
    pub(super) copied: Option<Task<()>>,
}

pub(super) enum UnlockMethod {
    Existing,
    Passphrase {
        confirmation: Entity<InputState>,
        _submit_confirmation: Subscription,
    },
    Generated(Zeroizing<String>),
}

pub(super) type LocationApply =
    fn(&mut Keychain, PrivateLocation, &mut Window, &mut Context<Keychain>);

#[derive(Default)]
pub(super) struct PrivateKeychain {
    pub local: Option<PrivateVault>,
    pub(super) personal: Vec<PersonalCredentials>,
    pub default_connection: Option<Uuid>,
    pub(super) unlocked: HashSet<Uuid>,
    pub(super) keys: Vec<(PrivateLocation, Document)>,
    pub identities: Vec<StoredIdentity>,
    pub(super) unlock: Option<Unlock>,
    pub(super) refreshing: Option<Task<()>>,
    pub(super) refresh_requested: bool,
    pub(super) published: u64,
    pub(super) sync_status: HashMap<Uuid, Status>,
    pub status: Option<String>,
    pub(super) issues: Vec<(Uuid, SyncIssue)>,
}

impl PrivateKeychain {
    pub fn destination(&self, location: PrivateLocation) -> Option<Destination> {
        match location {
            PrivateLocation::Local => Some(Destination {
                vault: self.local.clone()?,
                authorization: None,
            }),
            PrivateLocation::Personal(id) if self.unlocked.contains(&id) => self
                .personal
                .iter()
                .find(|cloud| cloud.id == id)
                .map(|cloud| Destination {
                    vault: cloud.vault.clone(),
                    authorization: Some(cloud.authorization.clone()),
                }),
            PrivateLocation::Personal(_) => None,
        }
    }

    pub fn replace_key(&mut self, id: Uuid, value: Option<(PrivateLocation, Document)>) {
        self.keys.retain(|(_, document)| document.key().id != id);
        self.keys.extend(value);
    }

    pub fn key_source(&self, id: Uuid) -> Option<(Destination, Document)> {
        let (location, document) = self
            .keys
            .iter()
            .find(|(_, document)| document.key().id == id)?;
        Some((self.destination(*location)?, document.clone()))
    }
}

impl Keychain {
    pub(crate) fn private_generation(&self) -> u64 {
        self.private.published
    }

    pub(crate) fn login_vault(&self, connection: Option<Uuid>) -> Option<PrivateVault> {
        self.private
            .destination(connection.map_or(PrivateLocation::Local, PrivateLocation::Personal))
            .map(|destination| destination.vault)
    }

    pub(crate) fn telnet_identities(
        &self,
        connection: Option<Uuid>,
    ) -> impl Iterator<Item = (Uuid, &Identity)> {
        self.private
            .identities
            .iter()
            .filter(move |record| record.location.connection() == connection)
            .map(|record| (record.document.key().id, &record.identity))
    }

    pub(crate) fn set_personal_credentials(
        &mut self,
        connections: Vec<PersonalCredentials>,
        cx: &mut Context<Self>,
    ) {
        self.private.refreshing = None;
        self.private.personal = connections;
        self.private
            .sync_status
            .retain(|id, _| self.private.personal.iter().any(|cloud| cloud.id == *id));
        self.private
            .issues
            .retain(|(id, _)| self.private.personal.iter().any(|cloud| cloud.id == *id));
        self.private
            .unlocked
            .retain(|id| self.private.personal.iter().any(|cloud| cloud.id == *id));
        if self.private.unlock.as_ref().is_some_and(|unlock| {
            !self
                .private
                .personal
                .iter()
                .any(|cloud| cloud.id == unlock.id)
        }) {
            self.private.unlock = None;
            self.error = None;
        }
        let disconnected = |location: PrivateLocation| matches!(location, PrivateLocation::Personal(id) if !self.private.unlocked.contains(&id));
        if self.identity_editor.as_ref().is_some_and(|editor| {
            disconnected(editor.location)
                || editor
                    .original
                    .as_ref()
                    .is_some_and(|(location, _)| disconnected(*location))
        }) {
            self.identity_editor = None;
            self.timer = None;
            self.after_save = None;
            self.error = None;
        }
        let removed = self
            .private
            .keys
            .iter()
            .filter_map(|(location, document)| disconnected(*location).then_some(document.key().id))
            .collect::<HashSet<_>>();
        self.entries.retain(|entry| !removed.contains(&entry.id));
        self.private
            .keys
            .retain(|(_, document)| !removed.contains(&document.key().id));
        self.private
            .identities
            .retain(|identity| !disconnected(identity.location));
        if self
            .editor
            .as_ref()
            .is_some_and(|editor| disconnected(editor.location))
        {
            self.editor = None;
            self.timer = None;
            self.after_save = None;
            self.error = None;
        }
        if self
            .closing_editor
            .as_ref()
            .is_some_and(|(editor, _)| disconnected(editor.location()))
        {
            self.closing_editor = None;
        }
        self.refresh_private(cx);
        cx.notify();
    }

    pub(crate) fn set_default_connection(&mut self, connection: Option<Uuid>) {
        self.private.default_connection = connection;
    }

    pub(super) fn default_location(&self) -> PrivateLocation {
        self.private
            .default_connection
            .filter(|id| self.private.personal.iter().any(|cloud| cloud.id == *id))
            .map_or(PrivateLocation::Local, PrivateLocation::Personal)
    }

    pub(super) fn unlock_editor_location(
        &mut self,
        location: PrivateLocation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.dismiss_editor_unlock();
        if let PrivateLocation::Personal(id) = location
            && !self.private.unlocked.contains(&id)
        {
            self.begin_unlock(id, Some(|_, _, _, _| {}), window, cx);
            return true;
        }
        false
    }

    pub(super) fn dismiss_editor_unlock(&mut self) {
        if self.editor_unlock_open() {
            self.private.unlock = None;
        }
    }

    pub(super) fn editor_unlock_open(&self) -> bool {
        self.private
            .unlock
            .as_ref()
            .is_some_and(|unlock| unlock.apply.is_some())
    }

    pub(crate) fn local_copy_options(&self) -> impl Iterator<Item = (EntityKey, String)> + '_ {
        let keys = self
            .entries
            .iter()
            .filter(|key| {
                !key.is_biometric() && self.key_location(key.id) == PrivateLocation::Local
            })
            .map(|key| {
                (
                    key.id,
                    self.text(tr!(
                        "copy_item_label",
                        kind = self.text(tr!("keys")),
                        name = key.label.as_str()
                    )),
                )
            });
        let identities = self
            .private
            .identities
            .iter()
            .filter(|record| record.location == PrivateLocation::Local)
            .map(|record| {
                (
                    record.document.key().id,
                    self.text(tr!(
                        "copy_item_label",
                        kind = self.text(tr!("identities")),
                        name = record.identity.label.as_str()
                    )),
                )
            });
        keys.chain(identities).map(|(id, label)| {
            (
                EntityKey {
                    kind: EntityKind::Credential,
                    id,
                },
                label,
            )
        })
    }

    pub(crate) fn personal_sync_status(&self, id: Uuid) -> Option<Status> {
        self.private.sync_status.get(&id).copied()
    }

    pub(crate) fn personal_has_issue(&self, id: Uuid, kind: SyncIssueKind) -> bool {
        self.private
            .issues
            .iter()
            .any(|(scope, issue)| *scope == id && issue.kind == kind)
    }

    pub(crate) fn private_sync_busy(&self) -> bool {
        self.pending || self.private.refreshing.is_some()
    }

    pub(crate) fn key_sources(&self) -> KeySources {
        KeySources {
            local: self.vault(),
            cloud: self
                .private
                .keys
                .iter()
                .filter_map(|(location, document)| {
                    Some((
                        document.key().id,
                        self.private.destination(*location)?.vault,
                        document.clone(),
                    ))
                })
                .collect(),
        }
    }

    pub(crate) fn key_usage(&self, id: Uuid) -> Item {
        Item::Key(self.key_location(id).connection(), id)
    }

    pub(super) fn key_usage_lookup(&self) -> impl Fn(Uuid) -> Item + '_ {
        let connections = std::cell::LazyCell::new(|| {
            self.private
                .keys
                .iter()
                .rev()
                .map(|(location, document)| (document.key().id, location.connection()))
                .collect::<HashMap<_, _>>()
        });
        move |id| Item::Key(connections.get(&id).copied().flatten(), id)
    }

    pub(super) fn key_location(&self, id: Uuid) -> PrivateLocation {
        self.private
            .keys
            .iter()
            .find(|(_, document)| document.key().id == id)
            .map_or(PrivateLocation::Local, |(location, _)| *location)
    }

    pub(super) fn location_label(&self, location: PrivateLocation) -> String {
        match location {
            PrivateLocation::Local => self.text(tr!("host_card_local")),
            PrivateLocation::Personal(id) => self
                .private
                .personal
                .iter()
                .find(|connection| connection.id == id)
                .map_or_else(
                    || self.text(tr!("storage_cloud")),
                    |connection| connection.name.clone(),
                ),
        }
    }

    pub(super) fn new_location_picker(
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: LocationApply,
    ) -> StorageSelect<PrivateLocation> {
        StorageSelect::new(window, cx, move |this: &mut Self, location, window, cx| {
            if this.pending {
                return;
            }
            if let PrivateLocation::Personal(id) = location
                && !this.private.unlocked.contains(&id)
            {
                this.timer = None;
                this.begin_unlock(id, Some(apply), window, cx);
            } else {
                this.private.unlock = None;
                apply(this, location, window, cx);
            }
        })
    }

    pub(super) fn location_options(
        &self,
        selected: PrivateLocation,
        allowed: impl Fn(PrivateLocation) -> bool,
    ) -> StorageOptions<PrivateLocation> {
        let mut options = StorageOptions::for_vaults(&self.messages);
        for location in std::iter::once(PrivateLocation::Local).chain(
            self.private
                .personal
                .iter()
                .map(|connection| PrivateLocation::Personal(connection.id)),
        ) {
            if location != selected && !allowed(location) {
                continue;
            }
            let local = location == PrivateLocation::Local;
            options.sections[usize::from(!local)].push(StorageChoice {
                id: format!("private-storage-choice-{location:?}").into(),
                target: location,
                label: self.location_label(location).into(),
                icon: if local {
                    IconName::HardDrive
                } else {
                    IconName::Cloud
                },
                disabled: false,
            });
        }
        options
    }

    pub(super) fn refresh_key_location_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = &self.editor {
            let location = editor.location;
            let options = self.location_options(location, |_| true);
            if let Some(editor) = &mut self.editor {
                editor.storage_picker.refresh(options, location, window, cx);
            }
        }
    }

    pub(super) fn location_control(
        &self,
        picker: &StorageSelect<PrivateLocation>,
        id: &'static str,
    ) -> impl IntoElement {
        picker.render(
            id,
            self.text(tr!("host_storage")),
            self.pending || !picker.has_alternative(),
        )
    }
}

async fn cloud_key(
    vault: &PrivateVault,
    document: &Document,
) -> Result<(KeyEntry, KeyMaterial), Error> {
    match vault.read(document).await? {
        Credential::Key {
            entry,
            secret,
            passphrase,
        } if entry.id == document.key().id => Ok((entry, KeyMaterial { secret, passphrase })),
        _ => Err(Error::InvalidKey),
    }
}

pub(super) async fn save_key(
    local: Vault,
    destination: Option<Destination>,
    source: Option<(Destination, Document)>,
    update: KeyUpdate,
) -> Result<(KeyEntry, Option<Document>), Error> {
    if destination.is_none() && source.is_none() {
        return Ok((local.save(update).await?, None));
    }
    let id = update.existing.unwrap_or_else(Uuid::new_v4);
    let previous = match &source {
        Some((source, document)) => Some(cloud_key(&source.vault, document).await?),
        None if update.existing.is_some() => Some(local.named_material(id).await?),
        None => None,
    };
    let existing = update.existing.is_some();
    let (entry, material) = tokio::task::spawn_blocking(move || {
        keychain::prepare_update(
            id,
            update,
            previous.map(|(entry, material)| (entry, Some(material))),
        )
    })
    .await??;
    let same_vault = destination
        .as_ref()
        .and_then(|target| target.authorization.as_ref())
        .zip(
            source
                .as_ref()
                .and_then(|(source, _)| source.authorization.as_ref()),
        )
        .is_some_and(|(target, source)| Arc::ptr_eq(target, source));
    let sealed = if let Some(destination) = destination {
        let previous = source
            .as_ref()
            .filter(|_| same_vault)
            .map(|(_, document)| document.clone());
        let credential = Credential::Key {
            entry: entry.clone(),
            secret: material.secret,
            passphrase: material.passphrase,
        };
        let document = if existing && !same_vault {
            destination
                .vault
                .copy_for_move(id, &credential, destination.authorization.as_deref())
                .await?
        } else {
            destination.vault.save(id, &credential, previous).await?
        };
        Some(document)
    } else {
        local.import_material(entry.clone(), material).await?;
        None
    };
    if !same_vault {
        if let Some((source, document)) = source {
            source.vault.delete(document).await?;
        } else if existing {
            local.delete(id).await?;
        }
    }
    Ok((entry, sealed))
}
