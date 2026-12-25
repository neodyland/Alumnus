use std::{collections::HashSet, rc::Rc, sync::Arc};

use alumnus_client_core::credentials::{RecordRemoval, RemovalOutcome};
use alumnus_sync_protocol::EntityKind;
use gpui::{WeakEntity, Window, prelude::*};
use gpui_component::dialog::Dialog;
use gpui_kit_assets::IconName;

use super::{
    Document, EntityKey, Hosts, Library, Replica, Uuid, ai_agents::PendingCommit,
    cloud_panel::ReplicaView, library::record_icon_name,
};
use crate::{
    tr,
    ui::remove_dialog::{RemoveDialog, RemovePreview},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RemoveTarget {
    id: Uuid,
    pub(super) highlighted: Option<(Library, EntityKey)>,
}

struct RemoveRequest {
    library: Library,
    records: RecordRemoval,
    replica: Option<Arc<Replica>>,
    target: RemoveTarget,
    dialog: RemoveDialog,
}

impl RemoveRequest {
    fn displayed_record<'a>(&self, hosts: &'a Hosts) -> Option<&'a Document> {
        let target = self.target.highlighted?;
        hosts
            .editor
            .as_ref()
            .filter(|editor| (editor.library, editor.key) == target)
            .and_then(|editor| editor.original.as_ref())
    }

    fn can_confirm(&self, hosts: &Hosts) -> bool {
        hosts.delete == Some(self.target) && hosts.can_remove(self.library, self.replica.as_ref())
    }

    fn preview(&self, hosts: &Hosts) -> RemovePreview {
        let record = match &self.records {
            RecordRemoval::Single(record) => self.displayed_record(hosts).unwrap_or(record),
            RecordRemoval::Selection(records) => {
                let count = records.len() as u64;
                return RemovePreview {
                    title: hosts.text(tr!("remove_selected_title")),
                    description: hosts.text(tr!("remove_selected_description")),
                    name: hosts.text(tr!("hosts_selected", count = count)),
                    summary: self.library.label(hosts),
                    icon: IconName::Server,
                };
            }
        };
        let (title, description, name, summary) = match record {
            Document::Profile { name, .. } => (
                hosts.text(tr!("remove_host_title")),
                hosts.text(tr!("remove_host_description")),
                name.clone(),
                hosts.text(tr!("ssh")),
            ),
            Document::Group { id, name, .. } => (
                hosts.text(tr!("remove_group_title")),
                hosts.text(tr!("remove_group_description")),
                name.clone(),
                hosts.text(tr!(
                    "group_host_count",
                    count = hosts.group_hosts(self.library, *id).count() as u64
                )),
            ),
            Document::Snippet { .. } | Document::SnippetPackage { .. } => (
                hosts.text(tr!("remove_snippet")),
                hosts.text(tr!("remove_snippet_description")),
                super::snippets::snippet_name(record).to_owned(),
                self.library.label(hosts),
            ),
            Document::ForwardingRule { name, .. } => (
                hosts.text(tr!("forwarding_remove")),
                hosts.text(tr!("forwarding_remove_description")),
                name.clone(),
                self.library.label(hosts),
            ),
            Document::Credential { .. } | Document::Encrypted { .. } => {
                unreachable!("credentials use the keychain remover")
            }
        };
        RemovePreview {
            title,
            description,
            name,
            summary,
            icon: record_icon_name(self.library, record.key().kind),
        }
    }

    fn dialog(
        self: &Rc<Self>,
        hosts: &Hosts,
        session: WeakEntity<Hosts>,
        dialog: Dialog,
    ) -> Dialog {
        let target = self.target;
        let request = self.clone();
        let dismiss = session.clone();
        self.dialog.build(
            dialog,
            self.preview(hosts),
            &hosts.messages,
            self.can_confirm(hosts),
            move |window, cx| {
                session
                    .update(cx, |hosts, cx| hosts.confirm_delete(&request, window, cx))
                    .unwrap_or(false)
            },
            move |_, cx| {
                let _ = dismiss.update(cx, |hosts, cx| {
                    if hosts.delete == Some(target) {
                        hosts.delete = None;
                        cx.notify();
                    }
                });
            },
        )
    }
}

type RemovalFinished =
    Box<dyn FnOnce(&mut Hosts, Option<HashSet<EntityKey>>, &mut Window, &mut Context<Hosts>)>;

impl Hosts {
    fn can_remove(&self, library: Library, replica: Option<&Arc<Replica>>) -> bool {
        !self.pending
            && !self.library_store.saving_stars
            && !self.proxy_saving()
            && !self.autosave.busy()
            && !self.credential_writes.busy()
            && !self.cloud.signing_in()
            && self.library_store.database.is_some()
            && self.cloud.can_write(library)
            && (library == Library::Local
                || replica.is_some_and(|replica| self.cloud.is_current(library, replica)))
    }

    /// For callers that already confirmed the removal. `finished` receives `None` when it failed.
    pub(super) fn remove_hosts(
        &mut self,
        library: Library,
        ids: &HashSet<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
        control: Option<PendingCommit>,
        finished: RemovalFinished,
    ) -> bool {
        let replica = self.cloud.replica(library).cloned();
        if self.delete.is_some() || !self.can_remove(library, replica.as_ref()) {
            return false;
        }
        let records: Vec<_> = self
            .library_documents(library)
            .iter()
            .filter(|document| matches!(document, Document::Profile { id, .. } if ids.contains(id)))
            .cloned()
            .collect();
        !records.is_empty()
            && self.execute_removal(
                library,
                RecordRemoval::Selection(records),
                replica,
                window,
                cx,
                control,
                finished,
            )
    }

    /// Removes one forwarding rule. `finished` receives `None` when it failed.
    pub(in crate::hosts) fn remove_forwarding_rule(
        &mut self,
        library: Library,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
        control: Option<PendingCommit>,
        finished: RemovalFinished,
    ) -> bool {
        let replica = self.cloud.replica(library).cloned();
        if self.delete.is_some() || !self.can_remove(library, replica.as_ref()) {
            return false;
        }
        let Some(record) = self
            .library_documents(library)
            .iter()
            .find(|document| {
                matches!(document, Document::ForwardingRule { id: rule, .. } if *rule == id)
            })
            .cloned()
        else {
            return false;
        };
        self.execute_removal(
            library,
            RecordRemoval::Single(Box::new(record)),
            replica,
            window,
            cx,
            control,
            finished,
        )
    }

    pub(super) fn request_delete(
        &mut self,
        library: Library,
        record: Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_removal(library, RecordRemoval::Single(Box::new(record)), window, cx);
    }

    pub(super) fn request_selected_removal(
        &mut self,
        library: Library,
        records: Vec<Document>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !records.is_empty() {
            self.request_removal(library, RecordRemoval::Selection(records), window, cx);
        }
    }

    fn request_removal(
        &mut self,
        library: Library,
        records: RecordRemoval,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending
            || self.delete.is_some()
            || self.cloud.signing_in()
            || !self.cloud.can_write(library)
        {
            return;
        }
        let highlighted = match &records {
            RecordRemoval::Single(record) => Some((library, record.key())),
            RecordRemoval::Selection(_) => None,
        };
        let target = RemoveTarget {
            id: Uuid::new_v4(),
            highlighted,
        };
        let request = Rc::new(RemoveRequest {
            library,
            records,
            replica: self.cloud.replica(library).cloned(),
            target,
            dialog: RemoveDialog::new(cx),
        });
        self.flush_editor(cx);
        self.delete = Some(target);
        if let Some(editor) = &mut self.editor
            && Some((editor.library, editor.key)) == highlighted
        {
            editor.move_group_to = None;
        }
        let session = cx.entity().downgrade();
        RemoveDialog::open_deferred(window, cx, move |dialog, _, cx| {
            if let Some(hosts) = session.upgrade() {
                request.dialog(hosts.read(cx), session.clone(), dialog)
            } else {
                dialog
            }
        });
        cx.notify();
    }

    fn confirm_delete(
        &mut self,
        request: &RemoveRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !request.can_confirm(self) {
            return false;
        }
        let records = request.displayed_record(self).map_or_else(
            || request.records.clone(),
            |record| RecordRemoval::Single(Box::new(record.clone())),
        );
        self.execute_removal(
            request.library,
            records,
            request.replica.clone(),
            window,
            cx,
            None,
            Box::new(|_, _, _, _| {}),
        )
    }

    #[expect(clippy::too_many_arguments)]
    fn execute_removal(
        &mut self,
        library: Library,
        records: RecordRemoval,
        replica: Option<Arc<Replica>>,
        window: &mut Window,
        cx: &mut Context<Self>,
        control: Option<PendingCommit>,
        finished: RemovalFinished,
    ) -> bool {
        let Some(store) = self.library_store.database.clone() else {
            return false;
        };
        let batch = matches!(records, RecordRemoval::Selection(_));
        let scope = self.credential_scope(library);
        let linked_logins = records
            .records()
            .iter()
            .filter(|_| matches!(library, Library::Team(..)))
            .filter_map(|document| {
                let (id, target) = self.effective_profile_target(library, document)?;
                let association = self.association(library, id, &target)?;
                let username = self
                    .keychain
                    .read(cx)
                    .linked_username(&association)?
                    .to_owned();
                Some((association, username))
            })
            .collect();
        if replica.is_some() {
            self.cloud.cancel_library_sync(library);
        }
        self.delete = None;
        self.pending = true;
        self.removing_records = true;
        self.error = None;
        cx.notify();
        let login_vault = self.keychain.read(cx).login_vault(library.connection());
        let work = self.runtime.spawn(async move {
            if let Some(control) = control
                && !control.commit()
            {
                return Ok(None);
            }
            let mut outcome = records
                .execute(&store, replica.as_deref(), scope.as_deref(), linked_logins)
                .await?;
            if let Some(scope) = scope {
                for document in records.records() {
                    if outcome.removed.contains(&document.key())
                        && let Some(id) = crate::credentials::telnet_profile_id(&scope, document)
                    {
                        outcome.credentials_cleaned &= match &login_vault {
                            Some(vault) => vault.forget_telnet_login(&id).await.is_ok(),
                            None => false,
                        };
                    }
                }
            }
            Ok::<_, alumnus_client_core::credentials::RemovalError>(Some(outcome))
        });
        cx.spawn_in(window, async move |session, cx| {
            let result = work.await;
            let _ = session.update_in(cx, |hosts, window, cx| {
                hosts.pending = false;
                hosts.removing_records = false;
                let removed = match result {
                    Ok(Ok(None)) => {
                        hosts.cancel_deferred_close();
                        hosts.finish_library_write(library != Library::Local, cx);
                        cx.notify();
                        return;
                    }
                    Ok(Ok(Some(RemovalOutcome {
                        documents,
                        issues,
                        removed,
                        credentials_cleaned,
                    }))) => {
                        let view = if library == Library::Local {
                            ReplicaView::local(documents)
                        } else {
                            ReplicaView::cloud(documents, issues)
                        };
                        hosts.publish_library(library, view);
                        let stars = removed
                            .iter()
                            .filter(|key| {
                                key.kind == EntityKind::Profile
                                    && hosts.library_store.is_starred(library, key.id)
                            })
                            .map(|key| (library.host_star(key.id), false))
                            .collect();
                        hosts.save_stars(stars, cx);
                        hosts.shell.recent_hosts.retain(|host| {
                            host.library != library
                                || !removed.contains(&EntityKey {
                                    kind: EntityKind::Profile,
                                    id: host.id,
                                })
                        });
                        for key in removed.iter().copied() {
                            hosts.snippet_removed(library, key);
                            hosts.forwarding_removed(library, key, cx);
                            hosts.close_removed_editor(library, key, window, cx);
                        }
                        hosts.refresh_synced_editors = true;
                        if batch {
                            hosts.selection = None;
                        }
                        if !credentials_cleaned {
                            hosts.error = Some(hosts.text(tr!("host_credentials_remove_failed")));
                        }
                        Some(removed)
                    }
                    Ok(Err(error)) if error.is_conflict() => {
                        hosts.error = Some(if batch {
                            hosts.text(tr!("host_selection_changed"))
                        } else {
                            hosts.text(tr!("conflicts"))
                        });
                        hosts.cancel_deferred_close();
                        None
                    }
                    _ => {
                        hosts.error = Some(hosts.text(tr!("delete_failed")));
                        hosts.cancel_deferred_close();
                        None
                    }
                };
                hosts.finish_library_write(library != Library::Local, cx);
                finished(hosts, removed, window, cx);
            });
        })
        .detach();
        true
    }

    fn close_removed_editor(
        &mut self,
        library: Library,
        key: EntityKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self
            .editor
            .as_ref()
            .filter(|editor| editor.library == library)
        else {
            return;
        };
        if editor.key == key {
            self.editor = None;
            self.show_details = false;
            return;
        }
        if key.kind != EntityKind::Group {
            return;
        }
        let Some(current) = self
            .library_documents(library)
            .iter()
            .find(|doc| doc.key() == editor.key)
            .cloned()
        else {
            return;
        };
        let Some(editor) = &mut self.editor else {
            return;
        };
        match (
            &editor.original,
            &current,
            &mut editor.profile,
            &mut editor.group,
        ) {
            (
                Some(Document::Profile {
                    group_id: previous_group,
                    prefer_group_credentials: preferred,
                    ..
                }),
                Document::Profile {
                    group_id,
                    port,
                    prefer_group_credentials,
                    ..
                },
                Some(profile),
                _,
            ) if profile.group_id == *previous_group
                && (previous_group != group_id || preferred != prefer_group_credentials) =>
            {
                profile.group_id = *group_id;
                if !prefer_group_credentials {
                    profile.resume_host_username(window, cx);
                }
                if previous_group != group_id {
                    profile.group_picker.set_display(String::new(), window, cx);
                    if let Some(port) = port
                        && profile.port.read(cx).value().trim().is_empty()
                    {
                        profile.port.update(cx, |input, cx| {
                            input.set_value(port.to_string(), window, cx)
                        });
                    }
                }
            }
            (
                Some(Document::Group {
                    parent_id: previous_parent,
                    ..
                }),
                Document::Group {
                    parent_id,
                    settings,
                    ..
                },
                _,
                Some(group),
            ) if previous_parent == &Some(key.id) && group.parent == *previous_parent => {
                group.parent = *parent_id;
                if let Some(port) = settings.port
                    && group.port.read(cx).value().trim().is_empty()
                {
                    group.port.update(cx, |input, cx| {
                        input.set_value(port.to_string(), window, cx)
                    });
                }
            }
            _ => return,
        }
        editor.original = Some(current);
        self.refresh_profile_credentials(window, cx);
    }
}
