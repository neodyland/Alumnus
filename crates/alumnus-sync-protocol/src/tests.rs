use super::*;

#[test]
fn legacy_snippets_keep_the_original_script_and_serialized_shape() {
    let json = serde_json::json!({
        "kind": "snippet",
        "id": Uuid::new_v4(),
        "name": "Print template",
        "script": "echo '{{name}}'",
    });
    let snippet: Document = serde_json::from_value(json.clone()).unwrap();
    assert!(snippet.validate().is_ok());
    assert!(matches!(&snippet, Document::Snippet { inputs, .. } if inputs.is_empty()));
    assert_eq!(serde_json::to_value(snippet).unwrap(), json);
}

#[test]
fn snippet_input_definitions_require_unique_names_and_single_line_defaults() {
    let record = serde_json::json!({
        "kind": "snippet",
        "id": Uuid::new_v4(),
        "name": "Deploy",
        "script": "echo {{environment}} {{suffix}}",
        "inputs": [
            { "name": "environment", "default_value": "staging" },
            { "name": "suffix", "optional": true, "escape": "powershell" },
        ],
    });
    let snippet: Document = serde_json::from_value(record.clone()).unwrap();
    assert!(snippet.validate().is_ok());
    let Document::Snippet { inputs, .. } = &snippet else {
        panic!("Expected a snippet");
    };
    assert_eq!(inputs[0].escape, SnippetInputEscape::Posix);
    assert_eq!(inputs[1].escape, SnippetInputEscape::PowerShell);
    assert_eq!(serde_json::to_value(&snippet).unwrap(), record);

    for (field, value) in [
        ("name", "environment"),
        ("name", ""),
        ("default_value", "one\ntwo"),
    ] {
        let mut invalid = record.clone();
        invalid["inputs"][1][field] = value.into();
        let snippet: Document = serde_json::from_value(invalid).unwrap();
        assert_eq!(snippet.validate(), Err(InvalidField::SnippetInputs));
    }
}

#[test]
fn group_settings_inherit_each_field_from_the_nearest_ancestor() {
    let parent = Uuid::new_v4();
    let child = Uuid::new_v4();
    let jump = Uuid::new_v4();
    let groups = [
        Document::Group {
            id: parent,
            name: "Parent".into(),
            parent_id: None,
            settings: GroupSettings {
                port: Some(2222),
                theme: Some(TerminalTheme::Forest),
                jump_hosts: Some(vec![jump]),
                ..Default::default()
            },
        },
        Document::Group {
            id: child,
            name: "Child".into(),
            parent_id: Some(parent),
            settings: GroupSettings {
                port: Some(22),
                jump_hosts: Some(Vec::new()),
                ..Default::default()
            },
        },
    ];
    let settings = inherited_group_settings(&groups, Some(child));
    assert_eq!(settings.port, Some(22));
    assert_eq!(settings.theme, Some(TerminalTheme::Forest));
    assert_eq!(settings.jump_hosts, Some(Vec::new()));
}

#[test]
fn group_connection_options_resolve_parent_defaults_and_explicit_host_values() {
    let [parent, child, snippet, override_snippet] = std::array::from_fn(|_| Uuid::new_v4());
    let proxy = ProxySettings {
        kind: ProxyKind::Socks5,
        host: "proxy.example.test".into(),
        port: 1080,
        requires_authentication: true,
    };
    let environment = vec![EnvironmentVariable {
        name: "LANG".into(),
        value: "C.UTF-8".into(),
    }];
    let documents = [
        Document::Group {
            id: parent,
            name: "Parent".into(),
            parent_id: None,
            settings: GroupSettings {
                proxy: Some(proxy.clone()),
                startup_snippet: Some(snippet),
                environment: environment.clone(),
                mosh: Some(true),
                ..Default::default()
            },
        },
        Document::Group {
            id: child,
            name: "Child".into(),
            parent_id: Some(parent),
            settings: GroupSettings {
                mosh: Some(false),
                ..Default::default()
            },
        },
    ];
    assert!(documents.iter().all(|document| document.validate().is_ok()));
    let defaults = inherited_group_settings(&documents, Some(child));
    let mut terminal = TerminalSettings::default();
    terminal.inherit_group_defaults(&defaults);
    assert_eq!(terminal.startup_snippet, Some(snippet));
    assert_eq!(terminal.environment, environment);
    assert_eq!(terminal.mosh, Some(false));

    let explicit = TerminalSettings {
        startup_snippet: Some(override_snippet),
        mosh: Some(true),
        environment: vec![EnvironmentVariable {
            name: "TERM".into(),
            value: "vt100".into(),
        }],
        ..Default::default()
    };
    let mut resolved = explicit.clone();
    resolved.inherit_group_defaults(&defaults);
    assert_eq!(resolved, explicit);

    let mut host = profile("host.example.test", 22);
    host.set_parent_group(Some(child));
    assert_eq!(host.proxy_in(&documents), Some((parent, &proxy)));
    if let Document::Profile {
        use_host_defaults, ..
    } = &mut host
    {
        *use_host_defaults = true;
    }
    assert!(host.proxy_in(&documents).is_none());
    let host_id = host.key().id;
    if let Document::Profile { proxy: saved, .. } = &mut host {
        *saved = Some(proxy.clone());
    }
    assert_eq!(host.proxy_in(&documents), Some((host_id, &proxy)));
}

fn profile(host: &str, port: u16) -> Document {
    Document::Profile {
        id: Uuid::new_v4(),
        name: "開発環境".into(),
        host: host.into(),
        port: Some(port),
        username: "developer".into(),
        group_id: None,
        backspace: None,
        terminal: Default::default(),
        proxy: None,
        tags: Vec::new(),
        jump_hosts: None,
        use_host_defaults: false,
        use_host_credentials: false,
        prefer_group_credentials: false,
    }
}

#[test]
fn telnet_settings_round_trip_without_changing_legacy_ssh_profiles() {
    let mut doc = profile("router.test", 2222);
    assert!(doc.ssh_enabled());
    assert!(
        serde_json::to_value(&doc)
            .unwrap()
            .get("terminal")
            .is_none()
    );
    let Document::Profile { terminal, .. } = &mut doc else {
        unreachable!()
    };
    terminal.ssh_disabled = true;
    terminal.telnet = Some(TelnetSettings {
        port: 2323,
        encoding: Some(TerminalEncoding::ShiftJis),
        theme: Some(TerminalTheme::Forest),
    });
    doc.validate().unwrap();
    let mut json = serde_json::to_value(&doc).unwrap();
    assert_eq!(
        serde_json::from_value::<Document>(json.clone()).unwrap(),
        doc
    );
    assert!(!doc.ssh_enabled());
    json["terminal"]["telnet"]["port"] = serde_json::json!(0);
    assert_eq!(
        serde_json::from_value::<Document>(json.clone())
            .unwrap()
            .validate(),
        Err(InvalidField::Port)
    );
    json["terminal"]["telnet"]["password"] = serde_json::json!("not a sync field");
    assert!(serde_json::from_value::<Document>(json).is_err());
}

#[test]
fn host_documents_distinguish_inherited_and_explicit_terminal_settings() {
    let mut json = serde_json::json!({
        "kind": "profile",
        "id": Uuid::new_v4(),
        "name": "Example",
        "host": "example.test",
        "port": 22,
        "username": "",
        "group_id": null,
    });
    let default: Document = serde_json::from_value(json.clone()).unwrap();
    assert!(matches!(
        default,
        Document::Profile {
            backspace: None,
            terminal: TerminalSettings {
                encoding: None,
                theme: None,
                startup_snippet: None,
                ref environment,
                mosh: None,
                ..
            },
            ref tags,
            ..
        } if tags.is_empty() && environment.is_empty()
    ));
    assert_eq!(serde_json::to_value(default).unwrap(), json);

    json["backspace"] = serde_json::json!("control_h");
    let snippet = Uuid::new_v4();
    json["terminal"] = serde_json::json!({
        "encoding": "shift_jis",
        "theme": "dark",
        "startup_snippet": snippet,
        "environment": [{"name": "LC_TIME", "value": "C "}],
        "mosh": true,
    });
    let customized: Document = serde_json::from_value(json.clone()).unwrap();
    assert!(matches!(
        customized,
        Document::Profile {
            backspace: Some(BackspaceMode::ControlH),
            terminal: TerminalSettings {
                encoding: Some(TerminalEncoding::ShiftJis),
                theme: Some(TerminalTheme::Dark),
                startup_snippet: Some(id),
                ref environment,
                mosh: Some(true),
                ..
            },
            ..
        } if id == snippet && environment == &[EnvironmentVariable {
            name: "LC_TIME".into(),
            value: "C ".into(),
        }]
    ));
    customized.validate().unwrap();
    assert_eq!(serde_json::to_value(customized).unwrap(), json);

    json["terminal"]["environment"] = serde_json::json!([
        {"name": "LC_TIME", "value": ""},
        {"name": "LC_TIME", "value": "C"},
    ]);
    let duplicate: Document = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(duplicate.validate(), Err(InvalidField::Environment));

    json["backspace"] = serde_json::json!("default");
    json["terminal"] = serde_json::json!({"encoding": "utf8"});
    let explicit: Document = serde_json::from_value(json.clone()).unwrap();
    assert!(matches!(
        explicit,
        Document::Profile {
            backspace: Some(BackspaceMode::Default),
            terminal: TerminalSettings {
                encoding: Some(TerminalEncoding::Utf8),
                theme: None,
                startup_snippet: None,
                ..
            },
            ..
        }
    ));
    assert_eq!(serde_json::to_value(explicit).unwrap(), json);
}

#[test]
fn jump_host_order_round_trips_and_rejects_repeated_hosts() {
    let mut document = profile("example.test", 22);
    let destination = document.key().id;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let Document::Profile { jump_hosts, .. } = &mut document else {
        unreachable!()
    };
    *jump_hosts = Some(vec![first, second]);
    assert!(document.validate().is_ok());
    let json = serde_json::to_value(&document).unwrap();
    assert_eq!(json["jump_hosts"], serde_json::json!([first, second]));
    assert_eq!(serde_json::from_value::<Document>(json).unwrap(), document);
    for invalid in [first, destination] {
        let mut invalid_chain = document.clone();
        let Document::Profile { jump_hosts, .. } = &mut invalid_chain else {
            unreachable!()
        };
        jump_hosts.as_mut().unwrap().push(invalid);
        assert_eq!(invalid_chain.validate(), Err(InvalidField::JumpHosts));
    }
}

#[test]
fn distinguishes_inherited_routes_from_explicit_direct_connections() {
    let mut document = profile("example.test", 22);
    let inherited = serde_json::to_value(&document).unwrap();
    assert!(inherited.get("jump_hosts").is_none());
    assert_eq!(
        serde_json::from_value::<Document>(inherited).unwrap(),
        document
    );

    let Document::Profile { jump_hosts, .. } = &mut document else {
        unreachable!()
    };
    *jump_hosts = Some(Vec::new());
    let direct = serde_json::to_value(&document).unwrap();
    assert_eq!(direct["jump_hosts"], serde_json::json!([]));
    assert_eq!(
        serde_json::from_value::<Document>(direct).unwrap(),
        document
    );
}

#[test]
fn tags_round_trip_and_reject_duplicates_or_invalid_values() {
    let mut document = profile("example.test", 22);
    let Document::Profile { tags, .. } = &mut document else {
        unreachable!()
    };
    tags.extend(["Production".into(), "本番".into()]);
    assert_eq!(document.validate(), Ok(()));
    let decoded: Document =
        serde_json::from_value(serde_json::to_value(&document).unwrap()).unwrap();
    assert_eq!(decoded, document);

    let Document::Profile { tags, .. } = &mut document else {
        unreachable!()
    };
    tags.push("production".into());
    assert_eq!(document.validate(), Err(InvalidField::Tags));
    assert!(!valid_tag(" leading space"));
    assert!(!valid_tag("has\nnewline"));
    assert!(!valid_tag(&"a".repeat(65)));
}

#[test]
fn accepts_ipv6_and_non_ascii_display_names() {
    assert_eq!(profile("2001:db8::1", 2200).validate(), Ok(()));
}

#[test]
fn accepts_a_profile_without_an_ssh_username() {
    let mut document = profile("example.test", 22);
    let Document::Profile { username, .. } = &mut document else {
        unreachable!()
    };
    username.clear();
    assert_eq!(document.validate(), Ok(()));
}

#[test]
fn rejects_invalid_connection_fields() {
    assert_eq!(profile("dev host", 22).validate(), Err(InvalidField::Host));
    assert_eq!(
        profile("example.test", 0).validate(),
        Err(InvalidField::Port)
    );
}

#[test]
fn profiles_carry_every_terminal_theme_by_its_wire_name() {
    for (theme, name) in [
        (TerminalTheme::Hacker, "hacker"),
        (TerminalTheme::Kankitsu, "kankitsu"),
        (TerminalTheme::Shimokitazawa, "shimokitazawa"),
    ] {
        let json = serde_json::json!({
            "kind": "profile",
            "id": Uuid::nil(),
            "name": "Web",
            "host": "example.test",
            "username": "deploy",
            "group_id": null,
            "terminal": { "theme": name },
        });
        let profile: Document = serde_json::from_value(json.clone()).unwrap();
        assert!(profile.validate().is_ok());
        let Document::Profile { terminal, .. } = &profile else {
            panic!("a profile document");
        };
        assert_eq!(terminal.theme, Some(theme));
        assert_eq!(serde_json::to_value(&profile).unwrap(), json);
    }
}
