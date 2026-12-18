use alumnus_client_core::{
    Tokens,
    cloud::{Authorization, TeamCredentialAccess},
    ssh::Target,
    store::CloudSettings,
};
use alumnus_sync_protocol::{TeamCredentialUpdate, TeamHostCredentials, TeamPrivateKey};

use super::*;

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn stalled_shared_credentials_leave_no_wait_for_later_hops_after_the_deadline(pool: PgPool) {
    use std::{sync::Arc, time::Duration};
    use tokio::{
        sync::Mutex,
        time::{Instant, timeout},
    };

    let received = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let fixture = setup(pool, {
        let received = received.clone();
        let release = release.clone();
        move |router| {
            router.layer(middleware::from_fn(move |request: Request, next: Next| {
                let received = received.clone();
                let release = release.clone();
                async move {
                    if request.uri().path().ends_with("/credentials/connection") {
                        received.fetch_add(1, Ordering::Relaxed);
                        release.notified().await;
                    }
                    next.run(request).await
                }
            }))
        }
    })
    .await;
    let account = Account {
        issuer: ISSUER.into(),
        subject: "owner".into(),
    };
    let settings = CloudSettings {
        server: fixture.api.server().to_string(),
        identity: None,
        display_name: None,
        account: Some(account.clone()),
        teams: Vec::new(),
    };
    let authorization = Arc::new(Mutex::new(
        Authorization::start(
            settings,
            None,
            Tokens {
                account: account.clone(),
                access: Zeroizing::new(token(&fixture.key, "owner", AUDIENCE)),
                refresh: None,
                expires_in: None,
            },
        )
        .await,
    ));
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(&directory.path().join("lookup.sqlite3"))
        .await
        .unwrap();
    let vault = Uuid::new_v4();
    let replica = Arc::new(Replica::new(store, fixture.api.in_team(vault), account));
    let access = TeamCredentialAccess::new(authorization.clone(), replica, vault, Uuid::new_v4());
    let deadline = Instant::now() + Duration::from_secs(2);
    let result = timeout(Duration::from_secs(5), async {
        for _ in 0..3 {
            assert!(access.load_before(deadline).await.is_none());
        }
    })
    .await;
    result.expect("the SSH preflight should finish while the first request is still stalled");
    let unlocked = timeout(Duration::from_secs(1), authorization.lock()).await;
    release.notify_one();
    assert!(
        unlocked.is_ok(),
        "an expired shared-credential request should release authorization"
    );
    assert_eq!(received.load(Ordering::Relaxed), 1);
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn editing_shared_credentials_waits_for_the_current_host_endpoint(pool: PgPool) {
    let fixture = setup(pool.clone(), std::convert::identity).await;
    let access_token = token(&fixture.key, "owner", AUDIENCE);
    let vault = fixture
        .api
        .create_team(&access_token, "Operations".into())
        .await
        .unwrap();
    let account = Account {
        issuer: ISSUER.into(),
        subject: "owner".into(),
    };
    let settings = CloudSettings {
        server: fixture.api.server().to_string(),
        identity: None,
        display_name: None,
        account: Some(account.clone()),
        teams: Vec::new(),
    };
    let authorization = Arc::new(tokio::sync::Mutex::new(
        Authorization::start(
            settings,
            None,
            Tokens {
                account: account.clone(),
                access: Zeroizing::new(access_token.clone()),
                refresh: None,
                expires_in: None,
            },
        )
        .await,
    ));
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(&directory.path().join("endpoint.sqlite3"))
        .await
        .unwrap();
    let api = fixture.api.in_team(vault.id);
    let replica = Arc::new(Replica::new(store, api.clone(), account));
    let host = Uuid::new_v4();
    let document = Document::Profile {
        id: host,
        host: "ssh.example.test".into(),
        name: "Example".into(),
        port: Some(2200),
        username: String::new(),
        group_id: None,
        backspace: None,
        jump_hosts: None,
        terminal: Default::default(),
        proxy: None,
        tags: Vec::new(),
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
    };
    replica.edit(Mutation::put(document.clone())).await.unwrap();
    let access = TeamCredentialAccess::new(authorization.clone(), replica.clone(), vault.id, host);
    let mut target = Target {
        host: "ssh.example.test".into(),
        port: 22,
        username: String::new(),
    };
    assert!(access.load_for_editing(&target).await.is_err());
    target.port = 2200;
    assert!(
        access
            .load_for_editing(&target)
            .await
            .ok()
            .is_some_and(|result| result.is_none())
    );
    let snapshot = api.snapshot(&access_token).await.unwrap();
    assert!(snapshot.records.iter().any(|change| matches!(
        &change.mutation,
        Mutation::Put { document } if matches!(document.as_ref(), Document::Profile { id, port: Some(2200), .. } if *id == host)
    )));

    sqlx::query(
        "UPDATE sync_accounts SET creation_day = (CURRENT_TIMESTAMP AT TIME ZONE 'UTC')::date,
         creations_today = $1 WHERE id = (SELECT stream_id FROM team_vaults WHERE id = $2)",
    )
    .bind(i32::MAX)
    .bind(vault.id)
    .execute(&pool)
    .await
    .unwrap();
    let mut pending = document.clone();
    let pending_id = Uuid::new_v4();
    if let Document::Profile { id, .. } = &mut pending {
        *id = pending_id;
    }
    replica.edit(Mutation::put(pending)).await.unwrap();
    let pending_access =
        TeamCredentialAccess::new(authorization, replica.clone(), vault.id, pending_id);
    assert!(pending_access.load_for_editing(&target).await.is_err());

    assert!(
        access
            .load_for_editing(&target)
            .await
            .unwrap_or_else(|_| panic!("an unrelated deferred create should not block editing"))
            .is_none()
    );
    let revision = access
        .save(&TeamCredentialUpdate {
            revision: None,
            credentials: Some(TeamHostCredentials {
                host: target.host.clone(),
                port: target.port,
                username: "team-user".into(),
                password: Some(Zeroizing::new("fixture".into())),
                key: None,
                host_fingerprint: None,
            }),
        })
        .await
        .unwrap_or_else(|_| panic!("the existing host should accept shared credentials"));
    assert!(revision.is_some());
    assert!(
        access
            .save(&TeamCredentialUpdate {
                revision,
                credentials: None
            })
            .await
            .is_ok()
    );
    assert!(replica.has_pending_changes().await.unwrap());

    let group = Uuid::new_v4();
    replica
        .edit(Mutation::put(Document::Group {
            id: group,
            name: "Pending group".into(),
            parent_id: None,
            settings: alumnus_sync_protocol::GroupSettings {
                port: Some(2222),
                ..Default::default()
            },
        }))
        .await
        .unwrap();
    let mut moved = document;
    if let Document::Profile { group_id, port, .. } = &mut moved {
        *group_id = Some(group);
        *port = None;
    }
    replica.edit(Mutation::put(moved)).await.unwrap();
    target.port = 2222;
    assert!(access.load_for_editing(&target).await.is_err());
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn shared_credentials_are_saved_only_for_the_current_effective_port(pool: PgPool) {
    use alumnus_sync_protocol::GroupSettings;

    let fixture = setup(pool, std::convert::identity).await;
    let owner = token(&fixture.key, "owner", AUDIENCE);
    let vault = fixture
        .api
        .create_team(&owner, "Operations".into())
        .await
        .unwrap();
    let api = fixture.api.in_team(vault.id);
    let cursor = api.snapshot(&owner).await.unwrap().cursor;
    let group = Uuid::new_v4();
    let subgroup = Uuid::new_v4();
    let host = Uuid::new_v4();
    let parent = |port| Document::Group {
        id: group,
        name: "Parent".into(),
        parent_id: None,
        settings: GroupSettings {
            port: Some(port),
            ..GroupSettings::default()
        },
    };
    let profile = |port, use_host_defaults| Document::Profile {
        id: host,
        name: "Example".into(),
        host: "ssh.example.test".into(),
        port,
        username: String::new(),
        group_id: Some(subgroup),
        backspace: None,
        jump_hosts: None,
        terminal: Default::default(),
        proxy: None,
        tags: Vec::new(),
        use_host_defaults,
        use_host_credentials: false,
        prefer_group_credentials: false,
    };
    let apply = |document, base_revision| {
        let operation = Operation {
            id: Uuid::new_v4(),
            cursor: cursor.clone(),
            base_revision,
            mutation: Mutation::put(document),
        };
        let api = &api;
        let owner = &owner;
        async move { api.apply(owner, &operation).await.unwrap().revision }
    };
    let parent_revision = apply(parent(2222), None).await;
    apply(
        Document::Group {
            id: subgroup,
            name: "Child".into(),
            parent_id: Some(group),
            settings: GroupSettings::default(),
        },
        None,
    )
    .await;
    let host_revision = apply(profile(None, false), None).await;
    let save = |port, revision| {
        let update = TeamCredentialUpdate {
            revision,
            credentials: Some(TeamHostCredentials {
                host: "ssh.example.test".into(),
                port,
                username: "shared".into(),
                password: Some(Zeroizing::new("fixture".into())),
                key: None,
                host_fingerprint: None,
            }),
        };
        let fixture_api = &fixture.api;
        let owner = &owner;
        async move {
            fixture_api
                .set_team_host_credentials(owner, vault.id, host, &update)
                .await
        }
    };
    let revision = save(2222, None).await.unwrap();

    apply(parent(2200), Some(parent_revision)).await;
    assert_eq!(
        save(2222, revision).await.unwrap_err().code(),
        Some(ErrorCode::Conflict)
    );
    assert!(matches!(
        fixture
            .api
            .team_host_credential_record(&owner, vault.id, host)
            .await
            .unwrap(),
        Some(TeamCredentialEditRecord::PreviousEndpoint { revision: found }) if Some(found) == revision
    ));
    assert!(
        fixture
            .api
            .team_host_credentials(&owner, vault.id, host)
            .await
            .unwrap()
            .is_none()
    );
    let revision = save(2200, revision).await.unwrap();
    assert_eq!(
        fixture
            .api
            .team_host_credentials(&owner, vault.id, host)
            .await
            .unwrap()
            .map(|record| record.credentials.port),
        Some(2200),
    );

    let host_revision = apply(profile(Some(2400), false), Some(host_revision)).await;
    assert_eq!(
        save(2200, revision).await.unwrap_err().code(),
        Some(ErrorCode::Conflict)
    );
    let revision = save(2400, revision).await.unwrap();

    apply(profile(None, true), Some(host_revision)).await;
    assert_eq!(
        save(2200, revision).await.unwrap_err().code(),
        Some(ErrorCode::Conflict)
    );
    save(22, revision).await.unwrap();

    let mut changed_host = profile(None, true);
    if let Document::Profile { host, .. } = &mut changed_host {
        *host = "new.example.test".into();
    }
    let current = api.snapshot(&owner).await.unwrap();
    let host_revision = current
        .records
        .iter()
        .find(|change| change.mutation.key() == changed_host.key())
        .unwrap()
        .revision;
    apply(changed_host, Some(host_revision)).await;
    assert!(
        fixture
            .api
            .team_host_credentials(&owner, vault.id, host)
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn shared_credentials_can_be_replaced_or_removed_after_losing_the_key(pool: PgPool) {
    let mut fixture = setup(pool.clone(), std::convert::identity).await;
    let api = fixture.api.clone();
    let owner = token(&fixture.key, "owner", AUDIENCE);
    let viewer = token(&fixture.key, "viewer", AUDIENCE);
    let vault = api.create_team(&owner, "Operations".into()).await.unwrap();
    let invite = api
        .invite(&owner, vault.id, VaultRole::Viewer)
        .await
        .unwrap();
    api.join_team(&viewer, invite.as_str()).await.unwrap();
    let team = api.in_team(vault.id);
    let host = Uuid::new_v4();
    let cursor = team.snapshot(&owner).await.unwrap().cursor;
    let profile = Document::Profile {
        id: host,
        name: "Example".into(),
        host: "ssh.example.test".into(),
        port: None,
        username: String::new(),
        group_id: None,
        backspace: None,
        terminal: Default::default(),
        proxy: None,
        tags: Vec::new(),
        jump_hosts: None,
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
    };
    team.apply(
        &owner,
        &Operation {
            id: Uuid::new_v4(),
            cursor,
            base_revision: None,
            mutation: Mutation::put(profile.clone()),
        },
    )
    .await
    .unwrap();
    let update = |revision, password: &str| TeamCredentialUpdate {
        revision,
        credentials: Some(TeamHostCredentials {
            host: "ssh.example.test".into(),
            port: 22,
            username: "shared".into(),
            password: Some(Zeroizing::new(password.to_owned())),
            key: None,
            host_fingerprint: None,
        }),
    };
    let initial = api
        .set_team_host_credentials(&owner, vault.id, host, &update(None, "old"))
        .await
        .unwrap()
        .unwrap();

    let rotation = SyncService::new(
        pool.clone(),
        CursorCodec::new(&[1; 32], Uuid::new_v4()).unwrap(),
    )
    .with_team_credential_key(&[20; 32])
    .unwrap();
    assert!(rotation.rotate_team_credentials().await.is_err());
    let rotation = rotation.with_team_credential_key(&[17; 32]).unwrap();
    assert_eq!(rotation.rotate_team_credentials().await.unwrap(), 1);
    assert_eq!(rotation.rotate_team_credentials().await.unwrap(), 0);
    fixture.restart_with_team_key(pool.clone(), [20; 32]).await;
    let restored = api
        .team_host_credentials(&viewer, vault.id, host)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.revision, initial);
    assert_eq!(restored.credentials.password.as_deref().unwrap(), "old");

    fixture.restart_with_team_key(pool.clone(), [18; 32]).await;
    assert!(
        api.team_host_credentials(&viewer, vault.id, host)
            .await
            .unwrap()
            .is_none()
    );
    let Some(TeamCredentialEditRecord::Unreadable { revision }) = api
        .team_host_credential_record(&owner, vault.id, host)
        .await
        .unwrap()
    else {
        panic!("the unreadable record should provide its revision")
    };
    assert_eq!(revision, initial);
    let remove = |revision| TeamCredentialUpdate {
        revision: Some(revision),
        credentials: None,
    };
    assert_eq!(
        api.set_team_host_credentials(&viewer, vault.id, host, &remove(revision))
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Forbidden),
    );
    let current = api
        .set_team_host_credentials(&owner, vault.id, host, &update(Some(revision), "new"))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(revision, current);
    assert!(
        matches!(api.team_host_credentials(&viewer, vault.id, host).await.unwrap(),
            Some(record) if record.credentials.password.as_deref().map(String::as_str) == Some("new")
        )
    );

    fixture.restart_with_team_key(pool, [19; 32]).await;
    assert_eq!(
        api.set_team_host_credentials(&owner, vault.id, host, &remove(revision))
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Conflict),
    );
    let Some(TeamCredentialEditRecord::Unreadable { revision }) = api
        .team_host_credential_record(&owner, vault.id, host)
        .await
        .unwrap()
    else {
        panic!("the replacement record should have its own revision")
    };
    assert_eq!(revision, current);
    assert!(
        api.set_team_host_credentials(&owner, vault.id, host, &remove(revision))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        api.team_host_credential_record(&owner, vault.id, host)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        team.snapshot(&owner)
            .await
            .unwrap()
            .records
            .iter()
            .any(|record| record.mutation == Mutation::put(profile.clone()))
    );
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn shared_host_credentials_are_private_to_members_and_separate_from_sync(pool: PgPool) {
    let fixture = setup(pool.clone(), std::convert::identity).await;
    let api = &fixture.api;
    let owner = token(&fixture.key, "owner", AUDIENCE);
    let editor = token(&fixture.key, "editor", AUDIENCE);
    let viewer = token(&fixture.key, "viewer", AUDIENCE);
    let outsider = token(&fixture.key, "outsider", AUDIENCE);
    let team = api.create_team(&owner, "Operations".into()).await.unwrap();
    for (member, role) in [(&editor, VaultRole::Editor), (&viewer, VaultRole::Viewer)] {
        let invite = api.invite(&owner, team.id, role).await.unwrap();
        api.join_team(member, invite.as_str()).await.unwrap();
    }

    let team_api = api.in_team(team.id);
    let host = Uuid::new_v4();
    let snapshot = team_api.snapshot(&owner).await.unwrap();
    let mutation = Mutation::put(Document::Profile {
        id: host,
        name: "Example".into(),
        host: "ssh.example.test".into(),
        port: None,
        username: String::new(),
        group_id: None,
        backspace: None,
        jump_hosts: None,
        terminal: TerminalSettings {
            telnet: Some(alumnus_sync_protocol::TelnetSettings {
                port: 22,
                ..Default::default()
            }),
            ..Default::default()
        },
        proxy: None,
        tags: Vec::new(),
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
    });
    let record = team_api
        .apply(
            &owner,
            &Operation {
                id: Uuid::new_v4(),
                cursor: snapshot.cursor,
                base_revision: None,
                mutation,
            },
        )
        .await
        .unwrap();
    assert!(
        api.team_host_credentials(&viewer, team.id, host)
            .await
            .unwrap()
            .is_none()
    );
    let credentials = TeamHostCredentials {
        host: "ssh.example.test".into(),
        port: 22,
        username: "shared-user".into(),
        password: Some(Zeroizing::new("test-shared-password".into())),
        key: Some(TeamPrivateKey {
            secret: Zeroizing::new("test-key-material".into()),
            passphrase: Some(Zeroizing::new("test-key-passphrase".into())),
        }),
        host_fingerprint: None,
    };
    let update = TeamCredentialUpdate {
        revision: None,
        credentials: Some(credentials.clone()),
    };
    assert_eq!(
        api.set_team_host_credentials(&viewer, team.id, host, &update)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Forbidden),
    );
    let revision = api
        .set_team_host_credentials(&editor, team.id, host, &update)
        .await
        .unwrap()
        .unwrap();
    let loaded = api
        .team_host_credentials(&viewer, team.id, host)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(loaded.revision, revision);
    assert!(loaded.credentials == credentials);
    assert_eq!(
        api.team_host_credentials(&outsider, team.id, host)
            .await
            .err()
            .unwrap()
            .code(),
        Some(ErrorCode::Forbidden),
    );
    assert_eq!(
        api.set_team_host_credentials(&owner, team.id, host, &update)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Conflict),
    );

    let snapshot = team_api.snapshot(&owner).await.unwrap();
    assert_eq!(snapshot.records, vec![record.clone()]);
    let ciphertext: Vec<u8> = sqlx::query_scalar(
        "SELECT ciphertext FROM team_host_credentials WHERE vault_id = $1 AND host_id = $2",
    )
    .bind(team.id)
    .bind(host)
    .fetch_one(&pool)
    .await
    .unwrap();
    for secret in [
        "shared-user",
        "test-shared-password",
        "test-key-material",
        "test-key-passphrase",
    ] {
        assert!(
            !ciphertext
                .windows(secret.len())
                .any(|window| window == secret.as_bytes())
        );
    }

    let telnet = alumnus_sync_protocol::CredentialProtocol::Telnet;
    let mut telnet_update = TeamCredentialUpdate {
        revision: None,
        credentials: Some(TeamHostCredentials {
            key: None,
            username: "telnet-user".into(),
            password: Some(Zeroizing::new("telnet-secret".into())),
            ..credentials.clone()
        }),
    };
    assert!(
        api.set_team_host_credentials_for(&owner, team.id, host, telnet, &update)
            .await
            .is_err()
    );
    assert!(
        api.set_team_host_credentials_for(&viewer, team.id, host, telnet, &telnet_update)
            .await
            .is_err()
    );
    let telnet_revision = api
        .set_team_host_credentials_for(&editor, team.id, host, telnet, &telnet_update)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(revision, telnet_revision);
    let saved = api
        .team_host_credentials_for(&viewer, team.id, host, telnet)
        .await
        .unwrap()
        .unwrap();
    assert!(Some(saved.credentials) == telnet_update.credentials);
    assert!(
        api.team_host_credentials_for(&outsider, team.id, host, telnet)
            .await
            .is_err()
    );
    assert_eq!(
        api.team_host_credentials(&owner, team.id, host)
            .await
            .unwrap()
            .unwrap()
            .revision,
        revision
    );
    assert!(
        api.set_team_host_credentials_for(&editor, team.id, host, telnet, &telnet_update)
            .await
            .is_err()
    );
    telnet_update.revision = Some(telnet_revision);
    telnet_update.credentials.as_mut().unwrap().port = 23;
    assert!(
        api.set_team_host_credentials_for(&editor, team.id, host, telnet, &telnet_update)
            .await
            .is_err()
    );
    let sealed: Vec<u8> = sqlx::query_scalar(
        "SELECT ciphertext FROM team_host_credentials WHERE protocol = 'telnet'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        !sealed
            .windows(b"telnet-secret".len())
            .any(|w| w == b"telnet-secret")
    );
    assert_eq!(
        team_api.snapshot(&owner).await.unwrap().records,
        vec![record.clone()]
    );

    api.set_vault_archived(&owner, team.id, true).await.unwrap();
    assert_eq!(
        api.team_host_credentials(&owner, team.id, host)
            .await
            .err()
            .unwrap()
            .code(),
        Some(ErrorCode::Forbidden),
    );
    api.set_vault_archived(&owner, team.id, false)
        .await
        .unwrap();
    assert_eq!(
        api.set_team_host_credentials(
            &owner,
            team.id,
            host,
            &TeamCredentialUpdate {
                revision: Some(revision),
                credentials: None,
            }
        )
        .await
        .unwrap(),
        None,
    );
    assert!(
        api.team_host_credentials(&viewer, team.id, host)
            .await
            .unwrap()
            .is_none()
    );
    api.set_team_host_credentials(&editor, team.id, host, &update)
        .await
        .unwrap();
    team_api
        .apply(
            &owner,
            &Operation {
                id: Uuid::new_v4(),
                cursor: snapshot.cursor,
                base_revision: Some(record.revision),
                mutation: Mutation::Delete {
                    key: record.mutation.key(),
                },
            },
        )
        .await
        .unwrap();
    let saved: i64 = sqlx::query_scalar("SELECT count(*) FROM team_host_credentials")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(saved, 0);
}
