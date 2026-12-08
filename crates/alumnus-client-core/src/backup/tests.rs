use std::time::{Duration, SystemTime};

use alumnus_sync_protocol::{Document, EntityKey, EntityKind, GroupSettings};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{Credential, Error, Key, Secrets, encode, export, file_name, parse, save};

const CREATED: Duration = Duration::from_secs(1_709_210_096);

fn library() -> Vec<Document> {
    vec![
        Document::Group {
            id: Uuid::from_u128(1),
            name: "Prod".into(),
            parent_id: None,
            settings: GroupSettings {
                identity: Some(Uuid::from_u128(9)),
                port: Some(2222),
                ..Default::default()
            },
        },
        Document::Profile {
            id: Uuid::from_u128(2),
            name: "web".into(),
            host: "web.example".into(),
            port: None,
            username: "alice".into(),
            group_id: Some(Uuid::from_u128(1)),
            backspace: None,
            terminal: Default::default(),
            proxy: None,
            tags: Vec::new(),
            jump_hosts: None,
            use_host_defaults: false,
            use_host_credentials: false,
            prefer_group_credentials: false,
        },
        Document::Credential {
            id: Uuid::from_u128(9),
            sealed: "sealed".into(),
        },
        Document::Encrypted {
            key: EntityKey {
                kind: EntityKind::Profile,
                id: Uuid::from_u128(3),
            },
            sealed: "sealed".into(),
        },
    ]
}

fn secrets() -> Secrets {
    Secrets {
        keys: vec![Key {
            id: Uuid::from_u128(7),
            label: "deploy".into(),
            secret: Zeroizing::new("private key".into()),
            passphrase: None,
        }],
        credentials: vec![Credential {
            profile: Uuid::from_u128(2),
            password: Some(Zeroizing::new("hunter2".into())),
            key: Some(Uuid::from_u128(7)),
        }],
    }
}

#[test]
fn export_leaves_out_credentials_and_clears_group_identities() {
    let export = export(&library());

    assert_eq!(export.not_exported, 2);
    assert_eq!(
        export.documents,
        [
            Document::Group {
                id: Uuid::from_u128(1),
                name: "Prod".into(),
                parent_id: None,
                settings: GroupSettings {
                    port: Some(2222),
                    ..Default::default()
                },
            },
            library()[1].clone(),
        ]
    );
}

#[test]
fn a_backup_without_secrets_reads_back_its_documents() {
    let export = export(&library());
    let bytes = encode("Personal", SystemTime::UNIX_EPOCH + CREATED, &export, None).unwrap();

    let backup = parse(&bytes).unwrap();

    assert_eq!(
        (backup.library.as_str(), backup.created_at.as_str()),
        ("Personal", "2024-02-29T12:34:56Z")
    );
    assert_eq!(backup.documents, export.documents);
    assert!(!backup.has_secrets());
    assert!(matches!(backup.open("anything"), Ok(None)));
}

#[test]
fn secrets_open_only_with_the_passphrase_and_the_exported_documents() {
    let export = export(&library());
    let bytes = encode(
        "Personal",
        SystemTime::UNIX_EPOCH + CREATED,
        &export,
        Some((&secrets(), "correct horse")),
    )
    .unwrap();
    let text = String::from_utf8(bytes.clone()).unwrap();
    assert!(!text.contains("hunter2") && !text.contains("private key"));

    let backup = parse(&bytes).unwrap();
    assert!(backup.has_secrets());
    let opened = backup.open("correct horse").unwrap().unwrap();
    assert_eq!(
        opened
            .keys
            .iter()
            .map(|key| (key.id, key.label.as_str(), key.secret.as_str()))
            .collect::<Vec<_>>(),
        [(Uuid::from_u128(7), "deploy", "private key")]
    );
    assert_eq!(
        opened
            .credentials
            .iter()
            .map(|credential| (
                credential.profile,
                credential.password.as_deref().map(String::as_str),
                credential.key
            ))
            .collect::<Vec<_>>(),
        [(
            Uuid::from_u128(2),
            Some("hunter2"),
            Some(Uuid::from_u128(7))
        )]
    );
    assert!(matches!(
        backup.open("wrong horse"),
        Err(Error::WrongPassphrase)
    ));

    let tampered = parse(text.replace("web.example", "evil.example").as_bytes()).unwrap();
    assert!(matches!(
        tampered.open("correct horse"),
        Err(Error::WrongPassphrase)
    ));
}

#[test]
fn unknown_formats_and_versions_are_rejected() {
    let bytes = encode(
        "Personal",
        SystemTime::UNIX_EPOCH,
        &export(&library()),
        None,
    )
    .unwrap();
    let text = String::from_utf8(bytes).unwrap();

    assert!(matches!(
        parse(text.replace("\"version\": 1", "\"version\": 2").as_bytes()),
        Err(Error::Version)
    ));
    assert!(matches!(
        parse(text.replace("alumnus-backup", "other-backup").as_bytes()),
        Err(Error::Format)
    ));
    assert!(matches!(parse(b"[]"), Err(Error::Format)));
}

#[test]
fn file_names_carry_the_library_and_date() {
    let now = SystemTime::UNIX_EPOCH + CREATED;
    assert_eq!(
        file_name(" Team: Ops / Prod ", now),
        "alumnus-backup-team-ops-prod-2024-02-29.alumnus.json"
    );
    assert_eq!(
        file_name("!!", now),
        "alumnus-backup-library-2024-02-29.alumnus.json"
    );
}

#[test]
fn save_replaces_the_file_with_a_private_one() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("backup.alumnus.json");
    std::fs::write(&path, "old").unwrap();

    save(&path, b"new").unwrap();

    assert_eq!(std::fs::read(&path).unwrap(), b"new");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}
