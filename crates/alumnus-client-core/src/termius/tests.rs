use std::sync::atomic::{AtomicU8, Ordering};

use alumnus_sync_protocol::Document;
use uuid::Uuid;

use super::*;

const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

fn key() -> LocalKey {
    parse_key(KEY).unwrap()
}

fn reader() -> Reader {
    Reader {
        cipher: XSalsa20Poly1305::new((&*key()).into()),
        skipped: Skipped::default(),
        opened: false,
    }
}

fn seal(plain: &str) -> Value {
    let cipher = XSalsa20Poly1305::new((&*key()).into());
    static COUNTER: AtomicU8 = AtomicU8::new(0);
    let nonce = Nonce::from([COUNTER.fetch_add(1, Ordering::Relaxed); 24]);
    let mut bytes = vec![ENCRYPTION_VERSION, 0];
    bytes.extend_from_slice(&nonce);
    bytes.extend(cipher.encrypt(&nonce, plain.as_bytes()).unwrap());
    Value::String(STANDARD.encode(bytes))
}

fn object(fields: Vec<(&str, Value)>) -> Value {
    Value::Object(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}

fn link(id: f64) -> Value {
    object(vec![
        ("id", Value::Number(id + 1000.0)),
        ("local_id", Value::Number(id)),
    ])
}

fn store(rows: Vec<Value>) -> indexeddb::Store {
    indexeddb::Store {
        rows,
        unreadable: 0,
    }
}

#[test]
fn libsodium_secretbox_vector_decrypts() {
    let mut reader = reader();
    let row = object(vec![
        (
            "password",
            Value::String(
                "BABkZWZnaGlqa2xtbm9wcXJzdHV2d3h5enviWM8eKRVYpmvskdNt6lqOccD3vVLTuoDT0FP1RPfUd0zO"
                    .into(),
            ),
        ),
        (
            "passphrase",
            Value::String("BABkZWZnaGlqa2xtbm9wcXJzdHV2d3h5env0lXLWGUKB48h/u04hBpMs".into()),
        ),
    ]);
    assert_eq!(
        reader
            .decrypt(&row, "password")
            .ok()
            .as_deref()
            .map(String::as_str),
        Some("synthetic-password")
    );
    assert_eq!(
        reader
            .decrypt(&row, "passphrase")
            .ok()
            .as_deref()
            .map(String::as_str),
        Some("")
    );
}

#[test]
fn keys_parse_from_base64_or_hex() {
    let hex: String = (0u8..32).map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(*parse_key(&hex).unwrap(), *key());
    assert_eq!(*parse_key(&format!(" {KEY}\n")).unwrap(), *key());
    assert!(parse_key("AAEC").is_none());
    assert!(parse_key(&hex[2..]).is_none());
}

fn records() -> Records {
    Records {
        groups: store(vec![
            object(vec![
                ("local_id", Value::Number(1.0)),
                ("label", seal("Prod")),
            ]),
            object(vec![
                ("local_id", Value::Number(2.0)),
                ("label", seal("Web")),
                ("parent_group", link(1.0)),
            ]),
        ]),
        keys: store(vec![object(vec![
            ("local_id", Value::Number(5.0)),
            ("label", seal("deploy")),
            ("private_key", seal("-----BEGIN OPENSSH PRIVATE KEY-----")),
            ("public_key", seal("ssh-ed25519 AAAA")),
            ("passphrase", seal("")),
        ])]),
        identities: store(vec![
            object(vec![
                ("local_id", Value::Number(7.0)),
                ("username", seal("alice")),
                ("password", seal("hunter2")),
                ("ssh_key", link(5.0)),
            ]),
            object(vec![
                ("local_id", Value::Number(8.0)),
                ("username", seal("bob")),
                ("password", Value::Null),
                ("ssh_key", Value::Null),
            ]),
        ]),
        configs: store(vec![
            object(vec![
                ("local_id", Value::Number(10.0)),
                ("port", Value::Null),
                ("identity", link(7.0)),
            ]),
            object(vec![
                ("local_id", Value::Number(11.0)),
                ("port", Value::Number(2222.0)),
                ("identity", link(8.0)),
            ]),
        ]),
        hosts: store(vec![
            object(vec![
                ("local_id", Value::Number(20.0)),
                ("label", seal("web-1")),
                ("address", seal("10.0.0.1")),
                ("group", link(2.0)),
                ("ssh_config", link(10.0)),
                ("encrypted_with", Value::Null),
            ]),
            object(vec![
                ("local_id", Value::Number(21.0)),
                ("label", seal("")),
                ("address", seal("db.example")),
                ("group", Value::Null),
                ("ssh_config", link(11.0)),
            ]),
            object(vec![
                ("local_id", Value::Number(22.0)),
                ("label", seal("telnet")),
                ("address", seal("10.0.0.9")),
                ("ssh_config", Value::Null),
            ]),
        ]),
        snippets: store(vec![
            object(vec![
                ("local_id", Value::Number(30.0)),
                ("label", seal("uptime")),
                ("script", seal("uptime")),
                ("encrypted_with", Value::Null),
            ]),
            object(vec![
                ("local_id", Value::Number(31.0)),
                ("label", Value::String("team-only".into())),
                ("script", Value::String("team-only".into())),
                ("encrypted_with", Value::Number(3.0)),
            ]),
        ]),
    }
}

#[test]
fn export_resolves_references_and_plan_attaches_credentials() {
    let export = reader().export(&records()).unwrap();
    assert_eq!(
        export.skipped,
        Skipped {
            not_ssh: 1,
            shared: 1,
            undecryptable: 0,
            unreadable: 0,
        }
    );
    let plan = plan(export).unwrap();
    assert_eq!(
        (
            plan.preview.hosts,
            plan.preview.groups(),
            plan.preview.snippets
        ),
        (2, 2, 1)
    );
    let documents = plan.preview.documents();
    let group = |name: &str| {
        documents.iter().find_map(|document| match document {
            Document::Group {
                id,
                name: found,
                parent_id,
                ..
            } if found == name => Some((*id, *parent_id)),
            _ => None,
        })
    };
    let (prod, root) = group("Prod").unwrap();
    let (web, parent) = group("Web").unwrap();
    assert_eq!((root, parent), (None, Some(prod)));
    let profiles: Vec<_> = documents
        .iter()
        .filter_map(|document| match document {
            Document::Profile {
                id,
                name,
                host,
                port,
                username,
                group_id,
                ..
            } => Some((
                *id,
                name.as_str(),
                host.as_str(),
                *port,
                username.as_str(),
                *group_id,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        profiles
            .iter()
            .map(|(_, name, host, port, username, group)| (*name, *host, *port, *username, *group))
            .collect::<Vec<_>>(),
        vec![
            ("web-1", "10.0.0.1", Some(22), "alice", Some(web)),
            ("db.example", "db.example", Some(2222), "bob", None),
        ]
    );
    assert!(documents.iter().any(|document| matches!(
        document,
        Document::Snippet { name, script, .. } if name == "uptime" && script == "uptime"
    )));
    assert_eq!(plan.keys.len(), 1);
    assert_eq!(plan.keys[0].label, "deploy");
    assert_eq!(plan.credentials.len(), 1);
    let credential = &plan.credentials[0];
    assert_eq!(credential.profile, profiles[0].0);
    assert_eq!(
        credential.password.as_deref().map(String::as_str),
        Some("hunter2")
    );
    assert_eq!(credential.key, Some(0));
    let changes =
        crate::host_import::reconcile(documents, &[], crate::host_import::Mode::Add).changes;
    crate::host_import::validate_import(&changes, &[]).unwrap();
}

#[test]
fn wrong_key_is_reported_when_nothing_opens() {
    let mut reader = reader();
    reader.cipher = XSalsa20Poly1305::new((&[9u8; 32]).into());
    assert!(matches!(reader.export(&records()), Err(Error::WrongKey)));
}

#[test]
fn keys_match_keychain_entries_by_public_key_fingerprint() {
    let generated =
        crate::keys::generate(crate::keys::KeyGeneration::Ed25519, Some("passphrase")).unwrap();
    let info = crate::keys::describe(&generated, None).unwrap();
    let key = |label: &str, private_key: &str| Key {
        label: label.into(),
        fingerprint: fingerprint(private_key, "passphrase"),
        private_key: Zeroizing::new(private_key.into()),
        passphrase: Zeroizing::new("passphrase".into()),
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
        preview: Default::default(),
        keys: vec![key("deploy", &generated), key("broken", "not a key")],
        credentials: Vec::new(),
        skipped: Skipped::default(),
    };

    let existing = plan.existing_keys(&[
        entry(1, "SHA256:other"),
        entry(2, &info.fingerprint),
        entry(3, &info.fingerprint),
    ]);

    assert_eq!(existing, [Some(Uuid::from_u128(2)), None]);
}
