use alumnus_client_core::{
    credentials::ProfileCredentials,
    host_import::{self, CredentialWrite, Mode, Plan},
    keychain::{KeyEntry, KeyUpdate},
    replica,
};
use gpui::prelude::*;
use uuid::Uuid;

use super::{ImportPage, Origin, Stage, matching::Matched};
use crate::{
    hosts::{Library, cloud_panel::ReplicaView},
    tr,
};

enum WriteFailure {
    VaultFull,
    Save,
}

struct Written {
    view: Option<ReplicaView>,
    keys: Vec<KeyEntry>,
    failed_keys: usize,
    failed_credentials: usize,
    saved_credentials: usize,
    pin_conflicts: usize,
}

impl ImportPage {
    pub(super) fn submit(&mut self, cx: &mut Context<Self>) {
        self.refresh_logins(cx);
        let Stage::Review(source) = &self.stage else {
            return;
        };
        if self.saving
            || self.reading.is_some()
            || self.locked_key(source).is_some()
            || source.plan.is_empty()
            || self.logins.blocks_import(self.mode)
        {
            return;
        }
        let has_documents = !source.preview().documents().is_empty();
        if has_documents && self.destination_required {
            return;
        }
        let library = self.destination;
        let mode = self.mode;
        let fallback_label = self.text(match source.origin {
            Origin::Backup(_) => tr!("import_backup_key_label"),
            _ => tr!("import_termius_key_label"),
        });
        let Some(target) = self
            .hosts
            .update(cx, |hosts, cx| {
                if hosts.storage_busy()
                    || (has_documents && !hosts.cloud.can_write(library))
                    || (!source.plan.keys.is_empty() && hosts.keychain.read(cx).busy())
                {
                    return None;
                }
                let store = if has_documents {
                    Some(hosts.library_store.database.clone()?)
                } else {
                    None
                };
                let replica = if !has_documents || library == Library::Local {
                    None
                } else {
                    Some(hosts.cloud.replica(library)?.clone())
                };
                let vault = hosts.keychain.read(cx).vault();
                let label = if has_documents {
                    library.label(hosts)
                } else {
                    self.text(tr!("keychain"))
                };
                let mut matched = Matched::new(source, mode, library, hosts, &self.logins, cx);
                let scope = if has_documents {
                    Some(hosts.credential_scope(library)?)
                } else {
                    None
                };
                let mut prepared = if let Some(scope) = scope.as_deref() {
                    source.plan.prepare_credentials(
                        &mut matched.reconciled,
                        hosts.library_documents(library),
                        scope,
                        matches!(library, Library::Team(..)),
                    )
                } else {
                    host_import::PreparedCredentials::default()
                };
                let linked = if mode == Mode::Replace
                    && let Some(scope) = scope.as_deref()
                {
                    let keychain = hosts.keychain.read(cx);
                    if source.preview().hosts != 0 && keychain.private_sync_busy() {
                        return None;
                    }
                    prepared.skip_linked(
                        &mut matched.reconciled,
                        hosts.library_documents(library),
                        scope,
                        |association| keychain.has_identity_link(association),
                    )
                } else {
                    0
                };
                hosts.pending = true;
                cx.notify();
                Some((store, replica, vault, label, matched, prepared, linked))
            })
            .ok()
            .flatten()
        else {
            self.error = Some(self.text(tr!("import_hosts_destination_unavailable")));
            cx.notify();
            return;
        };
        let (store, replica, vault, destination, matched, prepared, linked) = target;
        let host_import::PreparedCredentials {
            writes,
            unassociated,
            skipped_passwords,
        } = prepared;
        let Matched { reconciled, keys } = matched;
        let reused = match mode {
            Mode::Add => vec![None; keys.len()],
            Mode::Replace => keys,
        };
        let keys = key_updates(&source.plan, &reused, &fallback_label);
        let reused_keys = reused.iter().flatten().count();
        let added = reconciled.changes.added.len();
        let updated = reconciled.remap.len() + reused_keys;
        let changes = reconciled.changes;
        self.error = None;
        self.saving = true;
        let owner = self.hosts.clone();
        let cloud = replica.clone();
        let connection = library.connection();
        let write = self.runtime.spawn(async move {
            let mut imported = Vec::new();
            for update in keys {
                imported.push(match (update, &vault) {
                    (Some(update), Some(vault)) => vault.save(update).await.ok(),
                    _ => None,
                });
            }
            let failed_keys = imported.iter().filter(|entry| entry.is_none()).count() - reused_keys;
            let Some(store) = store else {
                return Ok(Written {
                    view: None,
                    keys: imported.into_iter().flatten().collect(),
                    failed_keys,
                    failed_credentials: 0,
                    saved_credentials: 0,
                    pin_conflicts: 0,
                });
            };
            let view = match cloud {
                Some(replica) => replica
                    .import_hosts(changes)
                    .await
                    .map(|(documents, issues)| ReplicaView::cloud(documents, issues))
                    .map_err(|error| match error {
                        replica::Error::ImportExceedsVaultLimit => WriteFailure::VaultFull,
                        _ => WriteFailure::Save,
                    }),
                None => store
                    .import_local_hosts(&changes)
                    .await
                    .map(ReplicaView::local)
                    .map_err(|_| WriteFailure::Save),
            };
            let view = match view {
                Ok(view) => view,
                Err(error) => {
                    if let Some(vault) = &vault {
                        for entry in imported.iter().flatten() {
                            let _ = vault.delete(entry.id).await;
                        }
                    }
                    return Err(error);
                }
            };
            let mut failed_credentials = unassociated;
            let mut saved_credentials = 0;
            let mut pin_conflicts = 0;
            for write in writes {
                let key = write.key.and_then(|index| {
                    reused
                        .get(index)?
                        .or_else(|| Some(imported.get(index)?.as_ref()?.id))
                });
                if !write.matches_destination(&view.documents) {
                    failed_credentials += 1;
                    continue;
                }
                let has_secret = key.is_some() || write.password.is_some();
                match save_credentials(&store, connection, write, key).await {
                    Ok(()) => saved_credentials += usize::from(has_secret),
                    Err(CredentialFailure::PinConflict) => pin_conflicts += 1,
                    Err(CredentialFailure::Storage) => failed_credentials += 1,
                }
            }
            Ok(Written {
                view: Some(view),
                keys: imported.into_iter().flatten().collect(),
                failed_keys,
                failed_credentials,
                saved_credentials,
                pin_conflicts,
            })
        });
        cx.spawn(async move |page, cx| {
            let mut result = write.await.unwrap_or(Err(WriteFailure::Save));
            let saved = result.is_ok();
            let saved_keys = result.as_ref().map_or(0, |written| written.keys.len());
            let _ = owner.update(cx, |hosts, cx| {
                hosts.pending = false;
                if let Ok(written) = &mut result {
                    if let Some(view) = written.view.take()
                        && replica
                            .as_ref()
                            .is_none_or(|replica| hosts.cloud.is_current(library, replica))
                    {
                        hosts.publish_library(library, view);
                    }
                    let keys = std::mem::take(&mut written.keys);
                    if !keys.is_empty() {
                        hosts
                            .keychain
                            .update(cx, |keychain, cx| keychain.add_imported(keys, cx));
                    }
                }
                hosts.finish_library_write(saved && replica.is_some(), cx);
            });
            let _ = page.update(cx, |page, cx| {
                page.saving = false;
                match result {
                    Ok(written) => {
                        let Stage::Review(source) = &page.stage else {
                            return;
                        };
                        let summary = page.summary(
                            source,
                            saved_keys + reused_keys,
                            written.saved_credentials,
                        );
                        let counts = page.text(tr!(
                            "import_result",
                            added = added + saved_keys,
                            updated = updated
                        ));
                        let mut failures = Vec::new();
                        if written.failed_keys != 0 {
                            let warning = page.text(tr!(
                                "import_termius_keys_failed",
                                count = written.failed_keys
                            ));
                            if !has_documents && saved_keys + reused_keys == 0 {
                                page.error = Some(warning);
                                cx.notify();
                                return;
                            }
                            failures.push(warning);
                        }
                        if written.failed_credentials != 0 {
                            failures.push(page.text(tr!(
                                "import_termius_credentials_failed",
                                count = written.failed_credentials
                            )));
                        }
                        if skipped_passwords != 0 {
                            failures.push(page.text(tr!(
                                "import_passwords_without_username",
                                count = skipped_passwords
                            )));
                        }
                        if linked != 0 {
                            failures
                                .push(page.text(tr!("import_linked_credentials", count = linked)));
                        }
                        if written.pin_conflicts != 0 {
                            failures.push(
                                page.text(tr!(
                                    "import_pin_conflicts",
                                    count = written.pin_conflicts
                                )),
                            );
                        }
                        page.stage = Stage::Done {
                            summary,
                            counts,
                            failures,
                            destination,
                        };
                        page.key_cursor = 0;
                    }
                    Err(error) => {
                        page.error = Some(match error {
                            WriteFailure::VaultFull => page.text(tr!("import_hosts_vault_full")),
                            WriteFailure::Save => page.text(tr!("import_hosts_save_failed")),
                        })
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// Keychain entries to add, or `None` for keys that reuse an existing entry.
fn key_updates(
    plan: &Plan,
    reused: &[Option<Uuid>],
    fallback_label: &str,
) -> Vec<Option<KeyUpdate>> {
    plan.keys
        .iter()
        .zip(reused)
        .map(|(key, reused)| {
            if reused.is_none() {
                key.update(fallback_label)
            } else {
                None
            }
        })
        .collect()
}

enum CredentialFailure {
    Storage,
    PinConflict,
}

async fn save_credentials(
    store: &alumnus_client_core::store::Store,
    connection: Option<Uuid>,
    write: CredentialWrite,
    key: Option<Uuid>,
) -> Result<(), CredentialFailure> {
    if write.username.is_none() && write.password.is_none() && key.is_none() {
        return Err(CredentialFailure::Storage);
    }
    let association = write.association.clone();
    let Ok(Ok(saved)) =
        tokio::task::spawn_blocking(move || ProfileCredentials::load(&association)).await
    else {
        return Err(CredentialFailure::Storage);
    };
    let mut value = write
        .merge(saved.unwrap_or_default(), key)
        .ok_or(CredentialFailure::PinConflict)?;
    if value.host_fingerprint.is_none() {
        let Ok(saved) = store
            .saved_host_key(&write.target.host, write.target.port)
            .await
        else {
            return Err(CredentialFailure::Storage);
        };
        value.host_fingerprint = saved.map(|host_key| host_key.fingerprint);
    }
    value
        .save_for_connection(store, connection, write.association)
        .await
        .map_err(|_| CredentialFailure::Storage)
}
