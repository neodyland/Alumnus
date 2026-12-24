use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use uuid::Uuid;
use zeroize::Zeroizing;

use super::*;
use crate::credentials::SecretStore;

#[derive(Default)]
struct TestSecrets(Mutex<HashMap<(String, String), Vec<u8>>>);

impl SecretStore for TestSecrets {
    fn read(&self, category: &str, id: &str) -> keyring::Result<Zeroizing<Vec<u8>>> {
        self.0
            .lock()
            .unwrap()
            .get(&(category.into(), id.into()))
            .cloned()
            .map(Zeroizing::new)
            .ok_or(keyring::Error::NoEntry)
    }

    fn write(&self, category: &str, id: &str, value: &[u8]) -> keyring::Result<()> {
        self.0
            .lock()
            .unwrap()
            .insert((category.into(), id.into()), value.to_vec());
        Ok(())
    }

    fn remove(&self, category: &str, id: &str) -> keyring::Result<()> {
        self.0.lock().unwrap().remove(&(category.into(), id.into()));
        Ok(())
    }
}

async fn store() -> Store {
    Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap()
}

#[tokio::test]
async fn host_stars_are_scoped_to_the_device_connection_and_vault() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("stars.sqlite3");
    let store = Store::open(&path).await.unwrap();
    let connection = store
        .save_cloud_connection(CloudSettings {
            server: "https://example.test".into(),
            identity: None,
            display_name: None,
            account: Some(crate::Account {
                issuer: "password".into(),
                subject: "alice".into(),
            }),
            teams: Vec::new(),
        })
        .await
        .unwrap()
        .id;
    let local = HostStar {
        connection: None,
        team: None,
        host: Uuid::new_v4(),
    };
    let personal = HostStar {
        connection: Some(connection),
        ..local
    };
    let team = HostStar {
        team: Some(Uuid::new_v4()),
        ..personal
    };
    store
        .update_host_stars(&[(local, true), (personal, true), (team, true)])
        .await
        .unwrap();
    store.pool.close().await;
    let store = Store::open(&path).await.unwrap();
    assert_eq!(
        store.host_stars().await.unwrap(),
        [local, personal, team].into()
    );
    store
        .update_host_stars(&[(personal, false), (team, true)])
        .await
        .unwrap();
    assert_eq!(store.host_stars().await.unwrap(), [local, team].into());
    store
        .remove_cloud_connection_with_secrets(connection, Arc::new(TestSecrets::default()))
        .await
        .unwrap();
    assert!(matches!(
        store
            .update_host_stars(&[(local, false), (team, true)])
            .await,
        Err(StoreError::MissingCloud)
    ));
    assert_eq!(store.host_stars().await.unwrap(), [local].into());
}

#[tokio::test]
async fn last_usage_is_local_scoped_and_does_not_regress_on_a_late_write() {
    use library_usage::Item;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("usage.sqlite3");
    let store = Store::open(&path).await.unwrap();
    let connection = store
        .save_cloud_connection(CloudSettings {
            server: "https://example.test".into(),
            identity: None,
            display_name: None,
            account: Some(crate::Account {
                issuer: "password".into(),
                subject: "alice".into(),
            }),
            teams: Vec::new(),
        })
        .await
        .unwrap()
        .id;
    let key = EntityKey {
        id: Uuid::new_v4(),
        kind: EntityKind::Profile,
    };
    let local = Item::Record {
        connection: None,
        team: None,
        key,
    };
    let team = Item::Record {
        connection: Some(connection),
        team: Some(Uuid::new_v4()),
        key,
    };
    let endpoint = Item::known_host("TEST.example", 2222);
    store
        .record_library_usage(&[team.clone(), endpoint.clone()], 15)
        .await
        .unwrap();
    store
        .record_library_usage(std::slice::from_ref(&local), 20)
        .await
        .unwrap();
    store
        .record_library_usage(std::slice::from_ref(&local), 10)
        .await
        .unwrap();
    store.pool.close().await;
    let store = Store::open(&path).await.unwrap();
    let history = store.library_usage().await.unwrap();
    assert_eq!(history[&local], 20);
    assert_eq!(history[&team], 15);
    assert_eq!(history[&Item::known_host("test.example", 2222)], 15);
    assert!(!history.contains_key(&Item::known_host("test.example", 22)));
    store
        .remove_cloud_connection_with_secrets(connection, Arc::new(TestSecrets::default()))
        .await
        .unwrap();
    assert!(matches!(
        store.record_library_usage(&[team], 30).await,
        Err(StoreError::MissingCloud)
    ));
    assert_eq!(
        store.library_usage().await.unwrap(),
        [(local, 20), (endpoint, 15)].into()
    );
}

#[tokio::test]
async fn cache_reset_archives_only_the_selected_connection() {
    let store = store().await;
    let connection = store
        .save_cloud_connection(CloudSettings {
            server: "https://example.test".into(),
            identity: None,
            display_name: None,
            account: Some(crate::Account {
                issuer: "issuer".into(),
                subject: "selected".into(),
            }),
            teams: Vec::new(),
        })
        .await
        .unwrap();
    let namespaces = [
        "https://example.test/",
        "https://example.test/?credentials",
        "https://example.test/?personal",
        "https://example.test/?vault=team",
    ];
    let archived_state = "\"unreadable-encrypted-cache\"";
    for (server, subject) in namespaces
        .into_iter()
        .map(|server| (server, "selected"))
        .chain([
            ("https://example.test/?personal", "other"),
            ("https://other.test/?personal", "selected"),
        ])
    {
        sqlx::query(
            "INSERT INTO replicas (server, issuer, subject, state) VALUES (?, 'issuer', ?, ?)",
        )
        .bind(server)
        .bind(subject)
        .bind(archived_state)
        .execute(&store.pool)
        .await
        .unwrap();
    }

    store.reset_cloud_cache(connection.id).await.unwrap();
    store.reset_cloud_cache(connection.id).await.unwrap();

    let restored: Vec<(String, String)> =
        sqlx::query_as("SELECT server, subject FROM replicas ORDER BY server")
            .fetch_all(&store.pool)
            .await
            .unwrap();
    assert_eq!(
        restored,
        vec![
            ("https://example.test/?personal".into(), "other".into()),
            ("https://other.test/?personal".into(), "selected".into()),
        ]
    );
    let archived: Vec<(String, String)> =
        sqlx::query_as("SELECT server, state FROM replica_backups ORDER BY server")
            .fetch_all(&store.pool)
            .await
            .unwrap();
    assert_eq!(
        archived,
        namespaces.map(|server| (server.to_owned(), archived_state.to_owned()))
    );
    assert_eq!(
        store.cloud_preferences().await.unwrap().connections[0].id,
        connection.id
    );
}

#[tokio::test]
async fn cloud_accounts_keep_their_own_settings_across_sign_in_and_sign_out() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cloud.sqlite3");
    let store = Store::open(&path).await.unwrap();
    let settings = |server: &str, subject: &str| CloudSettings {
        server: server.into(),
        account: Some(crate::Account {
            issuer: "password".into(),
            subject: subject.into(),
        }),
        identity: None,
        display_name: Some(subject.into()),
        teams: Vec::new(),
    };
    let original = store
        .save_cloud_connection(settings("https://work.example/", "alice"))
        .await
        .unwrap();
    store
        .set_default_cloud_connection(Some(original.id))
        .await
        .unwrap();
    let scoped_replicas = [
        ("https://work.example/?personal", "alice", false),
        (
            "https://work.example/?vault=3d49a70f-9ad2-4e40-9ad2-4beac4e46b48",
            "alice",
            false,
        ),
        ("https://home.example/?personal", "alice", true),
        ("https://work.example/?personal", "bob", true),
    ];
    for (server, subject, _) in scoped_replicas {
        sqlx::query("INSERT INTO replicas VALUES (?, 'password', ?, '{}')")
            .bind(server)
            .bind(subject)
            .execute(&store.pool)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO replica_backups (reset_id, server, issuer, subject, state)
         SELECT 'previous-reset', server, issuer, subject, state FROM replicas",
    )
    .execute(&store.pool)
    .await
    .unwrap();
    let (colleague, personal) = tokio::join!(
        store.save_cloud_connection(settings("https://work.example/", "bob")),
        store.save_cloud_connection(settings("https://home.example/", "alice")),
    );
    let colleague = colleague.unwrap();
    let personal = personal.unwrap();
    let team = alumnus_sync_protocol::TeamVault {
        id: Uuid::new_v4(),
        name: "Work".into(),
        role: alumnus_sync_protocol::VaultRole::Editor,
        archived: false,
    };
    let (updated, changed_default) = tokio::join!(
        store.set_cloud_teams(colleague.id, vec![team.clone()]),
        store.set_default_cloud_connection(Some(personal.id)),
    );
    updated.unwrap();
    changed_default.unwrap();
    let signed_in_again = store
        .save_cloud_connection(settings("https://work.example/", "bob"))
        .await
        .unwrap();
    assert_eq!(signed_in_again.id, colleague.id);
    assert_eq!(signed_in_again.settings.teams, vec![team.clone()]);
    let archived = alumnus_sync_protocol::TeamVault {
        archived: true,
        ..team.clone()
    };
    let unrelated = alumnus_sync_protocol::TeamVault {
        id: Uuid::new_v4(),
        ..team.clone()
    };
    store
        .set_cloud_teams(colleague.id, vec![team.clone(), unrelated.clone()])
        .await
        .unwrap();
    store
        .save_cloud_team(colleague.id, archived.clone())
        .await
        .unwrap();
    let secrets = Arc::new(TestSecrets::default());
    let alice_scope =
        crate::credentials::identifier(&["https://work.example/", "password", "alice"]);
    let host = crate::ssh::Target {
        host: "router.example".into(),
        port: 22,
        username: "root".into(),
    };
    let profile = Uuid::new_v4();
    let work_ssh = crate::ssh::compatibility::LegacyRsaHostKey::new(
        &alice_scope,
        profile,
        &host,
        Some(original.id),
    );
    let personal_ssh = crate::ssh::compatibility::LegacyRsaHostKey::new(
        "personal",
        profile,
        &host,
        Some(personal.id),
    );
    work_ssh.set_allowed(&store, true).await.unwrap();
    personal_ssh.set_allowed(&store, true).await.unwrap();
    secrets
        .write("Alumnus private vault", &alice_scope, b"master-key")
        .unwrap();
    store
        .remove_cloud_connection_with_secrets(original.id, secrets.clone())
        .await
        .unwrap();
    assert!(!work_ssh.is_allowed(&store).await.unwrap());
    assert!(personal_ssh.is_allowed(&store).await.unwrap());
    assert!(matches!(
        work_ssh.set_allowed(&store, true).await,
        Err(StoreError::MissingCloud)
    ));
    assert!(matches!(
        secrets.read("Alumnus private vault", &alice_scope),
        Err(keyring::Error::NoEntry)
    ));
    for (server, subject, survives) in scoped_replicas {
        let present: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM replicas WHERE server = ? AND subject = ?)",
        )
        .bind(server)
        .bind(subject)
        .fetch_one(&store.pool)
        .await
        .unwrap();
        assert_eq!(present, survives, "{subject} {server}");
        let backup: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM replica_backups WHERE server = ? AND subject = ?)",
        )
        .bind(server)
        .bind(subject)
        .fetch_one(&store.pool)
        .await
        .unwrap();
        assert_eq!(backup, survives, "backup for {subject} {server}");
    }
    drop(store);

    let store = Store::open(&path).await.unwrap();
    let saved = store.cloud_preferences().await.unwrap();
    assert_eq!(saved.default_connection, Some(personal.id));
    assert_eq!(saved.connections.len(), 2);
    let work = saved
        .connections
        .iter()
        .find(|connection| connection.id == colleague.id)
        .unwrap();
    assert_eq!(work.settings.teams, vec![archived, unrelated.clone()]);
    store
        .save_cloud_team(colleague.id, team.clone())
        .await
        .unwrap();
    let restored = store.cloud_preferences().await.unwrap();
    let work = restored
        .connections
        .iter()
        .find(|connection| connection.id == colleague.id)
        .unwrap();
    assert_eq!(work.settings.teams, vec![team, unrelated]);
    assert!(matches!(
        store.set_cloud_teams(original.id, Vec::new()).await,
        Err(StoreError::MissingCloud)
    ));

    store
        .remove_cloud_connection_with_secrets(personal.id, secrets)
        .await
        .unwrap();
    let saved = store.cloud_preferences().await.unwrap();
    assert_eq!(saved.default_connection, None);
    assert_eq!(saved.connections.len(), 1);
    assert_eq!(saved.connections[0].id, colleague.id);
}

#[tokio::test]
async fn removing_a_cloud_connection_deletes_its_saved_and_legacy_secrets() {
    use crate::credentials::{
        SshSecret,
        local_secrets::tests::{FakeKeychain, local_secrets},
    };

    let store = store().await;
    let connection = store
        .save_cloud_connection(CloudSettings {
            server: "https://work.example/".into(),
            identity: None,
            display_name: None,
            account: Some(crate::Account {
                issuer: "password".into(),
                subject: "alice".into(),
            }),
            teams: Vec::new(),
        })
        .await
        .unwrap();
    let mut tx = store.begin_write().await.unwrap();
    for (category, id) in [
        (SshSecret::Profile, "profile"),
        (SshSecret::SessionPassword, "password"),
        (SshSecret::AgentForwarding, "agent"),
        (SshSecret::StartupSnippet, "startup"),
    ] {
        Store::track_cloud_secret(&mut tx, connection.id, category, id)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    let scope = crate::credentials::identifier(&["https://work.example/", "password", "alice"]);
    let keychain = FakeKeychain::with(&[
        ("Alumnus SSH startup snippet", "startup", b"legacy approval"),
        ("Alumnus private vault", &scope, b"legacy vault key"),
    ]);
    let secrets = local_secrets(&store, keychain.clone()).await;
    let writer = secrets.clone();
    tokio::task::spawn_blocking(move || {
        for (category, id) in [
            ("Alumnus SSH profile", "profile"),
            ("Alumnus SSH password", "password"),
            ("Alumnus SSH agent forwarding", "agent"),
            ("Alumnus SSH password", "unrelated"),
        ] {
            writer.write(category, id, b"saved").unwrap();
        }
    })
    .await
    .unwrap();

    store
        .remove_cloud_connection_with_secrets(connection.id, secrets)
        .await
        .unwrap();

    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT category, id FROM local_secrets ORDER BY category, id")
            .fetch_all(&store.pool)
            .await
            .unwrap();
    assert_eq!(
        rows,
        vec![("Alumnus SSH password".to_owned(), "unrelated".to_owned())]
    );
    let mut items: Vec<_> = keychain.items.lock().unwrap().keys().cloned().collect();
    items.sort();
    assert_eq!(
        items,
        vec![("Alumnus secrets".to_owned(), "master-key".to_owned())]
    );
}

#[tokio::test]
async fn appearance_and_terminal_settings_survive_reopening() {
    use alumnus_sync_protocol::{InterfaceColor, InterfacePalette, InterfacePaletteBase};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("appearance.sqlite3");
    let store = Store::open(&path).await.unwrap();
    let terminal = TerminalPreferences {
        autoreconnect: false,
        copy_on_selection: true,
        allow_osc52_copy: true,
        record_session_output: true,
        session_log_days: 0,
        bell_sound: true,
        bright_bold: false,
        clear_snippet_inputs_on_success: false,
        emulation: crate::ssh::TerminalType::Vt100,
        colorterm: crate::ssh::ColorTerm::Bit24,
        font_size: 17,
        theme: TerminalTheme::Midnight,
        keyword_highlighting: KeywordHighlighting {
            enabled: false,
            error: 0xff8246,
            ..KeywordHighlighting::default()
        },
        detect_os: false,
        keepalive_interval_secs: 25,
        scrollback_rows: 0,
        post_quantum_key_exchange: false,
        save_connected_hosts: true,
    };
    let shortcuts = ShortcutPreferences {
        enabled: false,
        bindings: [
            ("new_tab".into(), Some("ctrl-shift-t".into())),
            ("open_hosts".into(), None),
        ]
        .into(),
    };
    let palette = InterfacePalette {
        base: InterfacePaletteBase::Light,
        colors: [(InterfaceColor::Accent, 0x264b79)].into(),
    };
    let theme_sync = ThemeSyncPreference {
        connection: Uuid::new_v4(),
        change: Uuid::new_v4(),
        dirty: true,
    };
    store
        .set_appearance(&AppearancePreferences {
            library_sort: [
                (library_usage::Page::Hosts, library_usage::Order::Newest),
                (
                    library_usage::Page::KnownHosts,
                    library_usage::Order::Descending,
                ),
            ]
            .into(),
            terminal,
            interface_font: Some("Inter".into()),
            interface_font_fallbacks: vec!["Meiryo".into(), "Segoe UI Emoji".into()],
            terminal_font: Some("DejaVu Sans Mono".into()),
            terminal_font_fallbacks: vec!["Noto Sans CJK JP".into()],
            reduce_motion: true,
            theme: InterfaceTheme::Light,
            interface_palette: Some(palette.clone()),
            theme_sync: Some(theme_sync),
            local_terminal_path: Some(std::path::PathBuf::from("shell")),
            shortcuts: shortcuts.clone(),
        })
        .await
        .unwrap();
    drop(store);

    let saved = Store::open(&path)
        .await
        .unwrap()
        .appearance()
        .await
        .unwrap();
    assert_eq!(saved.interface_font.as_deref(), Some("Inter"));
    assert_eq!(saved.interface_font_fallbacks, ["Meiryo", "Segoe UI Emoji"]);
    assert_eq!(saved.terminal_font_fallbacks, ["Noto Sans CJK JP"]);
    assert_eq!(
        saved.library_sort[&library_usage::Page::Hosts],
        library_usage::Order::Newest
    );
    assert_eq!(
        saved.library_sort[&library_usage::Page::KnownHosts],
        library_usage::Order::Descending
    );
    assert_eq!(saved.terminal_font.as_deref(), Some("DejaVu Sans Mono"));
    assert!(saved.reduce_motion);
    assert_eq!(saved.theme, InterfaceTheme::Light);
    assert_eq!(saved.interface_palette, Some(palette));
    assert_eq!(saved.theme_sync, Some(theme_sync));
    assert_eq!(saved.local_terminal_path, Some("shell".into()));
    assert_eq!(saved.shortcuts.enabled, shortcuts.enabled);
    assert_eq!(saved.shortcuts.bindings, shortcuts.bindings);
    assert!(saved.terminal == terminal);
    assert_eq!(
        saved.terminal.scrollback_limit(),
        TerminalPreferences::MAX_SCROLLBACK_ROWS as usize
    );
}

#[test]
fn saved_font_and_motion_preferences_gain_the_terminal_defaults() {
    let saved: AppearancePreferences = serde_json::from_value(serde_json::json!({
        "interface_font": "Inter",
        "terminal_font": null,
        "reduce_motion": true
    }))
    .unwrap();
    assert!(saved.interface_font_fallbacks.is_empty());
    assert!(saved.terminal_font_fallbacks.is_empty());
    assert!(saved.terminal == TerminalPreferences::default());
    assert!(saved.shortcuts.enabled);
    assert!(saved.shortcuts.bindings.is_empty());
    assert_eq!(saved.theme, InterfaceTheme::Auto);
    assert!(saved.interface_palette.is_none());
    assert!(saved.theme_sync.is_none());
    assert!(saved.reduce_motion);
}

#[test]
fn older_terminal_preferences_gain_defaults_for_new_settings() {
    let saved: TerminalPreferences =
        serde_json::from_value(serde_json::json!({"autoreconnect": false})).unwrap();
    assert!(saved.clear_snippet_inputs_on_success);
    assert!(!saved.record_session_output);
    assert_eq!(saved.session_log_days, 30);
    assert_eq!(saved.colorterm, crate::ssh::ColorTerm::Disabled);
}

#[tokio::test]
async fn removing_a_local_group_preserves_its_members_endpoints() {
    let store = store().await;
    let group_id = Uuid::new_v4();
    let group = Document::Group {
        id: group_id,
        name: "Servers".into(),
        parent_id: None,
        settings: alumnus_sync_protocol::GroupSettings {
            port: Some(2222),
            identity: Some(Uuid::new_v4()),
            ..Default::default()
        },
    };
    let mut profile = Document::Profile {
        id: Uuid::new_v4(),
        name: "Example".into(),
        host: "example.test".into(),
        port: None,
        username: "developer".into(),
        backspace: None,
        terminal: Default::default(),
        proxy: None,
        tags: Vec::new(),
        jump_hosts: None,
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: true,
        group_id: Some(group_id),
    };
    assert!(matches!(
        store.save_local(&profile).await,
        Err(StoreError::MissingGroup)
    ));
    store.save_local(&group).await.unwrap();
    store.save_local(&profile).await.unwrap();
    store.delete_local(group.key()).await.unwrap();
    profile.set_parent_group(None);
    if let Document::Profile { port, .. } = &mut profile {
        *port = Some(2222);
    }
    assert_eq!(store.local_documents().await.unwrap(), vec![profile]);
}

#[tokio::test]
async fn stale_group_move_cannot_overwrite_a_local_host_edit() {
    let store = store().await;
    let group = Document::Group {
        id: Uuid::new_v4(),
        name: "Servers".into(),
        parent_id: None,
        settings: Default::default(),
    };
    let original: Document = serde_json::from_value(serde_json::json!({
        "kind": "profile",
        "id": Uuid::new_v4(),
        "name": "Original",
        "host": "example.test",
        "port": 22,
        "username": "developer",
    }))
    .unwrap();
    store.save_local(&group).await.unwrap();
    store.save_local(&original).await.unwrap();
    let mut moved = original.clone();
    let Document::Profile { group_id, .. } = &mut moved else {
        unreachable!()
    };
    *group_id = Some(group.key().id);
    store.save_local_from(&moved, &original).await.unwrap();

    let mut renamed = moved.clone();
    let Document::Profile { name, .. } = &mut renamed else {
        unreachable!()
    };
    *name = "Renamed".into();
    store.save_local(&renamed).await.unwrap();
    assert!(matches!(
        store.save_local_from(&original, &moved).await,
        Err(StoreError::HostsChanged)
    ));
    assert!(store.local_documents().await.unwrap().contains(&renamed));
}

#[tokio::test]
async fn nested_groups_reject_cycles_and_survive_parent_deletion() {
    let store = store().await;
    let parent_id = Uuid::new_v4();
    let child_id = Uuid::new_v4();
    let mut parent = Document::Group {
        id: parent_id,
        name: "Parent".into(),
        parent_id: None,
        settings: Default::default(),
    };
    let mut child = Document::Group {
        id: child_id,
        name: "Child".into(),
        parent_id: Some(parent_id),
        settings: Default::default(),
    };
    store.save_local(&parent).await.unwrap();
    store.save_local(&child).await.unwrap();

    parent.set_parent_group(Some(child_id));
    assert!(matches!(
        store.save_local(&parent).await,
        Err(StoreError::InvalidDocument(
            alumnus_sync_protocol::InvalidField::ParentGroup
        ))
    ));
    store.delete_local(parent.key()).await.unwrap();
    child.set_parent_group(None);
    assert_eq!(store.local_documents().await.unwrap(), [child]);
}

#[tokio::test]
async fn removing_local_hosts_checks_the_whole_selection_before_deleting() {
    let store = store().await;
    let host = |name: &str| Document::Profile {
        id: Uuid::new_v4(),
        name: name.into(),
        host: "example.test".into(),
        port: Some(22),
        username: "developer".into(),
        backspace: Default::default(),
        terminal: Default::default(),
        proxy: None,
        tags: Vec::new(),
        jump_hosts: None,
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
        group_id: None,
    };
    let first = host("First");
    let second = host("Second");
    let unrelated = host("Unrelated");
    for record in [&first, &second, &unrelated] {
        store.save_local(record).await.unwrap();
    }
    assert!(matches!(
        store
            .delete_local_hosts(&[first.clone(), host("Missing")])
            .await,
        Err(StoreError::HostsChanged)
    ));
    assert_eq!(
        store.local_documents().await.unwrap(),
        vec![first.clone(), second.clone(), unrelated.clone()]
    );
    let mut stale = first.clone();
    if let Document::Profile { name, .. } = &mut stale {
        *name = "Old name".into();
    }
    assert!(matches!(
        store.delete_local_from(&stale).await,
        Err(StoreError::HostsChanged)
    ));

    store.delete_local_hosts(&[first, second]).await.unwrap();
    assert_eq!(store.local_documents().await.unwrap(), vec![unrelated]);
}

#[tokio::test]
async fn pinning_never_replaces_an_existing_host_key() {
    let store = store().await;
    let old = HostKey {
        algorithm: "ssh-ed25519".into(),
        fingerprint: "original".into(),
        public_key: vec![1],
    };
    let changed = HostKey {
        algorithm: "ssh-ed25519".into(),
        fingerprint: "replacement".into(),
        public_key: vec![2],
    };
    assert_eq!(
        store
            .check_host_key("EXAMPLE.test", 22, &old)
            .await
            .unwrap(),
        HostTrust::Unknown
    );
    assert_eq!(
        store
            .trust_host_key("example.test", 22, &old)
            .await
            .unwrap(),
        HostTrust::Trusted
    );
    assert_eq!(
        store
            .trust_host_key("EXAMPLE.test", 22, &changed)
            .await
            .unwrap(),
        HostTrust::Changed { saved: old.clone() }
    );
    assert_eq!(
        store
            .check_host_key("EXAMPLE.test", 22, &old)
            .await
            .unwrap(),
        HostTrust::Trusted
    );
    assert_eq!(
        store
            .check_host_key("example.test", 2200, &old)
            .await
            .unwrap(),
        HostTrust::Unknown
    );
}
