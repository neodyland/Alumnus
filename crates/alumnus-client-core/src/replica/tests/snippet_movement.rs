use super::*;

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
