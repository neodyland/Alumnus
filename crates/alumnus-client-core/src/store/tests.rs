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
    let secrets = Arc::new(TestSecrets::default());
    let alice_scope =
        crate::credentials::identifier(&["https://work.example/", "password", "alice"]);
    secrets
        .write("Alumnus private vault", &alice_scope, b"master-key")
        .unwrap();
    store
        .remove_cloud_connection_with_secrets(original.id, secrets.clone())
        .await
        .unwrap();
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
    assert_eq!(work.settings.teams, vec![team]);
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
async fn appearance_and_terminal_settings_survive_reopening() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("appearance.sqlite3");
    let store = Store::open(&path).await.unwrap();
    let terminal = TerminalPreferences {
        autoreconnect: false,
        copy_on_selection: true,
        bell_sound: true,
        bright_bold: false,
        emulation: crate::ssh::TerminalType::Vt100,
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
    };
    let shortcuts = ShortcutPreferences {
        enabled: false,
        bindings: [
            ("new_tab".into(), Some("ctrl-shift-t".into())),
            ("open_hosts".into(), None),
        ]
        .into(),
    };
    store
        .set_appearance(&AppearancePreferences {
            terminal,
            interface_font: Some("Inter".into()),
            terminal_font: Some("DejaVu Sans Mono".into()),
            reduce_motion: true,
            theme: InterfaceTheme::Light,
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
    assert_eq!(saved.terminal_font.as_deref(), Some("DejaVu Sans Mono"));
    assert!(saved.reduce_motion);
    assert_eq!(saved.theme, InterfaceTheme::Light);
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
    assert!(saved.terminal == TerminalPreferences::default());
    assert!(saved.shortcuts.enabled);
    assert!(saved.shortcuts.bindings.is_empty());
    assert_eq!(saved.theme, InterfaceTheme::Auto);
    assert!(saved.reduce_motion);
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
