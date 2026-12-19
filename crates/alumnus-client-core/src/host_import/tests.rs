use super::{Format, Mode, parse, read, reconcile, validate_import};
use alumnus_sync_protocol::Document;

fn names(records: &[Document]) -> Vec<&str> {
    records
        .iter()
        .map(|record| match record {
            Document::Group { name, .. } | Document::Profile { name, .. } => name.as_str(),
            _ => unreachable!(),
        })
        .collect()
}

#[test]
fn csv_imports_groups_and_quoted_fields_and_skips_other_protocols() {
    let preview = parse(
        "Label,Hostname,SSH User,SSH Port,Group,Subgroup,Tags,Protocol,Password\n\
        \"West, Production\",prod.example,deploy,2222,West,Production,\"blue,green\",SSH,ignored\n\
        Router,router.example,,,West,,,Telnet,\n\
        Backup,backup.example,,,West,Production,,SSH,\n",
        Format::Csv,
    )
    .unwrap();
    let records = preview.documents();
    assert_eq!(
        names(records),
        ["West", "Production", "West, Production", "Backup"]
    );
    assert_eq!(
        (preview.hosts, preview.groups(), preview.skipped),
        (2, 2, 1)
    );
    assert_eq!(records[1].parent_group(), Some(records[0].key().id));
    assert_eq!(records[2].parent_group(), Some(records[1].key().id));
    assert_eq!(records[3].parent_group(), Some(records[1].key().id));
    assert!(
        matches!(&records[2], Document::Profile { port: Some(2222), tags, username, .. }
        if tags == &["blue", "green"] && username == "deploy")
    );
    validate_import(&reconcile(records, &[], Mode::Add).changes, &[]).unwrap();
}

#[test]
fn putty_imports_utf16_registry_exports_and_hex_ports() {
    let contents = r#"Windows Registry Editor Version 5.00
[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\QA%20Server]
"HostName"="qa.example"
"UserName"="qa"
"Protocol"="ssh"
"PortNumber"=dword:000008ae
[HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions\Other]
"HostName"="other.example"
"Protocol"="telnet"
"#;
    let mut file = tempfile::NamedTempFile::new().unwrap();
    use std::io::Write as _;
    file.write_all(&[0xFF, 0xFE]).unwrap();
    for unit in contents.encode_utf16() {
        file.write_all(&unit.to_le_bytes()).unwrap();
    }
    file.flush().unwrap();
    let preview = read(file.path(), Format::Putty).unwrap();
    assert_eq!(names(preview.documents()), ["QA Server"]);
    assert_eq!(preview.skipped, 1);
    assert!(
        matches!(&preview.documents()[0], Document::Profile { host, username, port: Some(2222), .. }
        if host == "qa.example" && username == "qa")
    );
}

#[test]
fn moba_imports_bookmark_folders_and_only_ssh_sessions() {
    let preview = parse(
        "[Bookmarks]\nSubRep=West\nImgNum=41\n\
         [Bookmarks_1]\nSubRep=West\\QA\nImgNum=41\n\
         Test=#109#0%test.example%22%<default>%other#0#\n\
         Remote=#100#4%rdp.example%3389%alice%other#0#\n",
        Format::MobaXterm,
    )
    .unwrap();
    assert_eq!(names(preview.documents()), ["West", "QA", "Test"]);
    assert_eq!(preview.skipped, 1);
    assert!(
        matches!(&preview.documents()[2], Document::Profile { group_id, username, .. }
        if *group_id == Some(preview.documents()[1].key().id) && username.is_empty())
    );
}

#[test]
fn secure_crt_imports_xml_sessions_and_nested_folders() {
    let preview = parse(
        r#"<VanDyke version="3.0">
        <key name="Sessions">
            <key name="West">
                <key name="Engineering">
                    <key name="QA &amp; Test">
                        <string name="Hostname">qa.example</string>
                        <string name="Protocol Name">SSH2</string>
                        <string name="Username" value="operator"/>
                        <dword name="[SSH2] Port">000008ae</dword>
                    </key>
                </key>
            </key>
        </key>
    </VanDyke>"#,
        Format::SecureCrt,
    )
    .unwrap();
    let records = preview.documents();
    assert_eq!(names(records), ["West", "Engineering", "QA & Test"]);
    assert_eq!(records[2].parent_group(), Some(records[1].key().id));
    assert!(
        matches!(&records[2], Document::Profile { username, port: Some(2222), .. } if username == "operator")
    );
}

#[test]
fn ssh_config_applies_static_defaults_in_file_order() {
    let preview = parse(
        r#"
        User operator
        Host qa-* !qa-legacy
          Port 2222
        Host qa-01 qa-legacy
          HostName "example.net"
          User ignored
        Match exec "unused"
          Port 9999
        Host *
          Port=22
        Include nowhere.conf
        "#,
        Format::SshConfig,
    )
    .unwrap();
    assert_eq!(names(preview.documents()), ["qa-01", "qa-legacy"]);
    for (doc, expected) in preview.documents().iter().zip([2222, 22]) {
        assert!(matches!(doc, Document::Profile { host, username, port, .. }
            if host == "example.net" && username == "operator" && *port == Some(expected)));
    }
}

mod reconciling {
    use alumnus_sync_protocol::{Document, ProxyKind, ProxySettings, TerminalSettings};
    use uuid::Uuid;

    use super::super::{
        Credential, Duplicates, Host, Key, Mode, Plan, Preview, Update, matching_profiles,
        reconcile, reconcile_with_usernames, validate_import,
    };
    use crate::credentials::{ProfileCredentials, profile_id, profile_target_in};

    fn import_key() -> Key {
        Key::new(
            "test".into(),
            crate::keys::generate(crate::keys::KeyGeneration::Ed25519, None).unwrap(),
            Default::default(),
        )
    }

    fn existing_profile(id: u128, host: &str, port: Option<u16>, group: Option<u128>) -> Document {
        Document::Profile {
            id: Uuid::from_u128(id),
            name: "Saved".into(),
            host: host.into(),
            port,
            username: "alice".into(),
            group_id: group.map(Uuid::from_u128),
            backspace: None,
            terminal: TerminalSettings {
                mosh: Some(true),
                ..Default::default()
            },
            proxy: Some(ProxySettings {
                kind: ProxyKind::Socks5,
                host: "proxy.example".into(),
                port: 1080,
                requires_authentication: false,
            }),
            tags: vec!["old".into()],
            jump_hosts: None,
            use_host_defaults: false,
            use_host_credentials: false,
            prefer_group_credentials: false,
        }
    }

    fn existing_group(id: u128, name: &str, parent: Option<u128>) -> Document {
        Document::Group {
            id: Uuid::from_u128(id),
            name: name.into(),
            parent_id: parent.map(Uuid::from_u128),
            settings: Default::default(),
        }
    }

    fn group_with_port(id: u128, name: &str, port: u16) -> Document {
        let mut group = existing_group(id, name, None);
        if let Document::Group { settings, .. } = &mut group {
            settings.port = Some(port);
        }
        group
    }

    fn existing_snippet(id: u128, name: &str, script: &str) -> Document {
        Document::Snippet {
            id: Uuid::from_u128(id),
            name: name.into(),
            script: script.into(),
            inputs: Vec::new(),
            package_id: None,
            targets: Vec::new(),
        }
    }

    fn import_host(preview: &mut Preview, address: &str, username: &str, group: &[&str]) -> Uuid {
        preview
            .host(
                Host {
                    name: "Imported",
                    address,
                    username,
                    port: Some(22),
                    tags: vec!["new".into()],
                },
                group,
            )
            .unwrap()
            .unwrap()
    }

    #[test]
    fn replacing_an_ssh_profile_does_not_overwrite_a_telnet_host() {
        let mut telnet = existing_profile(1, "router.test", None, None);
        if let Document::Profile { terminal, .. } = &mut telnet {
            terminal.ssh_disabled = true;
            terminal.telnet = Some(Default::default());
        }
        let mut preview = Preview::default();
        import_host(&mut preview, "router.test", "alice", &[]);
        let result = reconcile(preview.documents(), &[telnet], Mode::Replace);
        assert_eq!(result.changes.added.len(), 1);
        assert!(result.changes.updated.is_empty());
    }

    #[test]
    fn hosts_match_on_canonical_address_default_port_and_username() {
        let existing = [
            existing_profile(1, "Server.EXAMPLE", None, None),
            existing_profile(2, "::1", Some(22), None),
        ];
        let mut preview = Preview::default();
        let by_name = import_host(&mut preview, " server.example ", "alice", &[]);
        let by_address = import_host(&mut preview, "[0:0:0:0:0:0:0:1]", "alice", &[]);
        let other_user = import_host(&mut preview, "server.example", "bob", &[]);

        let reconciled = reconcile(preview.documents(), &existing, Mode::Replace);

        assert_eq!(
            reconciled.duplicates,
            Duplicates {
                hosts: 2,
                groups: 0,
                snippets: 0,
                packages: 0,
            }
        );
        assert_eq!(reconciled.remap.len(), 2);
        assert_eq!(reconciled.remap[&by_name], Uuid::from_u128(1));
        assert_eq!(reconciled.remap[&by_address], Uuid::from_u128(2));
        assert_eq!(
            reconciled
                .changes
                .added
                .iter()
                .map(|document| document.key().id)
                .collect::<Vec<_>>(),
            [other_user]
        );
        validate_import(&reconciled.changes, &existing).unwrap();
    }

    #[test]
    fn same_address_and_username_do_not_match_on_different_inherited_ports() {
        let existing = [
            group_with_port(1, "Production", 2200),
            existing_profile(2, "server.example", None, Some(1)),
        ];
        let imported = [
            group_with_port(3, "Production", 2222),
            existing_profile(4, "server.example", None, Some(3)),
        ];
        let reconciled = reconcile(&imported, &existing, Mode::Replace);
        assert!(reconciled.changes.updated.is_empty());
        assert_eq!(reconciled.duplicates.hosts, 0);
        let added = &reconciled.changes.added[0];
        assert_eq!(added.parent_group(), Some(existing[0].key().id));
        assert_eq!(profile_target_in(added, &existing).unwrap().1.port, 2222);
    }

    #[test]
    fn restored_credentials_use_the_port_of_a_reused_group() {
        let existing = [
            group_with_port(1, "Production", 2222),
            existing_profile(2, "server.example", None, Some(1)),
        ];
        let imported = [
            group_with_port(3, "Production", 2222),
            existing_profile(4, "server.example", None, Some(3)),
        ];
        let mut reconciled = reconcile(&imported, &existing, Mode::Replace);
        let plan = Plan {
            keys: vec![import_key()],
            credentials: vec![Credential {
                profile: imported[1].key().id,
                host_fingerprint: None,
                password: None,
                key: Some(0),
            }],
            ..Default::default()
        };
        let prepared = plan.prepare_credentials(&mut reconciled, &existing, "local", false);
        let writes = prepared.writes;
        let (id, target) = profile_target_in(&existing[1], &existing).unwrap();
        assert_eq!(prepared.unassociated, 0);
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].key, Some(0));
        assert_eq!(writes[0].association, profile_id("local", id, &target));
        assert!(writes[0].matches_destination(&existing));
        let changed = [group_with_port(1, "Production", 2200), existing[1].clone()];
        assert!(!writes[0].matches_destination(&changed));
    }

    #[test]
    fn restore_preserves_the_pin_and_does_not_rebind_other_credentials() {
        let imported = [existing_profile(1, "server.example", None, None)];
        let mut reconciled = reconcile(&imported, &[], Mode::Add);
        let plan = Plan {
            credentials: vec![Credential {
                profile: imported[0].key().id,
                host_fingerprint: Some("source".into()),
                password: Some(zeroize::Zeroizing::new("secret".into())),
                key: None,
            }],
            ..Default::default()
        };
        let result = plan.prepare_credentials(&mut reconciled, &[], "local", false);
        let write = &result.writes[0];
        let restored = write.merge(ProfileCredentials::default(), None).unwrap();
        assert_eq!(restored.host_fingerprint.as_deref(), Some("source"));
        let saved = ProfileCredentials {
            key: Some(Uuid::from_u128(7)),
            host_fingerprint: Some("destination".into()),
            ..Default::default()
        };
        assert!(write.merge(saved.clone(), None).is_none());
        let same = ProfileCredentials {
            host_fingerprint: Some("source".into()),
            ..saved
        };
        let merged = write.merge(same, None).unwrap();
        assert_eq!(merged.key, Some(Uuid::from_u128(7)));
        assert_eq!(
            merged.password.as_deref().map(String::as_str),
            Some("secret")
        );
    }

    #[test]
    fn skipping_linked_credentials_does_not_activate_an_overridden_identity() {
        check_linked_replacement(true);
    }

    #[test]
    fn replace_keeps_linked_credentials_and_writes_other_profiles() {
        check_linked_replacement(false);
    }

    fn check_linked_replacement(prefer_group: bool) {
        let mut existing = [
            existing_profile(1, "linked.example", None, Some(10)),
            existing_group(10, "group", None),
        ];
        if let Document::Profile {
            username,
            prefer_group_credentials,
            ..
        } = &mut existing[0]
        {
            username.clear();
            *prefer_group_credentials = prefer_group;
        }
        let imported = [
            existing_profile(2, "linked.example", None, None),
            existing_profile(3, "new.example", None, None),
        ];
        let plan = Plan {
            credentials: imported
                .iter()
                .map(|document| Credential {
                    profile: document.key().id,
                    host_fingerprint: None,
                    password: Some(zeroize::Zeroizing::new("secret".into())),
                    key: None,
                })
                .collect(),
            ..Default::default()
        };
        let (id, target) = profile_target_in(&existing[0], &existing).unwrap();
        let mut reconciled = reconcile_with_usernames(
            &imported,
            &existing,
            Mode::Replace,
            &[(id, "alice".into())].into(),
        );
        let mut prepared = plan.prepare_credentials(&mut reconciled, &existing, "local", false);
        let linked = profile_id("local", id, &target);
        assert_eq!(
            prepared.skip_linked(
                &mut reconciled,
                &existing,
                "local",
                |association| association == linked
            ),
            1
        );
        assert!(
            matches!(&reconciled.changes.updated[0].document, Document::Profile { username, .. } if username.is_empty())
        );
        assert_eq!(
            reconciled.changes.updated[0]
                .document
                .prefers_group_credentials(),
            prefer_group
        );
        assert_eq!(prepared.writes.len(), 1);
        assert_eq!(prepared.writes[0].profile, imported[1].key().id);
    }

    #[test]
    fn passwords_require_an_imported_login_but_keys_do_not() {
        let mut imported = [existing_profile(1, "server.example", None, None)];
        for team in [false, true] {
            for username in ["", "  ", "alice"] {
                if let Document::Profile { username: name, .. } = &mut imported[0] {
                    *name = username.into();
                }
                for key in [None, Some(0)] {
                    let mut reconciled = reconcile(&imported, &[], Mode::Add);
                    let plan = Plan {
                        keys: vec![import_key()],
                        credentials: vec![Credential {
                            profile: imported[0].key().id,
                            host_fingerprint: Some("original-pin".into()),
                            password: Some(zeroize::Zeroizing::new("password".into())),
                            key,
                        }],
                        ..Default::default()
                    };
                    let result = plan.prepare_credentials(&mut reconciled, &[], "scope", team);
                    let has_login = !username.trim().is_empty();
                    assert_eq!(result.skipped_passwords, usize::from(!has_login));
                    assert_eq!(result.writes.len(), usize::from(has_login || key.is_some()));
                    if let Some(write) = result.writes.first() {
                        assert_eq!(write.password.is_some(), has_login);
                        assert_eq!(write.key, key);
                        assert_eq!(write.host_fingerprint.as_deref(), Some("original-pin"));
                    }
                }
            }
        }
    }

    #[test]
    fn team_import_keeps_a_username_on_the_device_even_without_a_password_or_key() {
        let imported = [existing_profile(1, "server.example", None, None)];
        let mut reconciled = reconcile(&imported, &[], Mode::Add);
        let prepared = Plan::default().prepare_credentials(&mut reconciled, &[], "team", true);
        let writes = prepared.writes;
        let shared = &reconciled.changes.added[0];
        assert!(matches!(shared, Document::Profile { username, .. } if username.is_empty()));
        let (id, target) = profile_target_in(shared, &[]).unwrap();
        assert_eq!(prepared.unassociated, 0);
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].username.as_deref(), Some("alice"));
        assert_eq!(writes[0].association, profile_id("team", id, &target));

        let existing = std::slice::from_ref(shared);
        let incoming = [existing_profile(2, "server.example", None, None)];
        assert_eq!(
            matching_profiles(&incoming, existing)
                .map(|(_, id, target)| (id, profile_id("team", id, &target)))
                .collect::<Vec<_>>(),
            [(id, writes[0].association.clone())]
        );
        let mut repeated = reconcile_with_usernames(
            &incoming,
            existing,
            Mode::Replace,
            &[(id, writes[0].username.clone().unwrap())].into(),
        );
        let writes = Plan::default()
            .prepare_credentials(&mut repeated, existing, "team", true)
            .writes;
        assert!(repeated.changes.added.is_empty());
        assert_eq!(repeated.changes.updated[0].expected, *shared);
        assert_eq!(repeated.changes.updated[0].document, *shared);
        assert_eq!(writes[0].username.as_deref(), Some("alice"));
    }

    #[test]
    fn skipped_key_only_replaces_group_credentials_if_a_password_remains() {
        let mut existing = [
            existing_group(1, "Prod", None),
            existing_profile(2, "server.example", None, Some(1)),
        ];
        if let Document::Group { settings, .. } = &mut existing[0] {
            settings.identity = Some(Uuid::from_u128(10));
        }
        if let Document::Profile {
            username,
            prefer_group_credentials,
            ..
        } = &mut existing[1]
        {
            username.clear();
            *prefer_group_credentials = true;
        }
        let mut plan = Plan::default();
        let profile = import_host(&mut plan.preview, "server.example", "alice", &["Prod"]);
        plan.keys.push(Key::new(
            "locked".into(),
            zeroize::Zeroizing::new("-----BEGIN ENCRYPTED PRIVATE KEY-----".into()),
            Default::default(),
        ));
        assert!(plan.keys[0].requires_passphrase());
        plan.credentials.push(Credential {
            profile,
            host_fingerprint: None,
            password: None,
            key: Some(0),
        });
        for with_password in [false, true] {
            plan.credentials[0].password =
                with_password.then(|| zeroize::Zeroizing::new("secret".into()));
            let mut result = reconcile_with_usernames(
                plan.preview.documents(),
                &existing,
                Mode::Replace,
                &[(existing[1].key().id, "alice".into())].into(),
            );
            let prepared = plan.prepare_credentials(&mut result, &existing, "local", false);
            let updated = &result.changes.updated[0].document;
            assert_eq!(updated.prefers_group_credentials(), !with_password);
            let (_, target) = profile_target_in(updated, &existing).unwrap();
            assert_eq!(target.username, if with_password { "alice" } else { "" });
            assert_eq!(prepared.unassociated, 0);
            assert_eq!(prepared.writes.len(), usize::from(with_password));
            if let Some(write) = prepared.writes.first() {
                assert!(write.password.is_some());
                assert_eq!(write.key, None);
            }
        }
    }

    #[test]
    fn replacing_metadata_keeps_the_login_inherited_from_the_same_group() {
        let mut existing = [
            existing_group(5, "Prod", None),
            existing_profile(1, "server.example", None, Some(5)),
        ];
        if let Document::Group { settings, .. } = &mut existing[0] {
            settings.identity = Some(Uuid::from_u128(10));
        }
        if let Document::Profile { username, .. } = &mut existing[1] {
            username.clear();
        }
        for (path, same_group) in [
            (&[][..], true),
            (&["Prod"][..], true),
            (&["Staging"][..], false),
        ] {
            let mut plan = Plan::default();
            import_host(&mut plan.preview, "server.example", "alice", path);
            let mut result = reconcile_with_usernames(
                plan.preview.documents(),
                &existing,
                Mode::Replace,
                &[(existing[1].key().id, "alice".into())].into(),
            );
            let prepared = plan.prepare_credentials(&mut result, &existing, "local", false);
            assert!(prepared.writes.is_empty());
            let Document::Profile {
                username, group_id, ..
            } = &result.changes.updated[0].document
            else {
                unreachable!()
            };
            assert_eq!(*group_id == Some(Uuid::from_u128(5)), same_group);
            assert_eq!(username, if same_group { "" } else { "alice" });
        }
    }

    #[test]
    fn replaced_profiles_take_the_imported_endpoint_and_keep_their_settings_and_group() {
        let existing = [
            existing_group(5, "Prod", None),
            existing_profile(1, "server.example", None, Some(5)),
        ];
        let mut preview = Preview::default();
        import_host(&mut preview, "SERVER.example", "alice", &[]);

        let reconciled = reconcile(preview.documents(), &existing, Mode::Replace);

        let mut expected = existing_profile(1, "SERVER.example", Some(22), Some(5));
        if let Document::Profile { name, tags, .. } = &mut expected {
            *name = "Imported".into();
            *tags = vec!["new".into()];
        }
        assert_eq!(
            reconciled.changes.updated,
            [Update {
                expected: existing[1].clone(),
                document: expected,
            }]
        );
        assert!(reconciled.changes.added.is_empty());
        validate_import(&reconciled.changes, &existing).unwrap();
    }

    #[test]
    fn replaced_profiles_move_only_into_an_imported_group() {
        let existing = [
            existing_group(5, "Prod", None),
            existing_group(6, "Staging", None),
            existing_profile(1, "a.example", Some(22), Some(5)),
            existing_profile(2, "b.example", Some(22), None),
        ];
        let mut preview = Preview::default();
        import_host(&mut preview, "a.example", "alice", &["Staging"]);
        import_host(&mut preview, "b.example", "alice", &[]);

        let reconciled = reconcile(preview.documents(), &existing, Mode::Replace);

        assert_eq!(
            reconciled
                .changes
                .updated
                .iter()
                .map(|update| (update.document.key().id, update.document.parent_group()))
                .collect::<Vec<_>>(),
            [
                (Uuid::from_u128(1), Some(Uuid::from_u128(6))),
                (Uuid::from_u128(2), None)
            ]
        );
        validate_import(&reconciled.changes, &existing).unwrap();
    }

    #[test]
    fn replace_merges_groups_by_path_and_reparents_their_children() {
        let existing = [
            existing_group(1, "Prod", None),
            existing_group(2, "Web", Some(9)),
            existing_group(9, "Staging", None),
        ];
        let mut preview = Preview::default();
        let in_prod = import_host(&mut preview, "a.example", "alice", &["Prod"]);
        let in_web = import_host(&mut preview, "b.example", "alice", &["Prod", "Web"]);

        let reconciled = reconcile(preview.documents(), &existing, Mode::Replace);

        let added = &reconciled.changes.added;
        let web = added
            .iter()
            .find(|document| matches!(document, Document::Group { name, .. } if name == "Web"))
            .unwrap();
        assert_eq!(web.parent_group(), Some(Uuid::from_u128(1)));
        assert_eq!(
            added
                .iter()
                .map(|document| (document.key().id, document.parent_group()))
                .filter(|(id, _)| *id != web.key().id)
                .collect::<Vec<_>>(),
            [
                (in_prod, Some(Uuid::from_u128(1))),
                (in_web, Some(web.key().id))
            ]
        );
        assert_eq!(reconciled.duplicates.groups, 1);
        assert!(reconciled.changes.updated.is_empty());
        validate_import(&reconciled.changes, &existing).unwrap();
    }

    #[test]
    fn a_new_duplicate_parent_keeps_its_children_and_hosts() {
        let existing = [
            existing_group(1, "Prod", None),
            existing_group(2, "Web", Some(1)),
        ];
        let imported = [
            existing_group(3, "Prod", None),
            existing_group(4, "Prod", None),
            existing_group(5, "Web", Some(4)),
            existing_profile(6, "web.example", None, Some(5)),
        ];
        let result = reconcile(&imported, &existing, Mode::Replace);
        assert_eq!(result.duplicates.groups, 2);
        assert_eq!(result.changes.added, imported[1..]);
        assert_eq!(result.changes.expected_groups, existing[..1]);
        validate_import(&result.changes, &existing).unwrap();
    }

    #[test]
    fn matching_children_must_belong_to_the_chosen_existing_parent() {
        let existing = [
            existing_group(1, "Prod", None),
            existing_group(2, "Prod", None),
            existing_group(3, "Web", Some(2)),
        ];
        let imported = [
            existing_group(4, "Prod", None),
            existing_group(5, "Web", Some(4)),
        ];
        let result = reconcile(&imported, &existing, Mode::Replace);
        assert_eq!(result.changes.added, [existing_group(5, "Web", Some(1))]);
        assert_eq!(result.duplicates.groups, 1);
    }

    #[test]
    fn replace_does_not_overwrite_unrelated_unnamed_snippets() {
        let existing = [existing_snippet(1, "", "uptime")];
        let imported = [existing_snippet(2, "", "df -h")];
        let result = reconcile(&imported, &existing, Mode::Replace);
        assert_eq!(result.duplicates.snippets, 0);
        assert_eq!(result.changes.added, imported);
        assert!(result.changes.updated.is_empty());
    }

    #[test]
    fn replace_updates_a_snippet_script_by_trimmed_name() {
        let existing = [existing_snippet(1, "uptime", "uptime")];
        let mut preview = Preview::default();
        preview.snippet(" uptime ", "uptime -p").unwrap();

        let reconciled = reconcile(preview.documents(), &existing, Mode::Replace);

        assert_eq!(
            reconciled.changes.updated,
            [Update {
                expected: existing[0].clone(),
                document: existing_snippet(1, "uptime", "uptime -p"),
            }]
        );
        assert_eq!(reconciled.duplicates.snippets, 1);
    }

    #[test]
    fn replace_only_updates_same_named_snippets_in_the_same_package() {
        let package = |id, name: &str| Document::SnippetPackage {
            id: Uuid::from_u128(id),
            name: name.to_owned(),
        };
        let deployment = |id, package, script| {
            let mut snippet = existing_snippet(id, "Deploy", script);
            if let Document::Snippet { package_id, .. } = &mut snippet {
                *package_id = Some(Uuid::from_u128(package));
            }
            snippet
        };
        let existing = [
            package(1, "Production"),
            package(2, "Staging"),
            deployment(3, 1, "echo production"),
            deployment(4, 2, "echo old staging"),
        ];
        let imported = [package(5, "Staging"), deployment(6, 5, "echo new staging")];
        let reconciled = reconcile(&imported, &existing, Mode::Replace);
        assert_eq!(
            reconciled.changes.updated,
            [Update {
                expected: existing[3].clone(),
                document: deployment(4, 2, "echo new staging"),
            }]
        );

        let existing = [
            package(1, "Staging"),
            package(2, "Staging"),
            existing[3].clone(),
        ];
        let reconciled = reconcile(&imported, &existing, Mode::Replace);
        assert_eq!(reconciled.remap[&Uuid::from_u128(5)], Uuid::from_u128(1));
        assert_eq!(reconciled.duplicates.snippets, 0);
        assert!(reconciled.changes.updated.is_empty());
        assert_eq!(
            reconciled.changes.added,
            [deployment(6, 1, "echo new staging")]
        );
        validate_import(&reconciled.changes, &existing).unwrap();
    }

    #[test]
    fn add_counts_duplicates_and_writes_every_record_new() {
        let existing = [
            existing_group(1, "Prod", None),
            existing_profile(2, "a.example", Some(22), Some(1)),
            existing_snippet(3, "uptime", "uptime"),
        ];
        let mut preview = Preview::default();
        import_host(&mut preview, "a.example", "alice", &["Prod"]);
        import_host(&mut preview, "b.example", "alice", &["Prod"]);
        preview.snippet("uptime", "uptime").unwrap();

        let reconciled = reconcile(preview.documents(), &existing, Mode::Add);

        assert_eq!(
            reconciled.duplicates,
            Duplicates {
                hosts: 1,
                groups: 1,
                snippets: 1,
                packages: 0,
            }
        );
        assert_eq!(reconciled.changes.added, preview.documents());
        assert!(reconciled.changes.updated.is_empty());
        assert!(reconciled.remap.is_empty());
    }

    #[test]
    fn duplicates_pick_the_first_existing_record_and_update_it_once() {
        let mut second = existing_profile(1, "a.example", Some(22), None);
        let mut first = existing_profile(2, "a.example", Some(22), None);
        if let (Document::Profile { name: second, .. }, Document::Profile { name: first, .. }) =
            (&mut second, &mut first)
        {
            *second = "Beta".into();
            *first = "Alpha".into();
        }
        let existing = [second, first];
        let mut preview = Preview::default();
        let claimed = import_host(&mut preview, "a.example", "alice", &[]);
        let extra = import_host(&mut preview, "a.example", "alice", &[]);

        let reconciled = reconcile(preview.documents(), &existing, Mode::Replace);

        let (counts, replacements) =
            super::super::duplicate_counts(preview.documents(), &existing, &Default::default());
        assert_eq!(counts, reconciled.duplicates);
        assert_eq!(replacements, reconciled.remap.len());
        assert_eq!(reconciled.remap[&claimed], Uuid::from_u128(2));
        assert_eq!(reconciled.changes.updated.len(), 1);
        assert_eq!(reconciled.changes.added[0].key().id, extra);
        assert_eq!(reconciled.duplicates.hosts, 2);
    }
}

mod planning {
    use uuid::Uuid;
    use zeroize::Zeroizing;

    use super::super::{Key, Plan};

    #[test]
    fn keys_match_keychain_entries_by_public_key_fingerprint() {
        let generated =
            crate::keys::generate(crate::keys::KeyGeneration::Ed25519, Some("passphrase")).unwrap();
        let info = crate::keys::describe(&generated, None).unwrap();
        let key = |label: &str, private_key: &str| {
            Key::new(
                label.into(),
                Zeroizing::new(private_key.into()),
                Zeroizing::new("passphrase".into()),
            )
        };
        let entry = |id: u128, fingerprint: &str| crate::keychain::KeyEntry {
            id: Uuid::from_u128(id),
            label: "Saved".into(),
            algorithm: info.algorithm.clone(),
            public_key: info.public_key.clone(),
            fingerprint: fingerprint.into(),
            passphrase_saved: false,
        };
        let plan = Plan {
            keys: vec![key("deploy", &generated), key("broken", "not a key")],
            ..Default::default()
        };

        let existing = plan.existing_keys(&[
            entry(1, "SHA256:other"),
            entry(2, &info.fingerprint),
            entry(3, &info.fingerprint),
        ]);

        assert_eq!(existing, [Some(Uuid::from_u128(2)), None]);
    }
}
