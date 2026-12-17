use std::collections::HashSet;

use alumnus_client_core::{
    cloud::Status,
    private_vault::{Credential, Error as VaultError, Record},
    replica::{Resolution, SyncIssueKind},
};
use gpui::{Div, SharedString, div, px};
use gpui_component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
};
use tokio_util::sync::CancellationToken;

use super::{private::StoredIdentity, *};
use crate::ui::{ERROR, SURFACE};

impl Keychain {
    pub(crate) fn sync_private(&mut self, selected: Option<Uuid>, cx: &mut Context<Self>) {
        if !self.private_sync_busy() {
            self.refresh_private_for(selected, cx);
        } else if self.private.refreshing.is_some() {
            self.private.refresh_requested = true;
        }
    }

    pub(crate) fn refresh_private(&mut self, cx: &mut Context<Self>) {
        self.refresh_private_for(None, cx);
    }

    fn refresh_private_for(&mut self, selected: Option<Uuid>, cx: &mut Context<Self>) {
        self.private.refresh_requested = false;
        let local = self.private.local.clone();
        let clouds: Vec<_> = self
            .private
            .personal
            .iter()
            .filter(|cloud| selected.is_none_or(|id| cloud.id == id))
            .cloned()
            .collect();
        let ids: Vec<_> = clouds.iter().map(|cloud| cloud.id).collect();
        for &id in &ids {
            self.private.sync_status.insert(id, Status::Syncing);
        }
        let load = self.runtime.spawn(async move {
            let mut tasks = tokio::task::JoinSet::new();
            for cloud in clouds {
                tasks.spawn(async move {
                    let id = cloud.id;
                    let result = async {
                        if !cloud.vault.keys_ready().await? {
                            return Ok(None);
                        }
                        let mut status = cloud
                            .authorization
                            .lock()
                            .await
                            .sync(&cloud.replica, &CancellationToken::new())
                            .await;
                        if matches!(status, Status::Synced)
                            && cloud.replica.has_pending_changes().await?
                        {
                            status = Status::Syncing;
                        }
                        let records = cloud.vault.records().await;
                        let issues = cloud.replica.sync_issues().await?;
                        Ok::<_, VaultError>(Some((status, records, issues)))
                    }
                    .await;
                    (id, result)
                });
            }
            let local = match local {
                Some(vault) => vault.records().await,
                None => Ok(Vec::new()),
            };
            (local, tasks.join_all().await)
        });
        self.private.refreshing = Some(cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                this.private.refreshing = None;
                for id in ids {
                    if this.private.personal.iter().any(|cloud| cloud.id == id) {
                        this.private.sync_status.insert(id, Status::Offline);
                    }
                }
                let Ok((local, clouds)) = result else {
                    cx.notify();
                    return;
                };
                let publish = !this.pending;
                this.private.status = None;
                match local {
                    Ok(records) if publish => this.publish_private(PrivateLocation::Local, records),
                    Ok(_) => {}
                    Err(_) => this.private.status = Some(this.text(tr!("private_vault_error"))),
                }
                for cloud in clouds {
                    let (id, result) = cloud;
                    if !this
                        .private
                        .personal
                        .iter()
                        .any(|connection| connection.id == id)
                    {
                        continue;
                    }
                    let result = match result {
                        Ok(result) => result,
                        Err(_) => {
                            this.private.status = Some(this.text(tr!("private_vault_error")));
                            None
                        }
                    };
                    if let Some((status, records, issues)) = result {
                        this.private
                            .issues
                            .retain(|(connection, _)| *connection != id);
                        this.private.issues.extend(
                            issues
                                .into_iter()
                                .filter(|issue| !issue.local.key().id.is_nil())
                                .map(|issue| (id, issue)),
                        );
                        if let Ok(records) = records {
                            this.private.unlocked.insert(id);
                            this.private.sync_status.insert(id, status);
                            if publish {
                                this.publish_private(PrivateLocation::Personal(id), records);
                            }
                            if matches!(status, Status::Offline | Status::SignIn) {
                                this.private.status = Some(this.text(tr!("private_vault_offline")));
                            }
                        } else {
                            this.private.unlocked.remove(&id);
                            this.private.sync_status.insert(id, Status::Locked);
                            this.publish_private(PrivateLocation::Personal(id), Vec::new());
                            this.private.status = Some(this.text(tr!("private_vault_error")));
                        }
                    } else {
                        this.private.unlocked.remove(&id);
                        this.private.sync_status.insert(id, Status::Locked);
                        this.publish_private(PrivateLocation::Personal(id), Vec::new());
                    }
                }
                storage::sort(&mut this.entries);
                if this.private.refresh_requested && !this.pending {
                    this.refresh_private(cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn private_issues(&self, cx: &Context<Self>) -> impl IntoIterator<Item = Div> {
        self.private.issues.iter().map(|(id, issue)| {
            let id = *id;
            let key = issue.local.key();
            let label = self
                .entries
                .iter()
                .find(|entry| entry.id == key.id)
                .map(|entry| entry.label.as_str())
                .or_else(|| {
                    self.private
                        .identities
                        .iter()
                        .find(|record| record.document.key() == key)
                        .map(|record| record.identity.label.as_str())
                });
            let can_keep = issue.kind == SyncIssueKind::Conflict
                && issue.remote.as_ref().is_some_and(|remote| {
                    matches!(remote.mutation, alumnus_sync_protocol::Mutation::Put { .. })
                });
            let can_retry = issue.kind == SyncIssueKind::Rejected;
            div()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(crate::ui::SECTION_RADIUS))
                .bg(SURFACE.rgb())
                .child(self.location_label(PrivateLocation::Personal(id)))
                .children(label.map(str::to_owned))
                .child(
                    div()
                        .text_size(px(crate::ui::TEXT_SM))
                        .text_color(ERROR.rgb())
                        .child(self.text(tr!("private_vault_conflict"))),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .when(can_keep || can_retry, |row| {
                            row.child(
                                Button::new(SharedString::from(format!(
                                    "retry-credential-{id}-{}",
                                    key.id
                                )))
                                .outline()
                                .disabled(self.pending)
                                .label(if can_retry {
                                    self.text(tr!("retry"))
                                } else {
                                    self.text(tr!("private_vault_keep_edit"))
                                })
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.resolve_private(
                                            id,
                                            key,
                                            if can_retry {
                                                Resolution::Retry
                                            } else {
                                                Resolution::KeepLocal
                                            },
                                            cx,
                                        )
                                    },
                                )),
                            )
                        })
                        .child(
                            Button::new(SharedString::from(format!(
                                "discard-credential-{id}-{}",
                                key.id
                            )))
                            .ghost()
                            .disabled(self.pending)
                            .label(self.text(tr!("sync_discard_edit")))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.resolve_private(id, key, Resolution::UseCloud, cx)
                                },
                            )),
                        ),
                )
        })
    }

    fn resolve_private(
        &mut self,
        id: Uuid,
        key: alumnus_sync_protocol::EntityKey,
        resolution: Resolution,
        cx: &mut Context<Self>,
    ) {
        if self.pending {
            return;
        }
        let Some(replica) = self
            .private
            .personal
            .iter()
            .find(|cloud| cloud.id == id)
            .map(|cloud| cloud.replica.clone())
        else {
            return;
        };
        self.pending = true;
        let work = self
            .runtime
            .spawn(async move { replica.resolve(key, resolution).await });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.pending = false;
                if matches!(result, Ok(Ok(()))) {
                    this.private.issues.retain(|(connection, issue)| {
                        *connection != id || issue.local.key() != key
                    });
                    this.refresh_private(cx);
                } else {
                    this.private.status = Some(this.text(tr!("resolve_failed")));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn publish_private(&mut self, location: PrivateLocation, records: Vec<Record>) {
        self.private.published = self.private.published.wrapping_add(1);
        let old_keys = self
            .private
            .keys
            .iter()
            .filter_map(|(from, document)| (*from == location).then_some(document.key().id))
            .collect::<HashSet<_>>();
        self.entries.retain(|entry| !old_keys.contains(&entry.id));
        self.private.keys.retain(|(from, _)| *from != location);
        self.private
            .identities
            .retain(|record| record.location != location);
        for Record { document, value } in records {
            match value {
                Credential::Key { entry, .. }
                    if location != PrivateLocation::Local && entry.id == document.key().id =>
                {
                    self.entries.retain(|old| old.id != entry.id);
                    self.entries.push(entry);
                    self.private.keys.push((location, document));
                }
                Credential::Identity(identity) => self.private.identities.push(StoredIdentity {
                    location,
                    document,
                    identity,
                }),
                _ => {}
            }
        }
    }
}
