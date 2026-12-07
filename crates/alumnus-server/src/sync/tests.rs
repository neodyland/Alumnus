use super::*;
use uuid::Uuid;

fn service(pool: PgPool) -> SyncService {
    SyncService::new(pool, CursorCodec::new(&[42; 32], Uuid::new_v4()).unwrap())
}

fn operation(cursor: &str, base_revision: Option<i64>, mutation: Mutation) -> Operation {
    Operation {
        id: Uuid::new_v4(),
        cursor: cursor.to_owned(),
        base_revision,
        mutation,
    }
}

fn group(id: Uuid, name: &str) -> Mutation {
    Mutation::put(Document::Group {
        id,
        name: name.to_owned(),
        parent_id: None,
        settings: Default::default(),
    })
}

fn profile(id: Uuid, name: &str, group_id: Option<Uuid>) -> Mutation {
    Mutation::put(Document::Profile {
        id,
        name: name.to_owned(),
        host: "example.test".to_owned(),
        port: Some(22),
        username: "developer".to_owned(),
        backspace: None,
        terminal: Default::default(),
        proxy: None,
        tags: Vec::new(),
        jump_hosts: None,
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
        group_id,
    })
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn replay_and_group_deletion_preserve_other_accounts_and_concurrent_edits(pool: PgPool) {
    let service = service(pool);
    let alice = service.account("test-issuer", "alice").await.unwrap();
    let bob = service.account("test-issuer", "bob").await.unwrap();
    let cursor = service.snapshot(alice).await.unwrap().cursor;
    let group_id = Uuid::new_v4();
    let group = group(group_id, "Servers");
    let created_group = service
        .apply(alice, operation(&cursor, None, group.clone()))
        .await
        .unwrap();
    let profile_id = Uuid::new_v4();
    let create = operation(&cursor, None, profile(profile_id, "Main", Some(group_id)));
    let created = service.apply(alice, create.clone()).await.unwrap();
    assert_eq!(service.apply(alice, create.clone()).await.unwrap(), created);
    let mut refreshed = create.clone();
    refreshed.cursor = service.snapshot(alice).await.unwrap().cursor;
    assert_ne!(refreshed.cursor, cursor);
    assert_eq!(service.apply(alice, refreshed).await.unwrap(), created);
    let mut altered_replay = create;
    altered_replay.mutation = profile(profile_id, "Modified", Some(group_id));
    assert!(matches!(
        service.apply(alice, altered_replay).await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        service.changes(bob, &cursor).await,
        Err(Error::CursorExpired)
    ));
    let bob_snapshot = service.snapshot(bob).await.unwrap();
    assert!(bob_snapshot.records.is_empty());
    assert!(matches!(
        service
            .apply(
                bob,
                operation(
                    &bob_snapshot.cursor,
                    None,
                    profile(profile_id, "Bob", Some(group_id))
                )
            )
            .await,
        Err(Error::Invalid("Unknown group"))
    ));

    let delete = operation(
        &cursor,
        Some(created_group.revision),
        Mutation::Delete { key: group.key() },
    );
    service.apply(alice, delete).await.unwrap();
    let after_delete = service.snapshot(alice).await.unwrap();
    assert_eq!(
        after_delete.records,
        vec![Change {
            revision: created.revision,
            mutation: profile(profile_id, "Main", None)
        }]
    );

    let ours = operation(
        &cursor,
        Some(created.revision),
        profile(profile_id, "Ours", Some(group_id)),
    );
    let theirs = operation(
        &cursor,
        Some(created.revision),
        profile(profile_id, "Theirs", Some(group_id)),
    );
    let (ours, theirs) = tokio::join!(service.apply(alice, ours), service.apply(alice, theirs));
    let (name, winner, loser) = match (ours, theirs) {
        (Ok(change), Err(error)) => ("Ours", change, error),
        (Err(error), Ok(change)) => ("Theirs", change, error),
        result => panic!("Expected one accepted change and one conflict, got {result:?}"),
    };
    assert_eq!(winner.mutation, profile(profile_id, name, None));
    assert!(matches!(loser, Error::Conflict(Some(change)) if change == winner));
    let changes = service.changes(alice, &cursor).await.unwrap();
    assert_eq!(changes.records.len(), 4);
    assert_eq!(changes.records.last(), Some(&winner));
    assert!(!changes.has_more);
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn syncing_groups_rejects_cycles_and_detaches_children_of_deleted_parents(pool: PgPool) {
    let service = service(pool);
    let account = service.account("test-issuer", "alice").await.unwrap();
    let cursor = service.snapshot(account).await.unwrap().cursor;
    let root = Uuid::new_v4();
    let child = Uuid::new_v4();
    let parent = service
        .apply(account, operation(&cursor, None, group(root, "Parent")))
        .await
        .unwrap();
    let nested = |id, name, parent| {
        let Mutation::Put { mut document } = group(id, name) else {
            unreachable!()
        };
        document.set_parent_group(parent);
        Mutation::Put { document }
    };
    service
        .apply(
            account,
            operation(&cursor, None, nested(child, "Child", Some(root))),
        )
        .await
        .unwrap();
    assert!(matches!(
        service
            .apply(
                account,
                operation(
                    &cursor,
                    Some(parent.revision),
                    nested(root, "Parent", Some(child))
                )
            )
            .await,
        Err(Error::Invalid("Groups cannot be nested in a cycle"))
    ));
    service
        .apply(
            account,
            operation(
                &cursor,
                Some(parent.revision),
                Mutation::Delete {
                    key: parent.mutation.key(),
                },
            ),
        )
        .await
        .unwrap();
    let snapshot = service.snapshot(account).await.unwrap();
    assert_eq!(snapshot.records.len(), 1);
    assert_eq!(snapshot.records[0].mutation, group(child, "Child"));
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn expired_history_requires_snapshot_and_keeps_deleted_ids_reserved(pool: PgPool) {
    let service = service(pool.clone());
    let account = service.account("test-issuer", "alice").await.unwrap();
    let cursor = service.snapshot(account).await.unwrap().cursor;
    let record = group(Uuid::new_v4(), "Servers");
    let create = operation(&cursor, None, record.clone());
    let created = service.apply(account, create.clone()).await.unwrap();
    let delete = operation(
        &cursor,
        Some(created.revision),
        Mutation::Delete { key: record.key() },
    );
    service.apply(account, delete).await.unwrap();
    sqlx::query("UPDATE sync_changes SET accepted_at = CURRENT_TIMESTAMP - INTERVAL '91 days'")
        .execute(&pool)
        .await
        .unwrap();
    service.prune_expired().await.unwrap();
    assert!(matches!(
        service.changes(account, &cursor).await,
        Err(Error::CursorExpired)
    ));
    assert!(matches!(
        service.apply(account, create).await,
        Err(Error::CursorExpired)
    ));
    let snapshot = service.snapshot(account).await.unwrap();
    assert!(snapshot.records.is_empty());
    assert!(matches!(
        service
            .apply(account, operation(&snapshot.cursor, None, record))
            .await,
        Err(Error::Conflict(Some(Change {
            mutation: Mutation::Delete { .. },
            ..
        })))
    ));
    let result_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sync_operations WHERE account_id = $1")
            .bind(account)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(result_count, 0);
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn deleted_ids_do_not_consume_live_capacity_and_creation_quota_rolls_over(pool: PgPool) {
    let service = service(pool.clone());
    let account = service.account("test-issuer", "alice").await.unwrap();
    let snapshot = service.snapshot(account).await.unwrap();
    sqlx::query(
        "INSERT INTO sync_records (account_id, kind, item_id, revision)
         SELECT $1, $2, gen_random_uuid(), 1 FROM generate_series(1, 32768)",
    )
    .bind(account)
    .bind(kind_id(EntityKind::Group))
    .execute(&pool)
    .await
    .unwrap();
    let first = operation(&snapshot.cursor, None, group(Uuid::new_v4(), "New"));
    assert!(service.apply(account, first.clone()).await.is_ok());

    sqlx::query("UPDATE sync_accounts SET creations_today = $2 WHERE id = $1")
        .bind(account)
        .bind(super::service::MAX_DAILY_RECORD_CREATIONS)
        .execute(&pool)
        .await
        .unwrap();
    assert!(service.apply(account, first).await.is_ok());
    let fresh = operation(&snapshot.cursor, None, group(Uuid::new_v4(), "Later"));
    assert!(matches!(
        service.apply(account, fresh.clone()).await,
        Err(Error::CreationLimit)
    ));
    sqlx::query("UPDATE sync_accounts SET creation_day = creation_day - 1 WHERE id = $1")
        .bind(account)
        .execute(&pool)
        .await
        .unwrap();
    assert!(service.apply(account, fresh).await.is_ok());
}
