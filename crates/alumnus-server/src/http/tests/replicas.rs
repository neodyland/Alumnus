use super::*;

#[tokio::test]
async fn record_sync_requires_the_same_format_without_changing_the_urls() {
    use crate::http::extract::ApiJson;
    use alumnus_client_core::sync_api::Error;
    use alumnus_sync_protocol::{SYNC_FORMAT, SYNC_FORMAT_HEADER, Snapshot};

    let generation = Uuid::new_v4();
    let routes = || {
        Router::new()
            .route(
                "/v1/sync/snapshot",
                get(move || async move {
                    Json(Snapshot {
                        cursor: "cursor".into(),
                        generation,
                        records: Vec::new(),
                    })
                }),
            )
            .route(
                "/v1/sync/operations",
                post(|ApiJson(operation): ApiJson<Operation>| async move {
                    Json(alumnus_sync_protocol::Change {
                        revision: 1,
                        mutation: operation.mutation,
                    })
                }),
            )
    };
    let current = routes().route_layer(middleware::from_fn(router::require_sync_format));
    let listener = StdListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = format!("https://{}", listener.local_addr().unwrap());
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let root = reqwest::Certificate::from_der(cert.cert.der()).unwrap();
    let tls = RustlsConfig::from_pem(
        cert.cert.pem().into_bytes(),
        cert.signing_key.serialize_pem().into_bytes(),
    )
    .await
    .unwrap();
    let (handle, server) = serve_tls(current.nest("/legacy", routes()), listener, tls).await;
    let legacy = SyncApi::with_test_root(&format!("{origin}/legacy"), root.clone()).unwrap();
    let api = SyncApi::with_test_root(&origin, root.clone()).unwrap();
    let http = reqwest::Client::builder()
        .no_proxy()
        .tls_certs_merge([root])
        .build()
        .unwrap();

    for method in [reqwest::Method::GET, reqwest::Method::POST] {
        let endpoint = if method == reqwest::Method::GET {
            "snapshot"
        } else {
            "operations"
        };
        let response = http
            .request(method, format!("{origin}/v1/sync/{endpoint}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UPGRADE_REQUIRED);
        assert_eq!(
            response.headers()[SYNC_FORMAT_HEADER],
            SYNC_FORMAT.to_string()
        );
        assert!(
            response
                .text()
                .await
                .unwrap()
                .contains("Update the Alumnus desktop client")
        );
    }
    let snapshot = api.snapshot("token").await.unwrap();
    assert_eq!(snapshot.generation, generation);
    assert!(matches!(
        legacy.snapshot("token").await,
        Err(Error::UpgradeServer)
    ));
    let operation = Operation {
        id: Uuid::new_v4(),
        cursor: snapshot.cursor,
        base_revision: None,
        mutation: Mutation::put(record(Uuid::new_v4(), "Group")),
    };
    assert!(matches!(
        legacy.apply("token", &operation).await,
        Err(Error::UpgradeServer)
    ));
    assert_eq!(
        api.apply("token", &operation).await.unwrap().mutation,
        operation.mutation
    );
    handle.shutdown();
    server.await.unwrap();
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
pub(super) async fn two_desktops_resolve_an_offline_edit_through_the_authenticated_api(
    pool: PgPool,
) {
    let fixture = setup(pool, std::convert::identity).await;
    let api = &fixture.api;
    let key = &fixture.key;
    let configuration = api.sign_in_configuration().await.unwrap().oidc.unwrap();
    assert_eq!(configuration.issuer, ISSUER);
    assert_eq!(configuration.client_id, "alumnus-desktop");
    assert_eq!(configuration.resource.as_deref(), Some(AUDIENCE));
    let methods = api.sign_in_configuration().await.unwrap();
    assert_eq!(methods.oidc, Some(configuration));
    assert!(!methods.password);
    let dir = tempfile::tempdir().unwrap();
    let account = Account {
        issuer: ISSUER.into(),
        subject: "alice".into(),
    };
    let left = protected_replica(
        Store::open(&dir.path().join("left.sqlite")).await.unwrap(),
        api.clone(),
        account.clone(),
    );
    let right = protected_replica(
        Store::open(&dir.path().join("right.sqlite")).await.unwrap(),
        api.clone(),
        account,
    );
    let session = token(key, "alice", AUDIENCE);
    let rejected = token(key, "alice", "other-api");
    assert_eq!(
        api.snapshot(&rejected).await.unwrap_err().code(),
        Some(ErrorCode::Unauthorized)
    );

    let id = Uuid::new_v4();
    left.edit(Mutation::put(record(id, "Initial")))
        .await
        .unwrap();
    left.synchronize(&session).await.unwrap();
    right.synchronize(&session).await.unwrap();
    assert_eq!(
        right.documents().await.unwrap(),
        vec![record(id, "Initial")]
    );

    right
        .edit(Mutation::put(record(id, "Offline edit")))
        .await
        .unwrap();
    left.edit(Mutation::put(record(id, "Cloud edit")))
        .await
        .unwrap();
    left.synchronize(&session).await.unwrap();
    right.synchronize(&session).await.unwrap();
    let conflicts = right.sync_issues().await.unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(
        conflicts[0].remote.as_ref().unwrap().mutation,
        Mutation::put(record(id, "Cloud edit"))
    );
    right
        .resolve(record(id, "").key(), Resolution::KeepLocal)
        .await
        .unwrap();
    right.synchronize(&session).await.unwrap();
    left.synchronize(&session).await.unwrap();
    assert_eq!(
        left.documents().await.unwrap(),
        vec![record(id, "Offline edit")]
    );
    assert!(right.sync_issues().await.unwrap().is_empty());
    let displayed = right.documents().await.unwrap().pop().unwrap();
    left.edit(Mutation::put(record(id, "New cloud edit")))
        .await
        .unwrap();
    left.synchronize(&session).await.unwrap();
    right.synchronize(&session).await.unwrap();
    right
        .edit_from(
            Mutation::put(record(id, "Stale form edit")),
            Some(displayed),
        )
        .await
        .unwrap();
    right.synchronize(&session).await.unwrap();
    assert_eq!(right.sync_issues().await.unwrap().len(), 1);
    left.synchronize(&session).await.unwrap();
    assert_eq!(
        left.documents().await.unwrap(),
        vec![record(id, "New cloud edit")]
    );
    assert!(
        api.snapshot(&token(key, "bob", AUDIENCE))
            .await
            .unwrap()
            .records
            .is_empty()
    );
    let cursor = api.snapshot(&session).await.unwrap().cursor;
    assert_eq!(
        api.changes(&token(key, "bob", AUDIENCE), &cursor)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::CursorExpired)
    );
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
pub(super) async fn two_desktops_replay_an_accepted_edit_after_losing_its_response(pool: PgPool) {
    let writes = Arc::new(AtomicUsize::new(0));
    let accepted = Arc::new(Notify::new());
    let discard = Arc::new(Notify::new());
    let fixture = setup(pool, |router| {
        let (writes, accepted, discard) = (writes.clone(), accepted.clone(), discard.clone());
        router.layer(middleware::from_fn(move |request: Request, next: Next| {
            let (writes, accepted, discard) = (writes.clone(), accepted.clone(), discard.clone());
            async move {
                let is_write = request.uri().path() == "/v1/sync/operations";
                let response = next.run(request).await;
                if is_write
                    && response.status().is_success()
                    && writes.fetch_add(1, Ordering::Relaxed) == 0
                {
                    // Lose the acknowledgement after PostgreSQL commits the write.
                    accepted.notify_one();
                    discard.notified().await;
                    return response.map(|_| Body::empty());
                }
                response
            }
        }))
    })
    .await;
    let api = &fixture.api;
    let directory = tempfile::tempdir().unwrap();
    let account = Account {
        issuer: ISSUER.into(),
        subject: "alice".into(),
    };
    let replica = async |filename| {
        protected_replica(
            Store::open(&directory.path().join(filename)).await.unwrap(),
            api.clone(),
            account.clone(),
        )
    };
    let left = replica("left.sqlite").await;
    let right = replica("right.sqlite").await;
    let session = token(&fixture.key, "alice", AUDIENCE);
    let start = api.snapshot(&session).await.unwrap().cursor;
    let id = Uuid::new_v4();
    let edit = |name| Mutation::put(record(id, name));
    left.edit(edit("First draft")).await.unwrap();
    left.edit(edit("Shared draft")).await.unwrap();

    tokio::time::timeout(Duration::from_secs(10), async {
        let (sync, ()) = tokio::join!(left.synchronize(&session), async {
            accepted.notified().await;
            left.edit(edit("Final draft")).await.unwrap();
            right.synchronize(&session).await.unwrap();
            assert_eq!(
                right.documents().await.unwrap(),
                vec![record(id, "Shared draft")]
            );
            discard.notify_one();
        });
        assert!(matches!(
            sync,
            Err(alumnus_client_core::replica::Error::Server(
                alumnus_client_core::sync_api::Error::Transport(_)
                    | alumnus_client_core::sync_api::Error::InvalidJson(_)
            ))
        ));
    })
    .await
    .expect("the first write and concurrent edit should finish");

    left.synchronize(&session).await.unwrap();
    right.synchronize(&session).await.unwrap();
    assert_eq!(
        left.documents().await.unwrap(),
        vec![record(id, "Final draft")]
    );
    assert_eq!(
        right.documents().await.unwrap(),
        left.documents().await.unwrap()
    );
    assert!(left.sync_issues().await.unwrap().is_empty());
    assert_eq!(writes.load(Ordering::Relaxed), 3);
    let changes = api.changes(&session, &start).await.unwrap().records;
    assert_eq!(changes.len(), 2);
    assert!(changes.iter().all(|change| matches!(&change.mutation,
        Mutation::Put { document } if matches!(document.as_ref(), Document::Encrypted { key, .. } if key.id == id))));
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
pub(super) async fn two_desktops_preserve_offline_edits_when_sync_requires_a_snapshot(
    pool: PgPool,
) {
    let mut fixture = setup(pool.clone(), std::convert::identity).await;
    let api = fixture.api.clone();
    let session = token(&fixture.key, "alice", AUDIENCE);
    let directory = tempfile::tempdir().unwrap();
    let replica = async |filename| {
        protected_replica(
            Store::open(&directory.path().join(filename)).await.unwrap(),
            api.clone(),
            Account {
                issuer: ISSUER.into(),
                subject: "alice".into(),
            },
        )
    };
    let left = replica("left.sqlite").await;
    let right = replica("right.sqlite").await;
    let group_id = Uuid::new_v4();
    let profile_id = Uuid::new_v4();
    let snippet_id = Uuid::new_v4();
    let group = record(group_id, "Servers");
    let profile = |name: &str, group_id| Document::Profile {
        id: profile_id,
        name: name.to_owned(),
        host: "example.test".into(),
        port: Some(22),
        username: "developer".into(),
        backspace: None,
        terminal: TerminalSettings {
            ssh_disabled: false,
            telnet: Some(alumnus_sync_protocol::TelnetSettings::default()),
            encoding: Some(TerminalEncoding::ShiftJis),
            theme: Some(TerminalTheme::Forest),
            startup_snippet: Some(snippet_id),
            mosh: Some(true),
            environment: vec![EnvironmentVariable {
                name: "LC_TIME".into(),
                value: "ja_JP.UTF-8".into(),
            }],
        },
        proxy: None,
        tags: vec!["production".into(), "日本".into()],
        jump_hosts: None,
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
        group_id,
    };

    left.edit(Mutation::put(group.clone())).await.unwrap();
    left.edit(Mutation::put(profile("Shared", Some(group_id))))
        .await
        .unwrap();
    left.synchronize(&session).await.unwrap();
    right.synchronize(&session).await.unwrap();
    assert!(
        right
            .documents()
            .await
            .unwrap()
            .contains(&profile("Shared", Some(group_id)))
    );
    let before_delete = api.snapshot(&session).await.unwrap();

    right
        .edit(Mutation::put(profile("Offline edit", Some(group_id))))
        .await
        .unwrap();
    left.edit(Mutation::Delete { key: group.key() })
        .await
        .unwrap();
    left.synchronize(&session).await.unwrap();
    sqlx::query("UPDATE sync_changes SET accepted_at = CURRENT_TIMESTAMP - INTERVAL '91 days'")
        .execute(&pool)
        .await
        .unwrap();
    let maintenance = SyncService::new(
        pool.clone(),
        CursorCodec::new(&[42; 32], before_delete.generation).unwrap(),
    );
    maintenance.prune_expired().await.unwrap();
    assert_eq!(
        api.changes(&session, &before_delete.cursor)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::CursorExpired)
    );

    right.synchronize(&session).await.unwrap();
    left.synchronize(&session).await.unwrap();
    let ungrouped = profile("Offline edit", None);
    assert_eq!(right.documents().await.unwrap(), vec![ungrouped.clone()]);
    assert_eq!(left.documents().await.unwrap(), vec![ungrouped.clone()]);
    assert!(right.sync_issues().await.unwrap().is_empty());

    let before_restart = api.snapshot(&session).await.unwrap();
    let later = profile("Edited before restore", None);
    right.edit(Mutation::put(later.clone())).await.unwrap();
    fixture.restart(pool).await;
    assert_eq!(
        api.changes(&session, &before_restart.cursor)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::CursorExpired)
    );
    let restored = api.snapshot(&session).await.unwrap();
    assert_ne!(restored.generation, before_restart.generation);
    assert_eq!(restored.records, before_restart.records);

    right.synchronize(&session).await.unwrap();
    let conflicts = right.sync_issues().await.unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].local, Mutation::put(later.clone()));
    let remote = conflicts[0].remote.as_ref().unwrap();
    assert_eq!(remote.revision, restored.records[0].revision);
    assert_eq!(remote.mutation, Mutation::put(ungrouped.clone()));
    assert_eq!(right.documents().await.unwrap(), vec![later.clone()]);
    assert_eq!(left.documents().await.unwrap(), vec![ungrouped]);

    right
        .resolve(later.key(), Resolution::KeepLocal)
        .await
        .unwrap();
    right.synchronize(&session).await.unwrap();
    left.synchronize(&session).await.unwrap();
    assert_eq!(left.documents().await.unwrap(), vec![later]);
    assert!(right.sync_issues().await.unwrap().is_empty());
}
