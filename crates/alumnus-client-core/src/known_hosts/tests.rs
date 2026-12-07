use russh::keys::{Algorithm, PrivateKey, ssh_key::known_hosts::HostPatterns};
use sqlx::sqlite::SqliteConnectOptions;

use super::*;

fn public_key() -> PublicKey {
    PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
        .unwrap()
        .public_key()
        .clone()
}

#[test]
fn imports_exact_aliases_custom_ports_and_resolvable_hashes() {
    let key = PublicKey::from_openssh(
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINdamAGCsQq31Uv+08lkBzoO4XLz2qYjJa8CGmj3B1Ea",
    )
    .unwrap();
    let openssh = key.to_openssh().unwrap();
    let salt = vec![17; 20];
    let hmac = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &salt);
    let hash = hmac::sign(&hmac, b"[private.example.test]:2200");
    let encrypted = HostPatterns::HashedName {
        salt,
        hash: hash.as_ref().try_into().unwrap(),
    };
    let input = format!(
        "# OpenSSH entries\nExample.TEST,alias.example.test\t{openssh}\n[2001:0db8::1]:2222 {openssh}\n{} {openssh}",
        encrypted.to_string(),
    );
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("known_hosts");
    std::fs::write(&path, &input).unwrap();
    let preview = read_import(&path, &[("private.example.test".into(), 2200)]).unwrap();
    let addresses: Vec<_> = preview
        .entries
        .iter()
        .map(|entry| (entry.host.as_str(), entry.port))
        .collect();
    assert_eq!(
        addresses,
        [
            ("2001:db8::1", 2222),
            ("alias.example.test", 22),
            ("example.test", 22),
            ("private.example.test", 2200),
        ]
    );
    assert_eq!(preview.skipped, 0);
    assert!(
        preview
            .entries
            .iter()
            .all(|entry| entry.key == HostKey::from_public_key(&key).unwrap())
    );
    assert_eq!(parse_import(&input, &[]).skipped, 1);
}

#[test]
fn does_not_pin_revoked_wildcard_or_ambiguous_keys() {
    let first = public_key().to_openssh().unwrap();
    let second = public_key().to_openssh().unwrap();
    let revoked = public_key().to_openssh().unwrap();
    let input = [
        format!("ambiguous.test {first}"),
        format!("ambiguous.test {second}"),
        format!("*.example.test {first}"),
        format!("!exact.test,exact.test {first}"),
        format!("@cert-authority ca.test {first}"),
        format!("revoked.test {revoked}"),
        format!("@revoked revoked.test {revoked}"),
        format!("good.test {first}"),
        "not a key".into(),
    ]
    .join("\n");
    let preview = parse_import(&input, &[]);
    assert_eq!(preview.entries.len(), 1);
    assert_eq!(preview.entries[0].host, "good.test");
    assert_eq!(preview.skipped, 7);
}

#[tokio::test]
async fn importing_and_removing_preserve_an_existing_different_key() {
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let original = KnownHost {
        host: "example.test".into(),
        port: 2222,
        key: HostKey::from_public_key(&public_key()).unwrap(),
    };
    let changed = KnownHost {
        key: HostKey::from_public_key(&public_key()).unwrap(),
        ..original.clone()
    };

    let result = store
        .import_known_hosts(&[original.clone(), original.clone(), changed.clone()])
        .await
        .unwrap();
    assert_eq!((result.added, result.existing, result.conflicts), (1, 1, 1));
    assert_eq!(store.known_hosts().await.unwrap(), vec![original.clone()]);
    assert!(!store.forget_known_host(&changed).await.unwrap());
    assert_eq!(
        store
            .check_host_key(&original.host, original.port, &original.key)
            .await
            .unwrap(),
        HostTrust::Trusted
    );

    assert!(store.forget_known_host(&original).await.unwrap());
    assert_eq!(
        store
            .check_host_key(&original.host, original.port, &original.key)
            .await
            .unwrap(),
        HostTrust::Unknown
    );
}
