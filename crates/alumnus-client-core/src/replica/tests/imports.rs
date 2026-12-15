use super::*;
use crate::host_import::{Changes, Mode, Update, reconcile};
use crate::store::StoreError;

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
