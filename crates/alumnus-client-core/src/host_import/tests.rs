use super::{Format, parse, read, validate_import};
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
    validate_import(records).unwrap();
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
