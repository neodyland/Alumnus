use super::*;
use crate::host_import::{Changes, Mode, Update, reconcile};
use crate::store::StoreError;

#[tokio::test]
async fn moving_a_host_unlinks_confirmed_references_and_rebinds_its_identity() {
    use crate::private_vault::{Credential, Identity, IdentityLink, PrivateVault};
    use alumnus_sync_protocol::{Forwarding, ForwardingMode};

    let [
        host,
        replacement,
        available_hop,
        absent_hop,
        rule,
        snippet,
        identity,
    ] = std::array::from_fn(|_| Uuid::new_v4());
    let profile = |id| {
        let Some(mut document) = profile(id, Uuid::nil()).into_document() else {
            unreachable!()
        };
        document.set_parent_group(None);
        document
    };
    let available = profile(available_hop);
    let (store, replica) = storage_replica(vec![Change {
        revision: 1,
        mutation: Mutation::put(available.clone()),
    }])
    .await;
    let source = profile(host);
    let mut destination = profile(replacement);
    if let Document::Profile { jump_hosts, .. } = &mut destination {
        *jump_hosts = Some(vec![available_hop, absent_hop]);
    }
    let forwarding = Document::ForwardingRule {
        id: rule,
        name: "Local forwarding".into(),
        ssh_host: Some(host),
        forwarding: Forwarding {
            mode: ForwardingMode::Dynamic,
            listen: "127.0.0.1:1080".parse().unwrap(),
            destination: None,
        },
    };
    let snippet = Document::Snippet {
        id: snippet,
        name: "Health check".into(),
        script: "uptime".into(),
        inputs: Vec::new(),
        package_id: None,
        targets: vec![host],
    };
    for document in [&source, &forwarding, &snippet] {
        store.save_local(document).await.unwrap();
    }
    let mut transfer = StorageMove::record(
        RecordMove {
            source: source.clone(),
            destination,
        },
        None,
    );
    assert_eq!(
        transfer.rebind_jump_hosts(&[available]),
        vec![(source.key(), absent_hop)]
    );
    assert_eq!(
        transfer
            .detach_source_host_links(&store.local_documents().await.unwrap())
            .len(),
        2
    );

    let private = PrivateVault::local(store.clone()).with_ephemeral_keyring_key(Some([42; 32]));
    let mut identity_value = Identity {
        label: "Test Identity".into(),
        username: "developer".into(),
        password: Some(zeroize::Zeroizing::new("secret".into())),
        key: None,
        links: vec![IdentityLink {
            association: "old-host-link".into(),
            label: "Example".into(),
            fingerprint: None,
        }],
    };
    let previous = private
        .save(
            identity,
            &Credential::Identity(identity_value.clone()),
            None,
        )
        .await
        .unwrap();
    identity_value.links[0].association = "new-host-link".into();
    transfer.set_identity_link_edits(vec![
        private
            .prepare_identity_link_edit(previous, identity_value.clone())
            .await
            .unwrap(),
    ]);
    transfer
        .rebind_identity_link_associations(
            &[("new-host-link".into(), "final-host-link".into())].into(),
        )
        .await
        .unwrap();
    identity_value.links[0].association = "final-host-link".into();
    let result = replica
        .move_records(MoveDestination::Cloud, transfer)
        .await
        .unwrap();
    assert!(
        matches!(&result.documents[..], [Document::Profile { jump_hosts: Some(hops), .. }] if hops == &[available_hop])
    );
    let local = store.local_documents().await.unwrap();
    assert!(
        local
            .iter()
            .any(|doc| matches!(doc, Document::ForwardingRule { ssh_host: None, .. }))
    );
    assert!(
        local
            .iter()
            .any(|doc| matches!(doc, Document::Snippet { targets, .. } if targets.is_empty()))
    );
    assert!(!local.iter().any(|doc| doc.key() == source.key()));
    assert!(
        matches!(&private.records().await.unwrap()[0].value, Credential::Identity(saved) if saved == &identity_value)
    );
}

fn added(documents: &[Document]) -> Changes {
    Changes {
        added: documents.to_vec(),
        ..Default::default()
    }
}

#[tokio::test]
pub(super) async fn host_import_keeps_batches_atomic_in_local_storage_and_the_replica() {
    let (store, replica) = storage_replica(Vec::new()).await;
    let group_id = Uuid::new_v4();
    let Some(parent) = group(group_id, "Imported").into_document() else {
        unreachable!();
    };
    let Some(host) = profile(Uuid::new_v4(), group_id).into_document() else {
        unreachable!();
    };
    let original = vec![parent.clone(), host];
    store.import_local_hosts(&added(&original)).await.unwrap();
    replica.import_hosts(added(&original)).await.unwrap();
    assert!(replica.has_pending_changes().await.unwrap());

    let Some(new_group) = group(Uuid::new_v4(), "New").into_document() else {
        unreachable!();
    };
    let conflicting = added(&[new_group, parent]);
    assert!(matches!(
        store.import_local_hosts(&conflicting).await,
        Err(StoreError::HostsChanged)
    ));
    assert!(matches!(
        replica.import_hosts(conflicting).await,
        Err(Error::Conflict)
    ));
    for documents in [
        store.local_documents().await.unwrap(),
        replica.documents().await.unwrap(),
    ] {
        assert_eq!(documents.len(), original.len());
        assert!(original.iter().all(|document| documents.contains(document)));
    }
}

#[tokio::test]
async fn import_rechecks_reused_groups_before_writing_hosts() {
    let parent = group(Uuid::new_v4(), "Prod").into_document().unwrap();
    let mut child = group(Uuid::new_v4(), "Web").into_document().unwrap();
    child.set_parent_group(Some(parent.key().id));
    let other = group(Uuid::new_v4(), "Unrelated").into_document().unwrap();
    let existing = [parent, child, other];
    let imported_parent = group(Uuid::new_v4(), "Prod").into_document().unwrap();
    let mut imported_child = group(Uuid::new_v4(), "Web").into_document().unwrap();
    imported_child.set_parent_group(Some(imported_parent.key().id));
    let mut host = profile(Uuid::new_v4(), imported_child.key().id)
        .into_document()
        .unwrap();
    if let Document::Profile { port, .. } = &mut host {
        *port = None;
    }
    let imported = [imported_parent, imported_child, host];
    let changes = reconcile(&imported, &existing, Mode::Replace).changes;
    assert_eq!(changes.added.len(), 1);
    assert_eq!(changes.added[0].parent_group(), Some(existing[1].key().id));

    for index in 0..existing.len() {
        let (store, replica) = storage_replica(Vec::new()).await;
        store.import_local_hosts(&added(&existing)).await.unwrap();
        replica.import_hosts(added(&existing)).await.unwrap();
        let mut changed = existing[index].clone();
        if let Document::Group { settings, .. } = &mut changed {
            settings.port = Some(2222);
        }
        store.save_local(&changed).await.unwrap();
        replica.edit(Mutation::put(changed)).await.unwrap();
        let local = store.import_local_hosts(&changes).await;
        let synced = replica.import_hosts(changes.clone()).await;
        if index == 2 {
            assert!(local.unwrap().contains(&changes.added[0]));
            assert!(synced.unwrap().0.contains(&changes.added[0]));
        } else {
            assert!(matches!(local, Err(StoreError::HostsChanged)));
            assert!(matches!(synced, Err(Error::Conflict)));
            assert_eq!(store.local_documents().await.unwrap().len(), existing.len());
            assert_eq!(replica.documents().await.unwrap().len(), existing.len());
        }
    }
}

#[tokio::test]
pub(super) async fn host_import_updates_unchanged_records_and_rejects_changed_ones() {
    let (store, replica) = storage_replica(Vec::new()).await;
    let group_id = Uuid::new_v4();
    let Some(parent) = group(group_id, "Imported").into_document() else {
        unreachable!();
    };
    let Some(host) = profile(Uuid::new_v4(), group_id).into_document() else {
        unreachable!();
    };
    let original = [parent, host.clone()];
    store.import_local_hosts(&added(&original)).await.unwrap();
    replica.import_hosts(added(&original)).await.unwrap();

    let mut renamed = host.clone();
    if let Document::Profile { name, .. } = &mut renamed {
        *name = "Renamed".into();
    }
    let Some(child) = profile(Uuid::new_v4(), group_id).into_document() else {
        unreachable!();
    };
    let changes = Changes {
        added: vec![child.clone()],
        updated: vec![Update {
            expected: host.clone(),
            document: renamed.clone(),
        }],
        ..Default::default()
    };
    let stored = store.import_local_hosts(&changes).await.unwrap();
    let (synced, _) = replica.import_hosts(changes.clone()).await.unwrap();
    for documents in [stored, synced] {
        assert_eq!(documents.len(), 3);
        assert!(documents.contains(&renamed));
        assert!(documents.contains(&child));
        assert!(!documents.contains(&host));
    }

    let stale = Changes {
        added: vec![
            profile(Uuid::new_v4(), group_id)
                .into_document()
                .unwrap_or_else(|| unreachable!()),
        ],
        updated: vec![Update {
            expected: host,
            document: renamed.clone(),
        }],
        ..Default::default()
    };
    assert!(matches!(
        store.import_local_hosts(&stale).await,
        Err(StoreError::HostsChanged)
    ));
    assert!(matches!(
        replica.import_hosts(stale).await,
        Err(Error::Conflict)
    ));
    for documents in [
        store.local_documents().await.unwrap(),
        replica.documents().await.unwrap(),
    ] {
        assert_eq!(documents.len(), 3);
        assert!(documents.contains(&renamed));
    }
}

#[tokio::test]
pub(super) async fn moving_a_snippet_checks_the_package_and_the_current_draft() {
    let (_, replica) = storage_replica(Vec::new()).await;
    let package = Document::SnippetPackage {
        id: Uuid::new_v4(),
        name: "Utilities".into(),
    };
    let original = Document::Snippet {
        id: Uuid::new_v4(),
        name: "Print status".into(),
        script: "echo ready".into(),
        inputs: Vec::new(),
        package_id: None,
        targets: Vec::new(),
    };
    replica.edit(Mutation::put(original.clone())).await.unwrap();
    let mut moved = original.clone();
    let Document::Snippet { package_id, .. } = &mut moved else {
        unreachable!()
    };
    *package_id = Some(package.key().id);
    assert!(matches!(
        replica
            .edit_membership_from(moved.clone(), original.clone())
            .await,
        Err(Error::MissingPackage)
    ));

    replica.edit(Mutation::put(package)).await.unwrap();
    replica
        .edit_membership_from(moved.clone(), original.clone())
        .await
        .unwrap();
    let mut edited = moved.clone();
    let Document::Snippet { script, .. } = &mut edited else {
        unreachable!()
    };
    *script = "echo updated".into();
    replica.edit(Mutation::put(edited.clone())).await.unwrap();
    assert!(matches!(
        replica.edit_membership_from(original, moved).await,
        Err(Error::Conflict)
    ));
    assert!(replica.documents().await.unwrap().contains(&edited));
}

#[tokio::test]
pub(super) async fn personal_copy_remaps_jump_hosts_and_keeps_local_records_on_failure() {
    use crate::credentials::{profile_id, profile_target};
    use crate::private_vault::{Credential, Identity, IdentityLink, PrivateVault};
    use zeroize::Zeroizing;

    let (store, replica) = storage_replica(Vec::new()).await;
    let scope = "personal-vault-copy-test";
    let keyring = crate::private_vault::PrivateVault::personal(
        scope.into(),
        std::sync::Arc::new(replica.credentials()),
    )
    .with_ephemeral_keyring_key(Some([7; 32]));
    let replica = replica.with_private_vault(scope.into(), keyring.clone());
    let group_id = Uuid::new_v4();
    let Some(mut jump) = profile(Uuid::new_v4(), group_id).into_document() else {
        unreachable!();
    };
    let Some(mut host) = profile(Uuid::new_v4(), group_id).into_document() else {
        unreachable!();
    };
    let jump_key = jump.key();
    let Document::Profile {
        name,
        group_id,
        username,
        ..
    } = &mut jump
    else {
        unreachable!();
    };
    *name = "Jump".into();
    *group_id = None;
    username.clear();
    let Document::Profile {
        group_id,
        jump_hosts,
        ..
    } = &mut host
    else {
        unreachable!();
    };
    *group_id = None;
    *jump_hosts = Some(vec![jump_key.id]);
    store.save_local(&jump).await.unwrap();
    store.save_local(&host).await.unwrap();
    let (host_id, target) = profile_target(&host).unwrap();
    let identity = Identity {
        label: "SSH identity".into(),
        username: target.username.clone(),
        password: Some(Zeroizing::new("fixture-password".into())),
        key: None,
        links: vec![IdentityLink {
            association: profile_id("local", host_id, &target),
            label: "Example".into(),
            fingerprint: Some("SHA256:fixture".into()),
        }],
    };
    let local_vault = PrivateVault::local(store.clone()).with_ephemeral_keyring_key(Some([6; 32]));
    let identity_id = Uuid::new_v4();
    let old = local_vault
        .save(
            identity_id,
            &Credential::Identity(Identity {
                key: Some(Uuid::new_v4()),
                ..identity.clone()
            }),
            None,
        )
        .await
        .unwrap();

    assert!(matches!(
        replica.copy_local([host.key()].into(), &local_vault).await,
        Err(CopyError::Replica(Error::MissingRecord))
    ));
    assert!(replica.documents().await.unwrap().is_empty());
    assert!(keyring.records().await.unwrap().is_empty());

    local_vault
        .save(
            identity_id,
            &Credential::Identity(identity.clone()),
            Some(old),
        )
        .await
        .unwrap();
    replica
        .copy_local([host.key()].into(), &local_vault)
        .await
        .unwrap();
    let copies = replica.documents().await.unwrap();
    let new_jump = copies
        .iter()
        .find(|document| matches!(document, Document::Profile { name, .. } if name == "Jump"))
        .unwrap()
        .key();
    assert_ne!(new_jump, jump_key);
    let copied_host = copies
        .iter()
        .find(|document| {
            matches!(document, Document::Profile { id, jump_hosts, .. }
            if *id != host.key().id && jump_hosts.as_deref() == Some(&[new_jump.id][..]))
        })
        .unwrap();
    let mut credentials = keyring.records().await.unwrap();
    assert_eq!(credentials.len(), 1);
    let Credential::Identity(copied) = credentials.remove(0).value else {
        panic!("The copied host has no linked identity");
    };
    assert_eq!(copied.password.as_deref(), identity.password.as_deref());
    assert!(
        copied.links
            == [IdentityLink {
                association: profile_id(scope, copied_host.key().id, &target),
                ..identity.links[0].clone()
            }]
    );
    assert_eq!(store.local_documents().await.unwrap().len(), 2);
    assert!(local_vault.records().await.unwrap()[0].value == Credential::Identity(identity));
}

#[tokio::test]
pub(super) async fn moving_a_host_keeps_one_visible_copy_and_queues_cloud_removal() {
    let (store, replica) = storage_replica(vec![]).await;
    let group_id = Uuid::new_v4();
    let local_group = Document::Group {
        id: group_id,
        name: "Local servers".into(),
        parent_id: None,
        settings: Default::default(),
    };
    let Some(local) = profile(Uuid::new_v4(), group_id).into_document() else {
        unreachable!()
    };
    store.save_local(&local_group).await.unwrap();
    store.save_local(&local).await.unwrap();
    let Some(cloud) = profile(Uuid::new_v4(), group_id).into_document() else {
        unreachable!()
    };
    let moved = replica
        .move_storage(
            MoveDestination::Cloud,
            RecordMove {
                source: local,
                destination: cloud,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(moved.local, std::slice::from_ref(&local_group));
    assert_eq!(moved.cloud, std::slice::from_ref(&moved.document));
    assert!(matches!(
        moved.document,
        Document::Profile { group_id: None, .. }
    ));

    let submitted = replica
        .update(|state| Ok(state.next_operation()))
        .await
        .unwrap()
        .unwrap();
    replica
        .update(|state| {
            state.acknowledge(
                &submitted,
                Change {
                    revision: 1,
                    mutation: submitted.mutation.clone(),
                },
            );
            Ok(())
        })
        .await
        .unwrap();

    let Some(back) = profile(Uuid::new_v4(), group_id).into_document() else {
        unreachable!()
    };
    let moved_back = replica
        .move_storage(
            MoveDestination::Local,
            RecordMove {
                source: moved.document.clone(),
                destination: back.clone(),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(moved_back.document, back);
    assert!(moved_back.local.contains(&local_group));
    assert!(moved_back.local.contains(&back));
    assert_eq!(moved_back.local.len(), 2);
    assert!(moved_back.cloud.is_empty());
    let delete = replica
        .update(|state| Ok(state.next_operation()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        delete.mutation,
        Mutation::Delete {
            key: moved.document.key()
        }
    );
    assert_eq!(delete.base_revision, Some(1));
}

#[tokio::test]
pub(super) async fn moving_a_parent_group_rebinds_nested_groups_and_hosts() {
    let (store, replica) = storage_replica(Vec::new()).await;
    let root = Uuid::new_v4();
    let nested = Uuid::new_v4();
    let Some(parent) = group(root, "Parent").into_document() else {
        unreachable!()
    };
    let Some(mut child) = group(nested, "Child").into_document() else {
        unreachable!()
    };
    child.set_parent_group(Some(root));
    let Some(host) = profile(Uuid::new_v4(), nested).into_document() else {
        unreachable!()
    };
    for document in [&parent, &child, &host] {
        store.save_local(document).await.unwrap();
    }
    let new_root = Uuid::new_v4();
    let new_child = Uuid::new_v4();
    let Some(parent_copy) = group(new_root, "Parent").into_document() else {
        unreachable!()
    };
    let Some(child_copy) = group(new_child, "Child").into_document() else {
        unreachable!()
    };
    let Some(host_copy) = profile(Uuid::new_v4(), nested).into_document() else {
        unreachable!()
    };
    let host_key = host_copy.key();
    let moved = replica
        .move_storage(
            MoveDestination::Cloud,
            RecordMove {
                source: parent,
                destination: parent_copy,
            },
            Some(vec![
                RecordMove {
                    source: host,
                    destination: host_copy,
                },
                RecordMove {
                    source: child,
                    destination: child_copy,
                },
            ]),
        )
        .await
        .unwrap();
    assert!(moved.local.is_empty());
    assert_eq!(
        moved
            .cloud
            .iter()
            .find(|record| record.key().id == new_child)
            .unwrap()
            .parent_group(),
        Some(new_root)
    );
    assert_eq!(
        moved
            .cloud
            .iter()
            .find(|record| record.key() == host_key)
            .unwrap()
            .parent_group(),
        Some(new_child)
    );
}

#[tokio::test]
pub(super) async fn moving_selected_hosts_commits_the_batch_only_if_every_source_matches() {
    let (store, replica) = storage_replica(vec![]).await;
    let group_id = Uuid::new_v4();
    let Some(group) = group(group_id, "Servers").into_document() else {
        unreachable!();
    };
    let first = between(
        profile(Uuid::new_v4(), group_id),
        profile(Uuid::new_v4(), group_id),
    );
    let mut second = between(
        profile(Uuid::new_v4(), group_id),
        profile(Uuid::new_v4(), group_id),
    );
    for document in [&group, &first.source, &second.source] {
        store.save_local(document).await.unwrap();
    }
    let current = second.source.clone();
    let Document::Profile { name, .. } = &mut second.source else {
        unreachable!();
    };
    *name = "Stale name".into();
    let batch = |second_source| {
        StorageMove::hosts(vec![
            RecordMove {
                source: first.source.clone(),
                destination: first.destination.clone(),
            },
            RecordMove {
                source: second_source,
                destination: second.destination.clone(),
            },
        ])
    };

    let outcome = replica
        .move_records(MoveDestination::Cloud, batch(second.source.clone()))
        .await;
    assert!(matches!(outcome, Err(Error::Conflict)));
    assert!(replica.documents().await.unwrap().is_empty());
    let before = store.local_documents().await.unwrap();
    assert!(before.contains(&first.source));
    assert!(before.contains(&current));
    assert_eq!(before.len(), 3);

    let outcome = replica
        .move_records(MoveDestination::Cloud, batch(current))
        .await
        .unwrap();
    assert_eq!(store.local_documents().await.unwrap(), vec![group]);
    assert_eq!(replica.documents().await.unwrap(), outcome.documents);
    assert_eq!(outcome.documents.len(), 2);
    assert!(
        outcome
            .documents
            .iter()
            .all(|document| matches!(document, Document::Profile { group_id: None, .. }))
    );
}

#[tokio::test]
pub(super) async fn moving_a_snippet_retains_available_targets_and_unlinks_source_startup() {
    let (store, replica) = storage_replica(vec![]).await;
    let available = Uuid::new_v4();
    let local_only = Uuid::new_v4();
    let id = Uuid::new_v4();
    replica
        .edit(Mutation::put(startup_profile(available, None)))
        .await
        .unwrap();
    store
        .save_local(&startup_profile(local_only, Some(id)))
        .await
        .unwrap();
    let snippet = Document::Snippet {
        id,
        name: "Check status".into(),
        script: "echo ready".into(),
        inputs: Vec::new(),
        package_id: None,
        targets: vec![local_only, available],
    };
    store.save_local(&snippet).await.unwrap();
    let new_id = Uuid::new_v4();
    let moved = |targets| Document::Snippet {
        id: new_id,
        name: "Check status".into(),
        script: "echo ready".into(),
        inputs: Vec::new(),
        package_id: None,
        targets,
    };
    let blocked = replica
        .move_storage(
            MoveDestination::Cloud,
            RecordMove {
                source: snippet.clone(),
                destination: moved(vec![local_only, available]),
            },
            None,
        )
        .await;
    assert!(matches!(blocked, Err(Error::Conflict)));
    assert!(store.local_documents().await.unwrap().contains(&snippet));
    assert!(
        !replica
            .documents()
            .await
            .unwrap()
            .iter()
            .any(|doc| doc.key().id == new_id)
    );

    let mut destination = moved(vec![local_only, available]);
    let cloud = replica.documents().await.unwrap();
    assert!(StorageMove::retain_snippet_links(&mut destination, |key| {
        cloud.iter().any(|document| document.key() == key)
    }));
    let result = replica
        .move_storage(
            MoveDestination::Cloud,
            RecordMove {
                source: snippet,
                destination,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(result.document, moved(vec![available]));
    assert_eq!(result.local, [startup_profile(local_only, None)]);
    assert!(result.cloud.contains(&result.document));
}

#[tokio::test]
pub(super) async fn moving_a_package_only_detaches_source_members_and_moving_all_rebinds_them() {
    for include_members in [false, true] {
        let (store, replica) = storage_replica(vec![]).await;
        let old_id = Uuid::new_v4();
        let new_id = Uuid::new_v4();
        let package = |id| Document::SnippetPackage {
            id,
            name: "Utilities".into(),
        };
        let source_id = Uuid::new_v4();
        let destination_id = Uuid::new_v4();
        let snippet = |id, package_id| Document::Snippet {
            id,
            package_id,
            name: "Check status".into(),
            script: "echo ready".into(),
            inputs: Vec::new(),
            targets: Vec::new(),
        };
        let host_id = Uuid::new_v4();
        let member = snippet(source_id, Some(old_id));
        for doc in [
            package(old_id),
            member.clone(),
            startup_profile(host_id, Some(source_id)),
        ] {
            replica.edit(Mutation::put(doc)).await.unwrap();
        }
        let members = include_members.then(|| {
            vec![RecordMove {
                source: member,
                destination: snippet(destination_id, Some(old_id)),
            }]
        });
        let result = replica
            .move_storage(
                MoveDestination::Local,
                RecordMove {
                    source: package(old_id),
                    destination: package(new_id),
                },
                members,
            )
            .await
            .unwrap();
        let local = store.local_documents().await.unwrap();
        let mut expected_local = vec![package(new_id)];
        let startup = if include_members {
            expected_local.push(snippet(destination_id, Some(new_id)));
            None
        } else {
            Some(source_id)
        };
        assert_eq!(local.len(), expected_local.len());
        assert!(expected_local.iter().all(|doc| local.contains(doc)));
        assert!(result.cloud.contains(&startup_profile(host_id, startup)));
        if include_members {
            assert_eq!(result.cloud.len(), 1);
        } else {
            assert_eq!(result.cloud.len(), 2);
            assert!(result.cloud.contains(&snippet(source_id, None)));
        }
    }
}

pub(super) fn startup_profile(id: Uuid, startup_snippet: Option<Uuid>) -> Document {
    let Some(mut document) = profile(id, Uuid::nil()).into_document() else {
        unreachable!()
    };
    document.set_parent_group(None);
    if let Document::Profile { terminal, .. } = &mut document {
        terminal.startup_snippet = startup_snippet;
    }
    document
}

#[tokio::test]
pub(super) async fn moving_selected_cloud_hosts_to_device_keeps_local_copies_and_queues_deletions()
{
    let group_id = Uuid::new_v4();
    let mutations = [
        profile(Uuid::new_v4(), group_id),
        profile(Uuid::new_v4(), group_id),
    ];
    let mut revisions: HashMap<_, _> = mutations
        .iter()
        .enumerate()
        .map(|(index, mutation)| (mutation.key(), index as i64 + 1))
        .collect();
    let (store, replica) = storage_replica(
        mutations
            .into_iter()
            .enumerate()
            .map(|(index, mutation)| Change {
                revision: index as i64 + 1,
                mutation,
            })
            .collect(),
    )
    .await;
    let sources = replica.documents().await.unwrap();
    let moves = sources
        .iter()
        .map(|source| {
            let mut destination = source.clone();
            let Document::Profile { id, .. } = &mut destination else {
                unreachable!()
            };
            *id = Uuid::new_v4();
            RecordMove {
                source: source.clone(),
                destination,
            }
        })
        .collect();
    let moved = replica
        .move_records(MoveDestination::Local, StorageMove::hosts(moves))
        .await
        .unwrap();

    let local = store.local_documents().await.unwrap();
    assert_eq!(local.len(), 2);
    assert!(moved.documents.iter().all(|record| local.contains(record)));
    assert!(replica.documents().await.unwrap().is_empty());
    for revision in 1..=2 {
        let submitted = replica
            .update(|state| Ok(state.next_operation()))
            .await
            .unwrap()
            .unwrap();
        let Mutation::Delete { key } = submitted.mutation else {
            panic!("Moving a cloud host must enqueue a deletion");
        };
        assert_eq!(
            submitted.base_revision,
            Some(revisions.remove(&key).unwrap())
        );
        replica
            .update(|state| {
                state.acknowledge(
                    &submitted,
                    Change {
                        revision: revision + 2,
                        mutation: submitted.mutation.clone(),
                    },
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
pub(super) async fn removing_cloud_hosts_rolls_back_if_a_selected_host_has_a_conflict() {
    let group_id = Uuid::new_v4();
    let (store, replica) = storage_replica(vec![]).await;
    let records = [
        profile(Uuid::new_v4(), group_id),
        profile(Uuid::new_v4(), group_id),
    ];
    replica
        .update(|state| {
            for mutation in records {
                let Mutation::Put { mut document } = mutation else {
                    unreachable!()
                };
                let Document::Profile { group_id, .. } = document.as_mut() else {
                    unreachable!()
                };
                *group_id = None;
                state.edit(Mutation::Put { document })?;
            }
            state.entries[1].draft.as_mut().unwrap().blocked = Some(SyncIssueKind::Conflict);
            Ok(())
        })
        .await
        .unwrap();
    let before = replica.documents().await.unwrap();
    assert!(matches!(
        replica.delete_hosts(&before).await,
        Err(Error::Conflict)
    ));
    assert_eq!(replica.documents().await.unwrap(), before);

    replica
        .update(|state| {
            state.entries[1].draft.as_mut().unwrap().blocked = None;
            Ok(())
        })
        .await
        .unwrap();
    store.save_local(&before[0]).await.unwrap();
    replica.delete_hosts(&before).await.unwrap();
    assert!(replica.documents().await.unwrap().is_empty());
    assert_eq!(
        store.local_documents().await.unwrap(),
        vec![before[0].clone()]
    );
}

#[tokio::test]
pub(super) async fn moving_a_group_with_hosts_keeps_their_membership_in_both_directions() {
    let (store, replica) = storage_replica(vec![]).await;
    let local_group = Uuid::new_v4();
    let cloud_group = Uuid::new_v4();
    let moved_group = Uuid::new_v4();
    let group_move = between(group(local_group, "Servers"), group(cloud_group, "Servers"));
    let host_move = between(
        profile(Uuid::new_v4(), local_group),
        profile(Uuid::new_v4(), local_group),
    );
    store.save_local(&group_move.source).await.unwrap();
    store.save_local(&host_move.source).await.unwrap();
    let moved = replica
        .move_storage(MoveDestination::Cloud, group_move, Some(vec![host_move]))
        .await
        .unwrap();
    assert!(moved.local.is_empty());
    assert_eq!(moved.cloud.len(), 2);
    let cloud_host = moved
        .cloud
        .iter()
        .find(|doc| doc.key().kind == EntityKind::Profile)
        .unwrap();
    assert!(
        matches!(cloud_host, Document::Profile { group_id: Some(id), .. } if *id == cloud_group)
    );
    let first = replica
        .update(|state| Ok(state.next_operation()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.mutation, group(cloud_group, "Servers"));

    let return_group = between(group(cloud_group, "Servers"), group(moved_group, "Servers"));
    let return_host = between(
        Mutation::put(cloud_host.clone()),
        profile(Uuid::new_v4(), cloud_group),
    );
    let moved = replica
        .move_storage(
            MoveDestination::Local,
            return_group,
            Some(vec![return_host]),
        )
        .await
        .unwrap();
    assert!(moved.cloud.is_empty());
    assert_eq!(moved.local.len(), 2);
    assert!(moved.local.iter().any(
        |doc| matches!(doc, Document::Profile { group_id: Some(id), .. } if *id == moved_group)
    ));
}

#[tokio::test]
pub(super) async fn moving_only_a_group_detaches_members_without_changing_their_ports() {
    let group = |id, name: &str| {
        Mutation::put(Document::Group {
            id,
            name: name.into(),
            parent_id: None,
            settings: alumnus_sync_protocol::GroupSettings {
                port: Some(2222),
                identity: Some(Uuid::nil()),
                ..Default::default()
            },
        })
    };
    let inherited_profile = |id, group| {
        let mut host = profile(id, group).into_document().unwrap();
        if let Document::Profile {
            port,
            prefer_group_credentials,
            ..
        } = &mut host
        {
            *port = None;
            *prefer_group_credentials = true;
        }
        host
    };
    let local_group = Uuid::new_v4();
    let cloud_group = Uuid::new_v4();
    let local_host_id = Uuid::new_v4();
    let cloud_host_id = Uuid::new_v4();
    let (store, replica) = storage_replica(vec![
        Change {
            revision: 1,
            mutation: group(cloud_group, "Cloud"),
        },
        Change {
            revision: 2,
            mutation: Mutation::put(inherited_profile(cloud_host_id, cloud_group)),
        },
    ])
    .await;
    let to_cloud = between(group(local_group, "Local"), group(Uuid::new_v4(), "Local"));
    let host = inherited_profile(local_host_id, local_group);
    store.save_local(&to_cloud.source).await.unwrap();
    store.save_local(&host).await.unwrap();
    let moved = replica
        .move_storage(MoveDestination::Cloud, to_cloud, None)
        .await
        .unwrap();
    assert!(
        matches!(&moved.local[..], [Document::Profile { id, group_id: None, port: Some(2222), prefer_group_credentials: false, .. }] if *id == local_host_id)
    );

    let to_local = between(group(cloud_group, "Cloud"), group(Uuid::new_v4(), "Cloud"));
    let moved = replica
        .move_storage(MoveDestination::Local, to_local, None)
        .await
        .unwrap();
    assert!(moved.cloud.iter().any(
        |doc| matches!(doc, Document::Profile { id, group_id: None, port: Some(2222), prefer_group_credentials: false, .. } if *id == cloud_host_id)
    ));
    assert!(replica.state().await.unwrap().entries.iter().any(|entry| {
        entry.draft.as_ref().is_some_and(|draft| {
            matches!(&draft.desired, Mutation::Put { document } if matches!(document.as_ref(), Document::Profile { id, group_id: None, .. } if *id == cloud_host_id))
        })
    }));
}

#[tokio::test]
pub(super) async fn moving_a_group_rolls_back_when_a_cloud_host_has_a_conflict() {
    let group_id = Uuid::new_v4();
    let host_id = Uuid::new_v4();
    let (store, replica) = storage_replica(vec![
        Change {
            revision: 1,
            mutation: group(group_id, "Servers"),
        },
        Change {
            revision: 2,
            mutation: profile(host_id, group_id),
        },
    ])
    .await;
    replica
        .update(|state| {
            let entry = state
                .entries
                .iter_mut()
                .find(|entry| entry.key.id == host_id)
                .unwrap();
            let mut draft = Draft::new(profile(host_id, group_id), Some(1));
            draft.blocked = Some(SyncIssueKind::Conflict);
            entry.draft = Some(draft);
            Ok(())
        })
        .await
        .unwrap();
    let original = replica.documents().await.unwrap();
    let group_move = between(group(group_id, "Servers"), group(Uuid::new_v4(), "Servers"));
    let host_move = between(
        profile(host_id, group_id),
        profile(Uuid::new_v4(), group_id),
    );
    let outcome = replica
        .move_storage(MoveDestination::Local, group_move, Some(vec![host_move]))
        .await;
    assert!(matches!(outcome, Err(Error::Conflict)));
    assert!(store.local_documents().await.unwrap().is_empty());
    assert_eq!(replica.documents().await.unwrap(), original);
}
