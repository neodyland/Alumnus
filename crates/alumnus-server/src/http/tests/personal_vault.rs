use super::*;

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
pub(super) async fn personal_credential_stream_is_isolated_from_other_accounts_and_vaults(
    pool: PgPool,
) {
    let fixture = setup(pool, std::convert::identity).await;
    let owner = token(&fixture.key, "owner", AUDIENCE);
    let outsider = token(&fixture.key, "outsider", AUDIENCE);
    let team_id = fixture
        .api
        .create_team(&owner, "Team".into())
        .await
        .unwrap()
        .id;
    let team = fixture.api.in_team(team_id);
    let private = fixture.api.credentials();
    let snapshot = private.snapshot(&owner).await.unwrap();
    let document = Document::Credential {
        id: Uuid::new_v4(),
        sealed: "A".repeat(12 * 1024),
    };
    let operation = Operation {
        id: Uuid::new_v4(),
        cursor: snapshot.cursor.clone(),
        base_revision: None,
        mutation: Mutation::put(document.clone()),
    };
    let change = private.apply(&owner, &operation).await.unwrap();
    assert_eq!(change.mutation, Mutation::put(document));
    assert_eq!(
        private
            .changes(&owner, &snapshot.cursor)
            .await
            .unwrap()
            .records,
        vec![change]
    );
    assert!(
        private
            .snapshot(&outsider)
            .await
            .unwrap()
            .records
            .is_empty()
    );
    assert!(team.snapshot(&owner).await.unwrap().records.is_empty());
    assert!(
        fixture
            .api
            .snapshot(&owner)
            .await
            .unwrap()
            .records
            .is_empty()
    );
    let small = Operation {
        mutation: Mutation::put(Document::Credential {
            id: Uuid::new_v4(),
            sealed: "A".repeat(48),
        }),
        ..operation
    };
    assert_eq!(
        team.apply(&owner, &small).await.unwrap_err().code(),
        Some(ErrorCode::InvalidRequest)
    );
    assert_eq!(
        private
            .changes(&outsider, &snapshot.cursor)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::CursorExpired)
    );
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
pub(super) async fn two_devices_sync_an_identity_and_key_with_the_same_recovery_passphrase(
    pool: PgPool,
) {
    use alumnus_client_core::{
        Tokens,
        cloud::Authorization,
        keys,
        private_vault::{
            Credential, Error as VaultError, Identity, IdentityLink, PrivateVault, RecoveryMode,
        },
        store::CloudSettings,
    };
    let fixture = setup(pool, std::convert::identity).await;
    let directory = tempfile::tempdir().unwrap();
    let server = fixture.api.server().to_string();
    let account = Account {
        issuer: ISSUER.into(),
        subject: "owner".into(),
    };
    let connect = |device: &str| {
        let path = directory.path().join(device);
        let settings = CloudSettings {
            server: server.clone(),
            account: Some(account.clone()),
            display_name: None,
            teams: Vec::new(),
            identity: None,
        };
        let access = Zeroizing::new(token(&fixture.key, "owner", AUDIENCE));
        let api = fixture.api.clone();
        let account = account.clone();
        async move {
            let store = Store::open(&path).await.unwrap();
            let hosts = Replica::new(store, api, account.clone());
            let replica = Arc::new(hosts.credentials());
            let vault = PrivateVault::personal("fixture-owner".into(), replica.clone())
                .with_ephemeral_keyring();
            let hosts = hosts.with_private_vault("fixture-owner".into(), vault.clone());
            let auth = Authorization::start(
                settings,
                None,
                Tokens {
                    account,
                    access,
                    refresh: None,
                    expires_in: None,
                },
            )
            .await;
            (vault, replica, hosts, auth)
        }
    };
    let (first, first_replica, first_hosts, mut first_auth) = connect("first.sqlite3").await;
    let (second, second_replica, second_hosts, mut second_auth) = connect("second.sqlite3").await;
    let passphrase = Zeroizing::new("fixture custom passphrase for two devices".to_owned());
    first
        .unlock(
            passphrase.clone(),
            &mut first_auth,
            RecoveryMode::SetPassphrase,
        )
        .await
        .unwrap();
    let key_id = Uuid::new_v4();
    let secret = keys::generate(keys::KeyGeneration::Ed25519, None).unwrap();
    let described = keys::describe(&secret, None).unwrap();
    let key = Credential::Key {
        entry: alumnus_client_core::keychain::KeyEntry {
            id: key_id,
            label: "Deploy key".into(),
            algorithm: described.algorithm,
            public_key: described.public_key,
            fingerprint: described.fingerprint,
            passphrase_saved: false,
        },
        secret,
        passphrase: None,
    };
    let identity_id = Uuid::new_v4();
    let identity = Credential::Identity(Identity {
        label: "Deployment".into(),
        username: "deploy".into(),
        password: Some(Zeroizing::new("vault-fixture-password".into())),
        key: Some(key_id),
        links: vec![IdentityLink {
            association: "fixture-host-binding".into(),
            label: "Server".into(),
            fingerprint: None,
        }],
    });
    first.save(key_id, &key, None).await.unwrap();
    let saved = first.save(identity_id, &identity, None).await.unwrap();
    first.confirmed(&saved, &mut first_auth).await.unwrap();
    let access = token(&fixture.key, "owner", AUDIENCE);
    let group = record(Uuid::new_v4(), "private deployment group");
    let host = Document::Profile {
        id: Uuid::new_v4(),
        name: "private deployment host".into(),
        host: "internal.example.test".into(),
        port: Some(2222),
        username: "private-deploy-user".into(),
        group_id: Some(group.key().id),
        backspace: Default::default(),
        terminal: TerminalSettings {
            environment: vec![EnvironmentVariable {
                name: "ALUMNUS_TEST_ENV".into(),
                value: "private environment value".into(),
            }],
            ..TerminalSettings::default()
        },
        proxy: None,
        tags: vec!["private deployment tag".into()],
        jump_hosts: None,
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
    };
    let package = Document::SnippetPackage {
        id: Uuid::new_v4(),
        name: "Private operations package".into(),
    };
    let snippet = Document::Snippet {
        id: Uuid::new_v4(),
        name: "Check deployment".into(),
        script: "echo private snippet payload {{environment}}".into(),
        inputs: vec![alumnus_sync_protocol::SnippetInput {
            name: "environment".into(),
            optional: true,
            default_value: "staging".into(),
            escape: alumnus_sync_protocol::SnippetInputEscape::PowerShell,
        }],
        package_id: Some(package.key().id),
        targets: vec![host.key().id],
    };
    let expected = [&group, &host, &package, &snippet];
    for document in expected {
        first_hosts
            .edit(Mutation::put(document.clone()))
            .await
            .unwrap();
    }
    first_hosts.synchronize(&access).await.unwrap();
    assert!(matches!(
        second_hosts.synchronize(&access).await,
        Err(alumnus_client_core::replica::Error::Locked)
    ));
    let snapshot = fixture.api.snapshot(&access).await.unwrap();
    assert_eq!(snapshot.records.len(), expected.len());
    assert!(snapshot.records.iter().all(|change| matches!(
        &change.mutation,
        Mutation::Put { document } if matches!(document.as_ref(), Document::Encrypted { .. })
    )));
    let wire = serde_json::to_string(&snapshot).unwrap();
    let local = sqlx::SqlitePool::connect_with(
        sqlx::sqlite::SqliteConnectOptions::new().filename(directory.path().join("first.sqlite3")),
    )
    .await
    .unwrap();
    let cached: String =
        sqlx::query_scalar("SELECT state FROM replicas WHERE server LIKE '%?personal'")
            .fetch_one(&local)
            .await
            .unwrap();
    for value in [
        "private deployment",
        "internal.example.test",
        "private-deploy-user",
        "Private operations package",
        "private snippet payload",
        "ALUMNUS_TEST_ENV",
        "private environment value",
    ] {
        assert!(!wire.contains(value));
        assert!(!cached.contains(value));
    }

    assert!(
        second
            .unlock(
                Zeroizing::new("fixture incorrect passphrase for two devices".into()),
                &mut second_auth,
                RecoveryMode::Unlock,
            )
            .await
            .is_err()
    );
    assert!(matches!(
        second
            .unlock(
                Zeroizing::new("fixture replacement passphrase".into()),
                &mut second_auth,
                RecoveryMode::SetPassphrase
            )
            .await,
        Err(VaultError::AlreadyConfigured)
    ));
    assert!(!second.keys_ready().await.unwrap());
    second
        .unlock(passphrase, &mut second_auth, RecoveryMode::Unlock)
        .await
        .unwrap();
    second_hosts.synchronize(&access).await.unwrap();
    let documents = second_hosts.documents().await.unwrap();
    assert_eq!(documents.len(), expected.len());
    assert!(expected.iter().all(|document| documents.contains(document)));
    let records = second.records().await.unwrap();
    assert!(
        records
            .iter()
            .any(|record| record.document.key().id == identity_id && record.value == identity)
    );
    assert!(
        records
            .iter()
            .any(|record| record.document.key().id == key_id && record.value == key)
    );
    assert!(
        !serde_json::to_string(
            &fixture
                .api
                .credentials()
                .snapshot(&token(&fixture.key, "owner", AUDIENCE))
                .await
                .unwrap()
        )
        .unwrap()
        .contains("vault-fixture-password")
    );

    use alumnus_client_core::private_vault::TelnetLogin;
    let telnet = TelnetLogin {
        username: Some("telnet-user".into()),
        password: Some(Zeroizing::new("telnet-fixture-password".into())),
        identity: None,
    };
    let binding = "telnet-host-binding";
    first
        .set_telnet_login(binding, &TelnetLogin::default(), telnet.clone())
        .await
        .unwrap();
    first_replica.synchronize(&access).await.unwrap();
    second_replica.synchronize(&access).await.unwrap();
    assert!(second.telnet_login(binding).await.unwrap() == telnet);
    let wire =
        serde_json::to_string(&fixture.api.credentials().snapshot(&access).await.unwrap()).unwrap();
    for secret in ["telnet-user", "telnet-fixture-password", binding] {
        assert!(!wire.contains(secret));
    }
    let linked = TelnetLogin {
        identity: Some(identity_id),
        ..Default::default()
    };
    second
        .set_telnet_login(binding, &telnet, linked.clone())
        .await
        .unwrap();
    second_replica.synchronize(&access).await.unwrap();
    first_replica.synchronize(&access).await.unwrap();
    assert!(first.telnet_login(binding).await.unwrap() == linked);
    first.forget_telnet_login(binding).await.unwrap();

    first.delete(saved).await.unwrap();
    first_replica.synchronize(&access).await.unwrap();
    second_replica.synchronize(&access).await.unwrap();
    assert_eq!(second.records().await.unwrap().len(), 1);
}
