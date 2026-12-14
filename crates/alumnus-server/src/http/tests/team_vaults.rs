use super::*;

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
async fn archived_teams_are_visible_only_to_the_owner_and_restore_existing_access(pool: PgPool) {
    let fixture = setup(pool, std::convert::identity).await;
    let owner = token(&fixture.key, "owner", AUDIENCE);
    let editor = token(&fixture.key, "editor", AUDIENCE);
    let departing = token(&fixture.key, "departing", AUDIENCE);
    let invitee = token(&fixture.key, "invitee", AUDIENCE);
    let team = fixture
        .api
        .create_team(&owner, "Operations".into())
        .await
        .unwrap();
    let invite = fixture
        .api
        .invite(&owner, team.id, VaultRole::Editor)
        .await
        .unwrap();
    fixture
        .api
        .join_team(&editor, invite.as_str())
        .await
        .unwrap();
    let departure_invite = fixture
        .api
        .invite(&owner, team.id, VaultRole::Viewer)
        .await
        .unwrap();
    fixture
        .api
        .join_team(&departing, departure_invite.as_str())
        .await
        .unwrap();
    let pending_invite = fixture
        .api
        .invite(&owner, team.id, VaultRole::Viewer)
        .await
        .unwrap();

    let team_api = fixture.api.in_team(team.id);
    let snapshot = team_api.snapshot(&owner).await.unwrap();
    let record = Document::SnippetPackage {
        id: Uuid::new_v4(),
        name: "Operations snippets".into(),
    };
    let mutation = Mutation::put(record);
    let operation = Operation {
        id: Uuid::new_v4(),
        cursor: snapshot.cursor,
        base_revision: None,
        mutation: mutation.clone(),
    };
    team_api.apply(&editor, &operation).await.unwrap();
    assert_eq!(
        fixture
            .api
            .set_vault_archived(&editor, team.id, true)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Forbidden)
    );

    let archived = fixture
        .api
        .set_vault_archived(&owner, team.id, true)
        .await
        .unwrap();
    assert!(archived.archived);
    assert!(fixture.api.teams(&owner).await.unwrap().is_empty());
    assert!(fixture.api.teams(&editor).await.unwrap().is_empty());
    assert_eq!(
        fixture.api.teams_with_archives(&owner).await.unwrap(),
        vec![archived]
    );
    assert!(
        fixture
            .api
            .teams_with_archives(&editor)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        team_api.snapshot(&editor).await.unwrap_err().code(),
        Some(ErrorCode::Forbidden)
    );
    assert_eq!(
        fixture
            .api
            .set_vault_archived(&editor, team.id, false)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Forbidden)
    );
    assert_eq!(
        fixture
            .api
            .invite(&owner, team.id, VaultRole::Editor)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Forbidden)
    );
    assert_eq!(
        fixture
            .api
            .join_team(&invitee, pending_invite.as_str())
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::InvalidInvitation)
    );
    let departing_id = fixture
        .api
        .vault_members(&owner, team.id)
        .await
        .unwrap()
        .into_iter()
        .find(|member| member.subject == "departing")
        .unwrap()
        .id;
    assert_eq!(
        fixture
            .api
            .set_vault_member_role(&owner, team.id, departing_id, VaultRole::Editor)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Forbidden),
    );
    assert_eq!(
        fixture
            .api
            .remove_vault_member(&editor, team.id, departing_id)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Forbidden),
    );
    fixture
        .api
        .remove_vault_member(&owner, team.id, departing_id)
        .await
        .unwrap();

    let archive = team_api.snapshot(&owner).await.unwrap();
    assert_eq!(archive.records[0].mutation, mutation);
    let edit = Operation {
        id: Uuid::new_v4(),
        cursor: archive.cursor,
        base_revision: Some(archive.records[0].revision),
        mutation: Mutation::Delete {
            key: mutation.key(),
        },
    };
    assert_eq!(
        team_api.apply(&owner, &edit).await.unwrap_err().code(),
        Some(ErrorCode::Forbidden)
    );

    assert_eq!(
        fixture
            .api
            .set_vault_archived(&owner, team.id, false)
            .await
            .unwrap(),
        team
    );
    assert_eq!(
        fixture.api.teams(&editor).await.unwrap()[0].role,
        VaultRole::Editor
    );
    assert_eq!(
        team_api.snapshot(&editor).await.unwrap().records[0].mutation,
        mutation
    );
    assert_eq!(
        team_api.snapshot(&departing).await.unwrap_err().code(),
        Some(ErrorCode::Forbidden)
    );
    team_api.apply(&editor, &edit).await.unwrap();
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
pub(super) async fn forwarding_rules_sync_between_devices_in_personal_and_team_vaults(
    pool: PgPool,
) {
    use alumnus_sync_protocol::{Forwarding, ForwardingMode};

    let fixture = setup(pool, std::convert::identity).await;
    let owner = token(&fixture.key, "owner", AUDIENCE);
    let team = fixture
        .api
        .create_team(&owner, "Operations".into())
        .await
        .unwrap();
    let account = Account {
        issuer: ISSUER.into(),
        subject: "owner".into(),
    };
    let directory = tempfile::tempdir().unwrap();
    let replica = async |file| {
        protected_replica(
            Store::open(&directory.path().join(file)).await.unwrap(),
            fixture.api.clone(),
            account.clone(),
        )
    };
    let writer = replica("left.sqlite").await;
    let reader = replica("right.sqlite").await;
    let rule = Document::ForwardingRule {
        id: Uuid::new_v4(),
        name: "SOCKS listener".into(),
        ssh_host: Some(Uuid::new_v4()),
        forwarding: Forwarding {
            mode: ForwardingMode::Dynamic,
            listen: SocketAddr::from((Ipv4Addr::LOCALHOST, 1080)),
            destination: None,
        },
    };
    let change = Mutation::put(rule.clone());
    writer.edit(change.clone()).await.unwrap();
    writer.synchronize(&owner).await.unwrap();
    reader.synchronize(&owner).await.unwrap();
    assert_eq!(reader.documents().await.unwrap(), vec![rule.clone()]);
    let personal = fixture.api.snapshot(&owner).await.unwrap();
    assert!(matches!(
        &personal.records[0].mutation,
        Mutation::Put { document } if matches!(document.as_ref(), Document::Encrypted { key, .. } if *key == rule.key())
    ));

    let team_writer = writer.team(team.id);
    let team_reader = reader.team(team.id);
    team_writer.edit(change.clone()).await.unwrap();
    team_writer.synchronize(&owner).await.unwrap();
    team_reader.synchronize(&owner).await.unwrap();
    assert_eq!(team_reader.documents().await.unwrap(), vec![rule]);
    let shared = fixture.api.in_team(team.id).snapshot(&owner).await.unwrap();
    assert_eq!(shared.records[0].mutation, change);
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
pub(super) async fn moving_saved_snippet_packages_between_vaults_preserves_their_contents(
    pool: PgPool,
) {
    use alumnus_client_core::{
        Tokens,
        cloud::Authorization,
        replica::{MoveDestination, RecordMove, StorageMove},
        store::CloudSettings,
    };

    let fixture = setup(pool, std::convert::identity).await;
    let access = token(&fixture.key, "owner", AUDIENCE);
    let vault = fixture
        .api
        .create_team(&access, "Operations".into())
        .await
        .unwrap();
    let account = Account {
        issuer: ISSUER.into(),
        subject: "owner".into(),
    };
    let settings = CloudSettings {
        server: fixture.api.server().to_string(),
        account: Some(account.clone()),
        display_name: None,
        teams: Vec::new(),
        identity: None,
    };
    let mut authorization = Authorization::start(
        settings,
        None,
        Tokens {
            account: account.clone(),
            access: Zeroizing::new(access.clone()),
            refresh: None,
            expires_in: None,
        },
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("snippet-move.sqlite3"))
        .await
        .unwrap();
    let personal = protected_replica(store.clone(), fixture.api.clone(), account);
    let team = personal.team(vault.id);
    let package = || Document::SnippetPackage {
        id: Uuid::new_v4(),
        name: "Deploy package".into(),
    };
    let snippet = |package_id| Document::Snippet {
        id: Uuid::new_v4(),
        name: "Check status".into(),
        script: "echo status".into(),
        inputs: Vec::new(),
        package_id,
        targets: Vec::new(),
    };
    let local_package = package();
    let local_snippet = snippet(Some(local_package.key().id));
    store.save_local(&local_package).await.unwrap();
    store.save_local(&local_snippet).await.unwrap();

    let personal_package = package();
    let personal_snippet = snippet(Some(personal_package.key().id));
    let transfer = StorageMove::record(
        RecordMove {
            source: local_package,
            destination: personal_package.clone(),
        },
        Some(vec![RecordMove {
            source: local_snippet,
            destination: personal_snippet.clone(),
        }]),
    );
    personal
        .move_with_credentials(MoveDestination::Cloud, transfer, Vec::new())
        .await
        .ok()
        .unwrap();
    personal.synchronize(&access).await.unwrap();
    assert!(store.local_documents().await.unwrap().is_empty());
    let wire = fixture.api.snapshot(&access).await.unwrap();
    assert_eq!(wire.records.len(), 2);
    assert!(
        !serde_json::to_string(&wire)
            .unwrap()
            .contains("echo status")
    );

    let team_package = package();
    let team_snippet = snippet(Some(team_package.key().id));
    let transfer = StorageMove::record(
        RecordMove {
            source: personal_package,
            destination: team_package.clone(),
        },
        Some(vec![RecordMove {
            source: personal_snippet,
            destination: team_snippet.clone(),
        }]),
    );
    team.move_into_vault_with_credentials(
        Some(&personal),
        transfer,
        Vec::new(),
        &mut authorization,
    )
    .await
    .ok()
    .unwrap();
    personal.synchronize(&access).await.unwrap();
    assert!(
        fixture
            .api
            .snapshot(&access)
            .await
            .unwrap()
            .records
            .is_empty()
    );
    let snapshot = fixture
        .api
        .in_team(vault.id)
        .snapshot(&access)
        .await
        .unwrap();
    assert_eq!(snapshot.records.len(), 2);
    for document in [team_package, team_snippet] {
        assert!(
            snapshot
                .records
                .iter()
                .any(|change| change.mutation == Mutation::put(document.clone()))
        );
    }
}

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
pub(super) async fn team_vaults_isolate_records_and_enforce_invitation_roles(pool: PgPool) {
    let fixture = setup(pool, std::convert::identity).await;
    let api = &fixture.api;
    let owner = token(&fixture.key, "owner", AUDIENCE);
    let editor = token(&fixture.key, "editor", AUDIENCE);
    let viewer = token(&fixture.key, "viewer", AUDIENCE);
    let outsider = token(&fixture.key, "outsider", AUDIENCE);
    let team = api
        .create_team(&owner, "Infrastructure".into())
        .await
        .unwrap();
    let other = api.create_team(&owner, "Development".into()).await.unwrap();
    assert_eq!(team.role, VaultRole::Owner);
    assert_eq!(
        api.teams(&owner).await.unwrap(),
        vec![other.clone(), team.clone()]
    );
    assert!(api.teams(&outsider).await.unwrap().is_empty());

    let editor_link = api
        .invite(&owner, team.id, VaultRole::Editor)
        .await
        .unwrap();
    let viewer_link = api
        .invite(&owner, team.id, VaultRole::Viewer)
        .await
        .unwrap();
    assert_eq!(
        api.join_team(&owner, editor_link.as_str())
            .await
            .unwrap()
            .role,
        VaultRole::Owner,
    );
    assert_eq!(
        api.join_team(&editor, editor_link.as_str())
            .await
            .unwrap()
            .role,
        VaultRole::Editor
    );
    assert_eq!(
        api.join_team(&viewer, viewer_link.as_str())
            .await
            .unwrap()
            .role,
        VaultRole::Viewer
    );
    assert_eq!(
        api.join_team(&outsider, editor_link.as_str())
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::InvalidInvitation)
    );
    assert_eq!(
        api.invite(&editor, team.id, VaultRole::Editor)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Forbidden)
    );
    let shared = api.in_team(team.id);
    let second = api.in_team(other.id);
    assert_eq!(
        shared.snapshot(&outsider).await.unwrap_err().code(),
        Some(ErrorCode::Forbidden)
    );
    assert_eq!(
        second.snapshot(&editor).await.unwrap_err().code(),
        Some(ErrorCode::Forbidden)
    );
    let personal_cursor = api.snapshot(&owner).await.unwrap().cursor;
    assert_eq!(
        shared
            .changes(&owner, &personal_cursor)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::CursorExpired)
    );

    let group = Uuid::new_v4();
    let mutation = Mutation::put(record(group, "Shared SSH hosts"));
    let operation = Operation {
        id: Uuid::new_v4(),
        cursor: shared.snapshot(&viewer).await.unwrap().cursor,
        base_revision: None,
        mutation: mutation.clone(),
    };
    assert_eq!(
        shared.apply(&viewer, &operation).await.unwrap_err().code(),
        Some(ErrorCode::Forbidden)
    );
    shared.apply(&editor, &operation).await.unwrap();
    assert_eq!(
        shared.snapshot(&viewer).await.unwrap().records[0].mutation,
        mutation
    );
    assert!(api.snapshot(&owner).await.unwrap().records.is_empty());
    assert!(second.snapshot(&owner).await.unwrap().records.is_empty());
    assert_eq!(
        second
            .changes(&owner, &operation.cursor)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::CursorExpired)
    );

    let dir = tempfile::tempdir().unwrap();
    let personal = protected_replica(
        Store::open(&dir.path().join("vaults.sqlite"))
            .await
            .unwrap(),
        api.clone(),
        Account {
            issuer: ISSUER.into(),
            subject: "owner".into(),
        },
    );
    let first = personal.team(team.id);
    let second = personal.team(other.id);
    personal
        .edit(Mutation::put(record(group, "Personal SSH hosts")))
        .await
        .unwrap();
    first.synchronize(&owner).await.unwrap();
    second.synchronize(&owner).await.unwrap();
    assert_eq!(
        first.documents().await.unwrap(),
        vec![record(group, "Shared SSH hosts")]
    );
    let package = Document::SnippetPackage {
        id: Uuid::new_v4(),
        name: "Shared operations package".into(),
    };
    let snippet = Document::Snippet {
        id: Uuid::new_v4(),
        name: "Check status".into(),
        script: "echo team snippet payload".into(),
        inputs: Vec::new(),
        package_id: Some(package.key().id),
        targets: Vec::new(),
    };
    let host = Document::Profile {
        id: Uuid::new_v4(),
        name: "Shared staging host".into(),
        host: "staging.example.test".into(),
        port: Some(22),
        username: "developer".into(),
        group_id: Some(group),
        backspace: None,
        terminal: TerminalSettings {
            startup_snippet: Some(snippet.key().id),
            environment: vec![EnvironmentVariable {
                name: "APP_ENV".into(),
                value: "shared staging".into(),
            }],
            ..TerminalSettings::default()
        },
        proxy: Some(ProxySettings {
            kind: ProxyKind::Socks5,
            host: "proxy.example.test".into(),
            port: 1080,
            requires_authentication: true,
        }),
        tags: Vec::new(),
        jump_hosts: None,
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
    };
    for document in [package, snippet, host] {
        let mutation = Mutation::put(document);
        first.edit(mutation.clone()).await.unwrap();
        first.synchronize(&editor).await.unwrap();
        let snapshot = shared.snapshot(&viewer).await.unwrap();
        assert!(
            snapshot
                .records
                .iter()
                .any(|change| change.mutation == mutation)
        );
    }
    assert_eq!(
        personal.documents().await.unwrap(),
        vec![record(group, "Personal SSH hosts")]
    );
    assert!(second.documents().await.unwrap().is_empty());
    assert_eq!(
        api.vault_members(&editor, team.id)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::Forbidden)
    );
    let members = api.vault_members(&owner, team.id).await.unwrap();
    let editor_id = members
        .iter()
        .find(|member| member.subject == "editor")
        .unwrap()
        .id;
    api.set_vault_member_role(&owner, team.id, editor_id, VaultRole::Viewer)
        .await
        .unwrap();
    assert_eq!(
        shared.apply(&editor, &operation).await.unwrap_err().code(),
        Some(ErrorCode::Forbidden)
    );
    api.remove_vault_member(&owner, team.id, editor_id)
        .await
        .unwrap();
    assert_eq!(
        shared.snapshot(&editor).await.unwrap_err().code(),
        Some(ErrorCode::Forbidden)
    );
    let invite = api
        .invite(&owner, team.id, VaultRole::Viewer)
        .await
        .unwrap();
    api.revoke_invite(&owner, team.id, invite.as_str())
        .await
        .unwrap();
    assert_eq!(
        api.join_team(&outsider, invite.as_str())
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::InvalidInvitation)
    );
}
