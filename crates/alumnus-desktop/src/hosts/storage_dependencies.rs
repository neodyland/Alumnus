use std::collections::HashSet;

use alumnus_client_core::{private_vault::IdentityLink, replica::StorageMove};
use alumnus_sync_protocol::{Document, EntityKey, EntityKind};
use gpui::{App, Window, div, prelude::*, px};

use super::{Hosts, Library, Uuid};
use crate::{
    keychain::{InheritedIdentityLink, MovingIdentityLink, RelinkedIdentity},
    tr,
    ui::{
        self,
        confirmation_dialog::{Confirmation, confirm_action_with_detail},
    },
};

pub(super) struct MoveReferences {
    pub detached: Vec<String>,
    pub identities: Vec<RelinkedIdentity>,
}

impl Hosts {
    pub(super) fn move_draft_storage(
        &mut self,
        draft: Uuid,
        destination: Library,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self
            .editor
            .as_ref()
            .filter(|editor| editor.draft == draft && editor.original.is_none())
        else {
            return;
        };
        let label = editor.name.read(cx).value().to_string();
        let label = if label.trim().is_empty() {
            self.text(if editor.profile.is_some() {
                tr!("new_connection")
            } else {
                tr!("new_group")
            })
        } else {
            label
        };
        let target = self.library_documents(destination);
        let mut detached = Vec::new();
        let mut hops = editor.chain().and_then(|chain| chain.saved.clone());
        if let Some(hops) = &mut hops {
            hops.retain(|hop| {
                let available = target
                    .iter()
                    .any(|doc| matches!(doc, Document::Profile { id, .. } if id == hop));
                if !available {
                    detached.push(
                        self.move_reference_label(&label, self.jump_name(editor.library, *hop)),
                    );
                }
                available
            });
        }
        let mut startup = editor.connection.startup_snippet;
        if startup.is_some_and(|snippet| {
            !target
                .iter()
                .any(|doc| matches!(doc, Document::Snippet { id, .. } if *id == snippet))
        }) {
            startup = None;
            detached.push(self.move_reference_label(&label, self.text(tr!("startup_snippet"))));
        }
        let mut identity = editor
            .group
            .as_ref()
            .and_then(|fields| fields.settings.identity);
        if identity.is_some_and(|id| {
            matches!(destination, Library::Team(..))
                || self
                    .keychain
                    .read(cx)
                    .identity_in_scope(destination.personal_connection(), id)
                    .is_none()
        }) {
            identity = None;
            detached.push(self.move_reference_label(&label, self.text(tr!("identity_field"))));
        }
        let mut parent = editor
            .profile
            .as_ref()
            .and_then(|profile| profile.group_id)
            .or_else(|| editor.group.as_ref().and_then(|group| group.parent));
        if parent.is_some_and(|parent| !self.groups(destination).any(|(id, _)| id == parent)) {
            parent = None;
            detached.push(self.move_reference_label(&label, self.text(tr!("groups"))));
        }
        self.confirm_storage_changes(detached, false, window, cx, move |hosts, window, cx| {
            if hosts.storage_busy() || !hosts.cloud.can_write(destination) {
                return;
            }
            let Some(editor) = hosts
                .editor
                .as_mut()
                .filter(|editor| editor.draft == draft && editor.original.is_none())
            else {
                return;
            };
            editor.library = destination;
            editor.connection.startup_snippet = startup;
            if let Some(profile) = &mut editor.profile {
                profile.chain.saved = hops;
                if profile.group_id != parent {
                    profile.group_id = parent;
                    profile.group_picker.set_display(String::new(), window, cx);
                    if parent.is_none() {
                        profile.resume_host_username(window, cx);
                    }
                }
            } else if let Some(group) = &mut editor.group {
                group.chain.saved = hops;
                group.settings.identity = identity;
                group.parent = parent;
            }
            hosts.rebind_draft_credentials(window, cx);
            hosts.schedule_editor_save(cx);
        });
    }

    pub(super) fn confirm_storage_changes(
        &mut self,
        detached: Vec<String>,
        warn_shared_credentials: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if detached.is_empty() && !warn_shared_credentials {
            apply(self, window, cx);
            return;
        }
        let title = if warn_shared_credentials {
            self.text(tr!("storage_move_team_credentials_title"))
        } else {
            self.text(tr!("storage_move_unlink_title"))
        };
        let description = if warn_shared_credentials {
            self.text(if detached.is_empty() {
                tr!("storage_move_team_credentials_description")
            } else {
                tr!("storage_move_team_credentials_unlink_description")
            })
        } else {
            self.text(tr!("storage_move_unlink_description"))
        };
        let scroll = gpui::ScrollHandle::new();
        let detached = std::rc::Rc::new(detached);
        confirm_action_with_detail(
            window,
            cx,
            self.messages.clone(),
            Confirmation {
                title,
                description,
                action_id: "confirm-storage-move",
                destructive: true,
                action_label: self.text(if detached.is_empty() {
                    tr!("storage_move_team_credentials_action")
                } else {
                    tr!("storage_move_unlink_action")
                }),
                enabled: true,
            },
            move || {
                (!detached.is_empty()).then(|| {
                    ui::vertical_scroll(div().id("storage-move-unlinked-records"), &scroll)
                        .max_h(px(176.))
                        .child(
                            ui::section_surface()
                                .gap_2()
                                .children(detached.iter().cloned()),
                        )
                        .into_any_element()
                })
            },
            apply,
        );
    }

    pub(super) fn prepare_move_references(
        &self,
        source: Library,
        destination: Library,
        transfer: &mut StorageMove,
        detached_proxies: &[EntityKey],
        cx: &App,
    ) -> MoveReferences {
        let mut detached = Vec::new();
        let mut inherited = Vec::new();
        let mut relinks = Vec::new();
        let groups: HashSet<_> = transfer
            .items()
            .map(|item| item.source.key())
            .filter(|key| key.kind == EntityKind::Group)
            .map(|key| key.id)
            .collect();
        let keychain = self.keychain.read(cx);
        let target_personal = destination.personal_connection();
        let target_documents = self.library_documents(destination);
        let mut detached_inherited = Vec::new();

        for item in transfer.items_mut() {
            let label = self.document_summary(&item.destination);
            let defaults = self.profile_group_defaults(source, &item.destination);
            let key = item.source.key();
            let detached_parent = item.destination.parent_group().filter(|parent| {
                !groups.contains(parent)
                    && !target_documents
                        .iter()
                        .any(|doc| matches!(doc, Document::Group { id, .. } if id == parent))
            });
            if let Some(parent) = detached_parent {
                let group = self
                    .groups(source)
                    .find(|(id, _)| *id == parent)
                    .map(|(_, name)| name.to_owned())
                    .unwrap_or_else(|| self.text(tr!("groups")));
                detached.push(self.move_reference_label(&label, group));
            }
            let mut inherited_identity = None;
            match &mut item.destination {
                Document::Group { settings, .. } => {
                    if let Some(parent) = detached_parent {
                        let mut defaults = self.group_defaults(source, Some(parent));
                        if settings.proxy.is_none()
                            && defaults
                                .proxy
                                .as_ref()
                                .is_some_and(|proxy| proxy.requires_authentication)
                        {
                            defaults.proxy = None;
                            detached
                                .push(self.move_reference_label(&label, self.text(tr!("proxy"))));
                        }
                        settings.inherit(&defaults);
                    }
                    if settings
                        .proxy
                        .as_ref()
                        .is_some_and(|proxy| proxy.requires_authentication)
                    {
                        settings.proxy = None;
                        detached.push(self.move_reference_label(&label, self.text(tr!("proxy"))));
                    }
                    if let Some(id) = settings.identity
                        && (matches!(destination, Library::Team(..))
                            || keychain.identity_in_scope(target_personal, id).is_none())
                    {
                        settings.identity = None;
                        detached.push(
                            self.move_reference_label(&label, self.text(tr!("identity_field"))),
                        );
                    }
                }
                Document::Profile {
                    port,
                    backspace,
                    terminal,
                    jump_hosts,
                    proxy,
                    username,
                    prefer_group_credentials,
                    ..
                } => {
                    if detached_proxies.contains(&key)
                        && let Some(proxy) = proxy
                    {
                        proxy.requires_authentication = false;
                        detached.push(self.move_reference_label(
                            &label,
                            self.text(tr!("remove_proxy_authentication")),
                        ));
                    }
                    if detached_parent.is_some() {
                        *port = port.or(defaults.port);
                        *backspace = backspace.or(defaults.backspace);
                        terminal.inherit_group_defaults(&defaults);
                        if proxy.is_none()
                            && let Some(inherited) = defaults.proxy
                        {
                            if inherited.requires_authentication {
                                detached.push(
                                    self.move_reference_label(&label, self.text(tr!("proxy"))),
                                );
                            } else {
                                *proxy = Some(inherited);
                            }
                        }
                        if jump_hosts.is_none() {
                            *jump_hosts = defaults.jump_hosts.as_deref().map(|hops| {
                                super::host_chain::effective_jump_hosts(
                                    None,
                                    Some(hops),
                                    Some(key.id),
                                )
                                .to_vec()
                            });
                        }
                        if let Some(id) = defaults
                            .identity
                            .filter(|_| username.is_empty() || *prefer_group_credentials)
                        {
                            if let Some(identity) =
                                self.inherited_identity(destination, Some(id), "", cx)
                            {
                                username.clone_from(&identity.username);
                                inherited_identity = Some(id);
                            } else {
                                detached.push(self.move_reference_label(
                                    &label,
                                    self.text(tr!("identity_field")),
                                ));
                            }
                        }
                        *prefer_group_credentials = false;
                    }
                }
                _ => {}
            }
            if let Some(startup) = item.destination.startup_snippet_mut()
                && startup.is_some_and(|id| {
                    !target_documents.iter().any(|doc| {
                    matches!(doc, Document::Snippet { id: snippet, .. } if *snippet == id)
                })
                })
            {
                *startup = None;
                detached.push(self.move_reference_label(&label, self.text(tr!("startup_snippet"))));
            }

            if let Some(identity) = inherited_identity {
                detached_inherited.push((key, identity));
            }
        }

        let projected_groups = Self::move_destination_groups(target_documents, transfer);
        for item in transfer.items_mut() {
            let label = self.document_summary(&item.destination);
            let defaults = alumnus_sync_protocol::inherited_group_settings(
                &projected_groups,
                item.destination.parent_group(),
            );
            if let Document::Profile {
                prefer_group_credentials,
                ..
            } = &mut item.destination
                && *prefer_group_credentials
                && self
                    .inherited_identity(destination, defaults.identity, "", cx)
                    .is_none()
            {
                *prefer_group_credentials = false;
            }
            let inherited_identity = detached_inherited
                .iter()
                .find_map(|(key, id)| (*key == item.source.key()).then_some(*id));
            let old_target = self.effective_profile_target(source, &item.source);
            if let Some((id, target)) = alumnus_client_core::credentials::profile_target_in(
                &item.destination,
                &projected_groups,
            ) && let Some(to) = self.association(destination, id, &target)
            {
                if let Some(identity) = inherited_identity {
                    inherited.push(InheritedIdentityLink {
                        identity,
                        link: IdentityLink {
                            association: to.clone(),
                            label: label.clone(),
                            fingerprint: None,
                        },
                    });
                }
                if let Some((old_id, previous)) = old_target
                    && let Some(from) = self.association(source, old_id, &previous)
                {
                    let compatible =
                        self.association(source, old_id, &target).as_ref() == Some(&from);
                    relinks.push(MovingIdentityLink {
                        from,
                        requires_pin: !compatible,
                        to: (inherited_identity.is_none()
                            && (compatible
                                || alumnus_client_core::store::canonical_host(&previous.host)
                                    == alumnus_client_core::store::canonical_host(&target.host)
                                    && previous.username == target.username))
                            .then_some(to),
                        label,
                    });
                }
            }
        }

        let removed_hops = transfer.rebind_jump_hosts(target_documents);
        for (key, hop) in removed_hops {
            if let Some(item) = transfer.items().find(|item| item.source.key() == key) {
                detached.push(self.move_reference_label(
                    &self.document_summary(&item.source),
                    self.jump_name(source, hop),
                ));
            }
        }
        for (before, _) in transfer.detach_source_host_links(self.library_documents(source)) {
            let reason = match before {
                Document::ForwardingRule { .. } => tr!("forwarding_ssh_host"),
                Document::Snippet { .. } => tr!("snippet_targets"),
                _ => tr!("host_chaining"),
            };
            detached
                .push(self.move_reference_label(&self.document_summary(before), self.text(reason)));
        }
        let (identities, removed) =
            keychain.plan_identity_relinks(&relinks, &inherited, destination.connection());
        detached.extend(
            removed
                .into_iter()
                .map(|(host, identity)| self.move_reference_label(&host, identity)),
        );
        detached.sort_unstable();
        detached.dedup();
        MoveReferences {
            detached,
            identities,
        }
    }

    pub(super) fn move_destination_groups(
        destination: &[Document],
        transfer: &StorageMove,
    ) -> Vec<Document> {
        let mut groups = destination
            .iter()
            .filter(|record| matches!(record, Document::Group { .. }))
            .cloned()
            .collect::<Vec<_>>();
        for item in transfer.items() {
            if let Document::Group {
                name,
                parent_id,
                settings,
                ..
            } = &item.destination
            {
                // The transfer rewrites parent IDs at commit time. Its drafts still refer to source IDs.
                let id = item.source.key().id;
                groups.retain(|group| group.key().id != id);
                groups.push(Document::Group {
                    id,
                    name: name.clone(),
                    parent_id: *parent_id,
                    settings: settings.clone(),
                });
            }
        }
        groups
    }

    fn move_reference_label(&self, record: &str, reference: String) -> String {
        self.text(tr!(
            "storage_move_reference_label",
            record = crate::ui::visible_text(record, false),
            reference = crate::ui::visible_text(&reference, false)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alumnus_client_core::{credentials::profile_target_in, replica::RecordMove};
    use alumnus_sync_protocol::GroupSettings;

    #[test]
    fn moving_members_use_the_groups_draft_port() {
        let id = Uuid::new_v4();
        let group = |port| Document::Group {
            id,
            name: "Operations".into(),
            parent_id: None,
            settings: GroupSettings {
                port: Some(port),
                ..Default::default()
            },
        };
        let old = group(22);
        let transfer = StorageMove::record(
            RecordMove {
                source: old.clone(),
                destination: group(2222),
            },
            None,
        );
        let member: Document = serde_json::from_value(serde_json::json!({
            "kind": "profile", "id": Uuid::new_v4(), "name": "Server", "host": "server.test",
            "username": "alice", "group_id": id
        }))
        .unwrap();
        let projected = Hosts::move_destination_groups(std::slice::from_ref(&old), &transfer);
        let (_, source) = profile_target_in(&member, &[old]).unwrap();
        let (_, destination) = profile_target_in(&member, &projected).unwrap();
        assert_eq!(source.port, 22);
        assert_eq!(destination.port, 2222);
    }
}
