use super::*;

#[test]
fn deferring_creates_keeps_the_original_operation_and_allows_existing_edits() {
    let existing = Uuid::new_v4();
    let mut state = State::default();
    state.replace_snapshot(snapshot(
        Uuid::new_v4(),
        vec![Change {
            revision: 1,
            mutation: group(existing, "Existing"),
        }],
    ));
    let create = group(Uuid::new_v4(), "New");
    state.edit(create.clone()).unwrap();
    let creation = state.next_operation().unwrap();
    assert_eq!(creation.mutation, create);

    let update = group(existing, "Edited");
    state.edit(update.clone()).unwrap();
    let edit = state.next_operation_allowing_creates(false).unwrap();
    assert_eq!(edit.mutation, update);
    assert_eq!(edit.base_revision, Some(1));
    state.acknowledge(
        &edit,
        Change {
            revision: 2,
            mutation: update,
        },
    );
    assert_eq!(state.next_operation().unwrap(), creation);
}

#[tokio::test]
pub(super) async fn first_send_survives_reopen_and_uses_its_revision_for_the_next_edit() {
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("replica.sqlite3");
    let api = SyncApi::new("https://example.test").unwrap();
    let account = Account {
        issuer: "https://identity.example.test".into(),
        subject: "alice".into(),
    };
    let store = Store::open(&database).await.unwrap();
    let replica = Replica::new(store.clone(), api.clone(), account.clone());
    let id = Uuid::new_v4();
    let generation = Uuid::new_v4();

    replica
        .update(|state| {
            state.replace_snapshot(snapshot(generation, vec![]));
            Ok(())
        })
        .await
        .unwrap();
    replica.edit(group(id, "First draft")).await.unwrap();
    replica.edit(group(id, "Ready")).await.unwrap();
    let submitted = replica
        .update(|state| Ok(state.next_operation()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(submitted.base_revision, None);
    assert_eq!(submitted.mutation, group(id, "Ready"));
    replica.edit(group(id, "Final")).await.unwrap();
    drop(replica);
    store.pool.close().await;

    let store = Store::open(&database).await.unwrap();
    let replica = Replica::new(store.clone(), api.clone(), account.clone());
    let other = Replica::new(
        store,
        api,
        Account {
            subject: "bob".into(),
            ..account
        },
    );
    assert!(other.documents().await.unwrap().is_empty());
    let replay = replica
        .update(|state| Ok(state.next_operation()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replay, submitted);
    replica
        .update(|state| {
            state.acknowledge(
                &submitted,
                Change {
                    revision: 7,
                    mutation: group(id, "Ready"),
                },
            );
            Ok(())
        })
        .await
        .unwrap();
    let next = replica
        .update(|state| Ok(state.next_operation()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.base_revision, Some(7));
    assert_ne!(next.id, submitted.id);
    assert_eq!(next.mutation, group(id, "Final"));
}

#[test]
pub(super) fn restored_snapshot_preserves_local_edits_as_conflicts() {
    let mut state = State::default();
    let id = Uuid::new_v4();
    let original = Change {
        revision: 7,
        mutation: group(id, "Original"),
    };
    state.replace_snapshot(snapshot(Uuid::new_v4(), vec![original.clone()]));
    state.edit(group(id, "Offline edit")).unwrap();

    state.replace_snapshot(snapshot(Uuid::new_v4(), vec![original]));
    assert!(state.next_operation().is_none());
    let entry = &state.entries[0];
    assert!(entry.draft.as_ref().unwrap().blocked == Some(SyncIssueKind::Conflict));
    assert_eq!(entry.effective(), Some(&group(id, "Offline edit")));
    state.resolve(group_key(id), Resolution::KeepLocal).unwrap();
    assert_eq!(state.next_operation().unwrap().base_revision, Some(7));
}

#[test]
pub(super) fn create_with_unknown_result_in_another_generation_requires_resolution() {
    let mut state = State::default();
    let generation = Uuid::new_v4();
    let id = Uuid::new_v4();
    state.replace_snapshot(snapshot(generation, vec![]));
    state.edit(group(id, "Servers")).unwrap();
    state.next_operation().unwrap();
    state.edit(profile(Uuid::new_v4(), id)).unwrap();
    state.replace_snapshot(snapshot(Uuid::new_v4(), vec![]));
    assert!(state.next_operation().is_none());
    state.resolve(group_key(id), Resolution::KeepLocal).unwrap();
    let recreated = state.next_operation().unwrap();
    let new_id = recreated.mutation.key().id;
    assert_ne!(new_id, id);
    assert_eq!(recreated.base_revision, None);
    state.acknowledge(
        &recreated,
        Change {
            revision: 1,
            mutation: recreated.mutation.clone(),
        },
    );
    let dependent = state.next_operation().unwrap();
    assert_eq!(group_reference(&dependent.mutation), Some(new_id));
}

#[test]
pub(super) fn expired_cursor_reuses_the_pending_operation_in_the_same_generation() {
    let mut state = State::default();
    let generation = Uuid::new_v4();
    let id = Uuid::new_v4();
    state.replace_snapshot(snapshot(generation, vec![]));
    state.edit(group(id, "Servers")).unwrap();
    let submitted = state.next_operation().unwrap();
    state.edit(group(id, "Renamed")).unwrap();
    let mut current = snapshot(generation, vec![]);
    current.cursor = "refreshed".into();
    state.replace_snapshot(current);

    let replay = state.next_operation().unwrap();
    assert_eq!(replay.cursor, "refreshed");
    assert_eq!(replay.id, submitted.id);
    assert_eq!(replay.base_revision, submitted.base_revision);
    assert_eq!(replay.mutation, submitted.mutation);
}

#[test]
pub(super) fn invalid_operation_allows_other_drafts_and_later_corrections_to_sync() {
    let mut state = State::default();
    let rejected = Uuid::new_v4();
    let other = Uuid::new_v4();
    state.replace_snapshot(snapshot(Uuid::new_v4(), vec![]));
    state.edit(group(rejected, "Rejected")).unwrap();
    let submitted = state.next_operation().unwrap();
    state.edit(group(other, "Other")).unwrap();
    state.reject(
        &submitted,
        SyncIssueKind::Rejected,
        None,
        Some("Unsupported setting".into()),
    );
    let issue = state.sync_issues().pop().unwrap();
    assert_eq!(issue.kind, SyncIssueKind::Rejected);
    assert_eq!(issue.reason.as_deref(), Some("Unsupported setting"));

    let next = state.next_operation().unwrap();
    assert_eq!(next.mutation, group(other, "Other"));
    state.acknowledge(
        &next,
        Change {
            revision: 1,
            mutation: next.mutation.clone(),
        },
    );
    state.edit(group(rejected, "Corrected")).unwrap();
    let correction = state.next_operation().unwrap();
    assert_ne!(correction.id, submitted.id);
    assert_eq!(correction.mutation, group(rejected, "Corrected"));
}

#[test]
pub(super) fn retrying_a_rejected_edit_preserves_its_original_revision() {
    let id = Uuid::new_v4();
    let mut state = State::default();
    state.replace_snapshot(snapshot(
        Uuid::new_v4(),
        vec![Change {
            revision: 4,
            mutation: group(id, "Original"),
        }],
    ));
    let edited = group(id, "My edit");
    state.edit(edited.clone()).unwrap();
    let submitted = state.next_operation().unwrap();
    state.reject(&submitted, SyncIssueKind::Rejected, None, None);
    state.apply_changes(Changes {
        cursor: "new cursor".into(),
        has_more: false,
        records: vec![Change {
            revision: 5,
            mutation: group(id, "Cloud edit"),
        }],
    });

    state.resolve(edited.key(), Resolution::Retry).unwrap();
    assert!(state.sync_issues().is_empty());
    let retry = state.next_operation().unwrap();
    assert_ne!(retry.id, submitted.id);
    assert_eq!(retry.base_revision, Some(4));
    assert_eq!(retry.mutation, edited);
}

#[test]
pub(super) fn cancelled_group_is_removed_from_unsent_profiles() {
    let mut state = State::default();
    let group_id = Uuid::new_v4();
    let profile_id = Uuid::new_v4();
    state.replace_snapshot(snapshot(Uuid::new_v4(), vec![]));
    state.edit(group(group_id, "Servers")).unwrap();
    state.edit(profile(profile_id, group_id)).unwrap();
    state
        .edit(Mutation::Delete {
            key: group_key(group_id),
        })
        .unwrap();
    let submitted = state.next_operation().unwrap();
    assert_eq!(submitted.mutation.key().id, profile_id);
    assert_eq!(group_reference(&submitted.mutation), None);
}
