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
            host_fingerprint: Some("original-host-pin".into()),
            username: None,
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
fn excluded_proxy_logins_count_each_authenticated_host_or_group_once() {
    use alumnus_sync_protocol::{ProxyKind, ProxySettings};

    let mut documents = library();
    let proxy = ProxySettings {
        kind: ProxyKind::Socks5,
        host: "proxy.example".into(),
        port: 1080,
        requires_authentication: true,
    };
    if let Document::Group { settings, .. } = &mut documents[0] {
        settings.proxy = Some(proxy.clone());
    }
    assert_eq!(
        super::excluded_proxy_logins(&export(&documents).documents),
        1
    );
    for authenticated in [false, true] {
        if let Document::Profile {
            proxy: host_proxy, ..
        } = &mut documents[1]
        {
            *host_proxy = Some(ProxySettings {
                requires_authentication: authenticated,
                ..proxy.clone()
            });
        }
        assert_eq!(
            super::excluded_proxy_logins(&export(&documents).documents),
            1 + usize::from(authenticated)
        );
    }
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
fn exports_reject_files_the_importer_cannot_restore() {
    let too_many = super::Export {
        documents: (1..=alumnus_sync_protocol::MAX_VAULT_RECORDS + 1)
            .map(|index| Document::SnippetPackage {
                id: Uuid::from_u128(index as u128),
                name: format!("Package {index}"),
            })
            .collect(),
        not_exported: 0,
    };
    assert!(matches!(
        encode("Local", SystemTime::UNIX_EPOCH, &too_many, None),
        Err(Error::TooManyRecords)
    ));
    let too_large = "x".repeat(super::MAX_FILE_BYTES);
    assert!(matches!(
        encode(
            &too_large,
            SystemTime::UNIX_EPOCH,
            &export(&library()),
            None
        ),
        Err(Error::FileTooLarge)
    ));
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
    assert!(!text.contains("original-host-pin"));

    let backup = parse(&bytes).unwrap();
    assert!(backup.has_secrets());
    let opened = backup.open("correct horse").unwrap().unwrap();
    assert_eq!(
        opened.credentials[0].host_fingerprint.as_deref(),
        Some("original-host-pin")
    );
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
        parse(text.replace("\"version\": 1", "\"version\": 3").as_bytes()),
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

mod importing {
    use std::{collections::HashMap, time::SystemTime};

    use alumnus_sync_protocol::{
        Document, Forwarding, ForwardingMode, GroupSettings, TerminalSettings,
    };
    use uuid::Uuid;
    use zeroize::Zeroizing;

    use super::super::{Credential, Export, Key, Secrets, encode, parse, plan};
    use crate::host_import::{Mode, map_references, reconcile, validate_import};

    fn id(value: u128) -> Uuid {
        Uuid::from_u128(value)
    }

    fn profile(value: u128, host: &str, group: Option<u128>, jumps: Option<Vec<Uuid>>) -> Document {
        Document::Profile {
            id: id(value),
            name: host.into(),
            host: host.into(),
            port: Some(22),
            username: "alice".into(),
            group_id: group.map(id),
            backspace: None,
            terminal: TerminalSettings {
                startup_snippet: Some(id(6)),
                ..Default::default()
            },
            proxy: None,
            tags: Vec::new(),
            jump_hosts: jumps,
            use_host_defaults: false,
            use_host_credentials: false,
            prefer_group_credentials: false,
        }
    }

    /// A library whose records reference each other through every kind of reference, listed
    /// children before parents.
    fn library() -> Vec<Document> {
        vec![
            profile(3, "a.example", Some(2), Some(vec![id(4)])),
            profile(4, "b.example", None, None),
            Document::Group {
                id: id(2),
                name: "Web".into(),
                parent_id: Some(id(1)),
                settings: GroupSettings {
                    jump_hosts: Some(vec![id(4)]),
                    startup_snippet: Some(id(6)),
                    ..Default::default()
                },
            },
            Document::Group {
                id: id(1),
                name: "Prod".into(),
                parent_id: None,
                settings: Default::default(),
            },
            Document::Snippet {
                id: id(6),
                name: "uptime".into(),
                script: "uptime".into(),
                inputs: Vec::new(),
                package_id: Some(id(5)),
                targets: vec![id(3), id(4)],
            },
            Document::SnippetPackage {
                id: id(5),
                name: "Ops".into(),
            },
            Document::ForwardingRule {
                id: id(7),
                name: "socks".into(),
                ssh_host: Some(id(3)),
                forwarding: Forwarding {
                    mode: ForwardingMode::Dynamic,
                    listen: "127.0.0.1:1080".parse().unwrap(),
                    destination: None,
                },
            },
        ]
    }

    fn name(document: &Document) -> &str {
        match document {
            Document::Profile { name, .. }
            | Document::Group { name, .. }
            | Document::Snippet { name, .. }
            | Document::SnippetPackage { name, .. }
            | Document::ForwardingRule { name, .. } => name,
            _ => "",
        }
    }

    fn backup(secrets: Option<(&Secrets, &str)>) -> super::super::Backup {
        let export = Export {
            documents: library(),
            not_exported: 0,
        };
        parse(&encode("Personal", SystemTime::UNIX_EPOCH, &export, secrets).unwrap()).unwrap()
    }

    #[test]
    fn imported_backups_get_fresh_ids_and_keep_every_reference() {
        let plan = plan(backup(None), None).unwrap();
        let documents = plan.preview.documents();

        let fresh: HashMap<Uuid, Uuid> = documents
            .iter()
            .map(|document| {
                let original = library()
                    .into_iter()
                    .find(|original| name(original) == name(document))
                    .unwrap();
                (document.key().id, original.key().id)
            })
            .collect();
        assert!(fresh.iter().all(|(new, old)| new != old));
        let mut restored: Vec<_> = documents
            .iter()
            .map(|document| {
                let mut document = document.clone();
                map_references(&mut document, |reference| fresh.get(&reference).copied());
                let original = fresh[&document.key().id];
                let original_document = library()
                    .into_iter()
                    .find(|candidate| candidate.key().id == original)
                    .unwrap();
                (original, document, original_document)
            })
            .collect();
        restored.sort_by_key(|(id, ..)| *id);
        for (_, document, original) in &restored {
            let mut document = document.clone();
            match &mut document {
                Document::Profile { id, .. }
                | Document::Group { id, .. }
                | Document::Snippet { id, .. }
                | Document::SnippetPackage { id, .. }
                | Document::ForwardingRule { id, .. } => *id = original.key().id,
                _ => unreachable!(),
            }
            assert_eq!(&document, original);
        }
        assert_eq!(restored.len(), library().len());
        assert_eq!(
            documents.iter().map(name).collect::<Vec<_>>(),
            [
                "Prod",
                "Web",
                "Ops",
                "a.example",
                "b.example",
                "uptime",
                "socks"
            ]
        );
        assert_eq!(
            (
                plan.preview.hosts,
                plan.preview.groups(),
                plan.preview.snippets
            ),
            (2, 2, 1)
        );
        validate_import(&reconcile(documents, &[], Mode::Add).changes, &[]).unwrap();
    }

    #[test]
    fn a_backup_imports_into_its_own_library_without_clashing() {
        let plan = plan(backup(None), None).unwrap();
        let documents = plan.preview.documents();
        let existing = library();

        let added = reconcile(documents, &existing, Mode::Add);
        assert_eq!(added.changes.added.len(), existing.len());
        validate_import(&added.changes, &existing).unwrap();

        let replaced = reconcile(documents, &existing, Mode::Replace);
        assert_eq!(
            replaced
                .changes
                .added
                .iter()
                .map(|document| (name(document), document.key().id == id(7)))
                .collect::<Vec<_>>(),
            [("socks", false)]
        );
        assert!(matches!(
            &replaced.changes.added[0],
            Document::ForwardingRule { ssh_host, .. } if *ssh_host == Some(id(3))
        ));
        assert_eq!(
            replaced
                .changes
                .updated
                .iter()
                .map(|update| update.document.key().id)
                .collect::<Vec<_>>(),
            [id(3), id(4), id(6)]
        );
        validate_import(&replaced.changes, &existing).unwrap();
    }

    #[test]
    fn replacement_snippets_restore_only_their_own_remapped_targets() {
        let mut existing = library();
        existing.retain(|document| document.key().id != id(4));
        if let Document::Snippet {
            targets, script, ..
        } = &mut existing[3]
        {
            *targets = vec![id(90)];
            *script = "previous".into();
        }
        existing.push(profile(90, "production.example", None, None));
        for empty in [false, true] {
            let mut source = backup(None);
            if empty && let Document::Snippet { targets, .. } = &mut source.documents[4] {
                targets.clear();
            }
            let plan = plan(source, None).unwrap();
            let result = reconcile(plan.preview.documents(), &existing, Mode::Replace);
            let added = result
                .changes
                .added
                .iter()
                .find(|doc| name(doc) == "b.example")
                .unwrap();
            let expected = if empty {
                vec![]
            } else {
                vec![id(3), added.key().id]
            };
            let updated = result
                .changes
                .updated
                .iter()
                .find(|update| update.document.key().id == id(6))
                .unwrap();
            assert!(
                matches!(&updated.document, Document::Snippet { targets, script, .. }
                if targets == &expected && script == "uptime")
            );
            validate_import(&result.changes, &existing).unwrap();
        }
    }

    #[test]
    fn legacy_encrypted_credentials_can_be_opened_without_a_pin() {
        let mut secrets = super::secrets();
        secrets.credentials[0].host_fingerprint = None;
        let bytes = super::encode(
            "Personal",
            SystemTime::UNIX_EPOCH,
            &super::export(&super::library()),
            Some((&secrets, "legacy")),
        )
        .unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("\"version\": 2"));
        let legacy = text.replace("\"version\": 2", "\"version\": 1");
        let backup = super::parse(legacy.as_bytes()).unwrap();
        let opened = backup.open("legacy").unwrap().unwrap();
        assert_eq!(opened.credentials[0].host_fingerprint, None);
        assert_eq!(
            opened.credentials[0]
                .password
                .as_deref()
                .map(String::as_str),
            Some("hunter2")
        );
    }

    #[test]
    fn restored_login_overrides_the_destination_group_identity() {
        let mut source = backup(None);
        let Document::Profile {
            prefer_group_credentials,
            username,
            ..
        } = &mut source.documents[0]
        else {
            unreachable!()
        };
        *prefer_group_credentials = true;
        username.clear();
        let secrets = Secrets {
            keys: vec![],
            credentials: vec![Credential {
                profile: id(3),
                host_fingerprint: None,
                username: Some("alice".into()),
                password: Some(Zeroizing::new("secret".into())),
                key: None,
            }],
        };
        let plan = plan(source, Some(secrets)).unwrap();
        let mut existing = library();
        if let Document::Group { settings, .. } = &mut existing[2] {
            settings.identity = Some(id(77));
        }
        if let Document::Profile {
            prefer_group_credentials,
            username,
            ..
        } = &mut existing[0]
        {
            *prefer_group_credentials = true;
            username.clear();
        }
        let mut added = reconcile(plan.preview.documents(), &existing[1..], Mode::Replace);
        let restored = added
            .changes
            .added
            .iter()
            .find(|doc| name(doc) == "a.example")
            .unwrap();
        assert_eq!(restored.parent_group(), Some(id(2)));
        assert!(!restored.prefers_group_credentials());
        let prepared = plan.prepare_credentials(&mut added, &existing[1..], "local", false);
        assert_eq!(prepared.writes[0].target.username, "alice");

        let mut replaced = crate::host_import::reconcile_with_usernames(
            plan.preview.documents(),
            &existing,
            Mode::Replace,
            &[(id(3), "alice".into())].into(),
        );
        let prepared = plan.prepare_credentials(&mut replaced, &existing, "local", false);
        let update = replaced
            .changes
            .updated
            .iter()
            .find(|update| update.expected.key().id == id(3))
            .unwrap();
        assert!(!update.document.prefers_group_credentials());
        assert_eq!(prepared.writes[0].profile, id(3));
        assert_eq!(prepared.writes[0].target.username, "alice");
    }

    #[test]
    fn encrypted_pkcs8_can_be_restored_with_a_one_time_passphrase() {
        let secret = "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIGjMF8GCSqGSIb3DQEFDTBSMDEGCSqGSIb3DQEFDDAkBBDe8PofCQ7/qXKAMmjr\nrUImAgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFlAwQBKgQQlQlkb0YNr93fwn0a\nM1VJ9gRAE1TKqLpBD46YWyIS5CAmx99CvueRexOzueSG2jMyxaITs6re0DMsG+z6\n/GDHesVg3vvrfI0X4+tIrwwGTzeXQg==\n-----END ENCRYPTED PRIVATE KEY-----\n";
        let mut imported = plan(
            backup(None),
            Some(Secrets {
                keys: vec![Key {
                    id: id(70),
                    label: "encrypted".into(),
                    secret: Zeroizing::new(secret.into()),
                    passphrase: None,
                }],
                credentials: vec![],
            }),
        )
        .unwrap();
        let key = &mut imported.keys[0];
        assert!(key.requires_passphrase());
        assert!(key.update("fallback").is_none());
        assert!(crate::keys::describe(secret, Some("incorrect")).is_err());
        let passphrase = Zeroizing::new("fixture-passphrase".to_owned());
        let info = crate::keys::describe(secret, Some(&passphrase)).unwrap();
        key.fingerprint = Some(info.fingerprint.clone());
        key.passphrase = passphrase;
        let update = key.update("fallback").unwrap();
        let (entry, material) = crate::keychain::prepare_update(id(80), update, None).unwrap();
        assert_eq!(entry.fingerprint, info.fingerprint);
        assert!(!entry.passphrase_saved);
        assert!(material.passphrase.is_none());
    }

    #[test]
    fn opened_secrets_follow_the_fresh_profile_ids() {
        let secrets = Secrets {
            keys: vec![Key {
                id: id(70),
                label: "deploy".into(),
                secret: Zeroizing::new("not a parsable key".into()),
                passphrase: Some(Zeroizing::new("key passphrase".into())),
            }],
            credentials: vec![
                Credential {
                    profile: id(3),
                    host_fingerprint: Some("original-host-pin".into()),
                    username: Some("personal-operator".into()),
                    password: Some(Zeroizing::new("hunter2".into())),
                    key: Some(id(70)),
                },
                Credential {
                    profile: id(99),
                    host_fingerprint: None,
                    username: None,
                    password: Some(Zeroizing::new("orphan".into())),
                    key: None,
                },
                Credential {
                    profile: id(4),
                    host_fingerprint: None,
                    username: None,
                    password: None,
                    key: Some(id(71)),
                },
            ],
        };
        let backup = backup(Some((&secrets, "correct horse")));
        let opened = backup.open("correct horse").unwrap();

        let plan = plan(backup, opened).unwrap();

        let profile = plan
            .preview
            .documents()
            .iter()
            .find(|document| name(document) == "a.example")
            .unwrap();
        assert!(
            matches!(profile, Document::Profile { username, .. } if username == "personal-operator")
        );
        let a = profile.key().id;
        let mut reconciled = reconcile(plan.preview.documents(), &[], Mode::Add);
        let prepared = plan.prepare_credentials(&mut reconciled, &[], "local", false);
        assert_eq!(
            prepared.writes[0].host_fingerprint.as_deref(),
            Some("original-host-pin")
        );
        assert_eq!(
            plan.credentials
                .iter()
                .map(|credential| (
                    credential.profile,
                    credential.password.as_deref().map(String::as_str),
                    credential.key
                ))
                .collect::<Vec<_>>(),
            [(a, Some("hunter2"), Some(0))]
        );
        assert_eq!(
            plan.keys
                .iter()
                .map(|key| (
                    key.label.as_str(),
                    key.private_key.as_str(),
                    key.passphrase.as_str(),
                    key.fingerprint.is_none()
                ))
                .collect::<Vec<_>>(),
            [("deploy", "not a parsable key", "key passphrase", true)]
        );
    }

    #[test]
    fn a_backup_with_secrets_imports_its_records_without_them() {
        let unlocked = plan(backup(None), None).unwrap();
        let locked = backup(Some((&super::secrets(), "correct horse")));
        assert!(locked.has_secrets());

        let plan = plan(locked, None).unwrap();

        let names = |plan: &crate::host_import::Plan| {
            plan.preview
                .documents()
                .iter()
                .map(|document| name(document).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&plan), names(&unlocked));
        assert_eq!((plan.keys.len(), plan.credentials.len()), (0, 0));
    }
}

#[test]
fn passphrases_group_characters_from_the_alphabet() {
    let bytes: [u8; 30] = std::array::from_fn(|index| (index as u8).wrapping_mul(9));
    assert_eq!(
        super::passphrase_from(&bytes).as_str(),
        "aju5e-py9it-4dnx8-hs3cm-w7gr2-bkv6f"
    );
}

#[test]
fn generated_passphrases_differ_and_use_only_the_alphabet() {
    let first = super::generate_passphrase().unwrap();
    let second = super::generate_passphrase().unwrap();
    assert_ne!(first, second);
    assert_eq!(first.len(), 35);
    assert!(first.chars().all(
        |character| character == '-' || super::PASSPHRASE_ALPHABET.contains(&(character as u8))
    ));
}
