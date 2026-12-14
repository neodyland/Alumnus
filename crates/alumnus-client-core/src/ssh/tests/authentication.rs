use super::*;

#[tokio::test]
pub(super) async fn password_can_be_retried_after_host_verification_on_the_same_connection() {
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let (target, server) = start_server(None).await;
    let port = target.port;
    let ssh = Sessions::default();
    let (commands, mut events, cancel) =
        ssh.spawn(store.clone(), target, SIZE, BackspaceMode::Default);
    let Event::ConfirmHost { key, answer } = next(&mut events).await else {
        panic!("expected a first-use host key")
    };
    answer.send(true).unwrap();
    let Event::Authenticate {
        methods,
        host_key,
        notice: None,
        answer,
        ..
    } = next(&mut events).await
    else {
        panic!("expected a password request after verifying the host key")
    };
    assert_eq!(methods, [MethodKind::Password]);
    assert_eq!(host_key, key);
    assert_eq!(
        store.check_host_key("127.0.0.1", port, &key).await.unwrap(),
        HostTrust::Trusted
    );
    assert!(answer.send(password("incorrect")).is_ok());
    let Event::Authenticate {
        methods,
        notice: Some(AuthNotice::Rejected),
        answer,
        ..
    } = next(&mut events).await
    else {
        panic!("expected another password request after rejection")
    };
    assert_eq!(methods, [MethodKind::Password]);
    assert!(answer.send(password("test-password")).is_ok());
    assert!(matches!(next(&mut events).await, Event::Connected { .. }));
    commands
        .send(Command::Input(b"hello".to_vec()))
        .await
        .unwrap();
    assert!(matches!(next(&mut events).await, Event::Output(data) if data == b"hello"));
    drop(cancel);
    assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
    assert_remote_disconnected(remote_end(server).await);
}

#[tokio::test]
pub(super) async fn changed_host_key_stops_before_password_authentication() {
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let (target, server) = start_server(None).await;
    let key = HostKey {
        algorithm: "ssh-ed25519".to_owned(),
        fingerprint: "previous-key".to_owned(),
        public_key: vec![1],
    };
    store
        .trust_host_key(&target.host, target.port, &key)
        .await
        .unwrap();
    let (_commands, mut events, _cancel) =
        Sessions::default().spawn(store, target, SIZE, BackspaceMode::Default);
    let Event::Closed(Err(Error::HostKeyChanged { saved, presented })) = next(&mut events).await
    else {
        panic!("expected the host key mismatch to terminate SSH before authentication")
    };
    assert_eq!(*saved, key);
    assert_ne!(presented.public_key, key.public_key);
    server.abort();
}

#[tokio::test]
pub(super) async fn profile_password_is_used_only_for_its_verified_host_key() {
    for matching in [false, true] {
        let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let (target, server) = start_server(None).await;
        let auth = if matching {
            Authentication::Password {
                password: Zeroizing::new("test-password".to_owned()),
                host_fingerprint: None,
            }
        } else {
            Authentication::Password {
                password: Zeroizing::new("test-password".to_owned()),
                host_fingerprint: Some("different fingerprint".to_owned()),
            }
        };
        let (_commands, mut events, cancel) =
            Sessions::default().spawn(store, target, SIZE, BackspaceMode::Default);
        let Event::ConfirmHost { answer, .. } = next(&mut events).await else {
            panic!("expected host verification before sending the saved password")
        };
        answer.send(true).unwrap();
        let Event::Authenticate { answer, .. } = next(&mut events).await else {
            panic!("expected authentication methods after verifying the host key");
        };
        assert!(answer.send(auth).is_ok());
        let outcome = next(&mut events).await;
        if matching {
            assert!(matches!(outcome, Event::Connected { .. }));
        } else {
            assert!(matches!(
                outcome,
                Event::Authenticate {
                    notice: Some(AuthNotice::CredentialsHostChanged),
                    ..
                }
            ));
        }
        drop(cancel);
        server.abort();
    }
}

#[tokio::test]
async fn selected_agent_key_can_be_followed_by_interactive_authentication() {
    use russh::keys::agent::client::AgentClient;
    let (client, server) = tokio::io::duplex(4096);
    let stream = futures_util::stream::iter([Ok(server)]);
    keys::agent::server::serve(stream, ()).await.unwrap();
    let mut client = AgentClient::connect(client);
    let mut public = Vec::new();
    for _ in 0..2 {
        let secret = crate::keys::generate(crate::keys::KeyGeneration::Ed25519, None).unwrap();
        let key = PrivateKey::from_openssh(secret.as_bytes()).unwrap();
        client.add_identity(&key, &[]).await.unwrap();
        public.push(key.public_key().clone());
    }
    let keys = agent::Identities::load(client.dynamic()).await.unwrap();
    let fingerprint = public[1].fingerprint(HashAlg::Sha256).to_string();
    let index = keys.labels().position(|(_, fp)| fp == fingerprint).unwrap();
    authenticate_encrypted_key(
        &public[1],
        Authentication::Agent(keys.select(index).unwrap()),
        None,
    )
    .await;
}

#[tokio::test]
pub(super) async fn encrypted_private_key_can_be_followed_by_multiple_interactive_challenges() {
    let encrypted =
        crate::keys::generate(crate::keys::KeyGeneration::Ed25519, Some("test-passphrase"))
            .unwrap();
    let key = PrivateKey::from_openssh(encrypted.as_bytes()).unwrap();
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().join("test_ed25519");
    std::fs::write(&path, encrypted.as_bytes()).unwrap();
    let file = path.display().to_string();
    let label = "Work key".to_owned();
    for (auth, requested) in [
        (
            Authentication::PrivateKey {
                path,
                #[cfg(all(windows, feature = "fido2"))]
                window: None,
            },
            Some(file),
        ),
        (
            Authentication::StoredKey {
                label: label.clone(),
                secret: encrypted.clone(),
                passphrase: None,
                host_fingerprint: None,
                fallback_password: None,
                #[cfg(all(windows, feature = "fido2"))]
                window: None,
            },
            Some(label.clone()),
        ),
        (
            Authentication::StoredKey {
                label,
                secret: encrypted,
                passphrase: Some(Zeroizing::new("test-passphrase".to_owned())),
                host_fingerprint: None,
                fallback_password: None,
                #[cfg(all(windows, feature = "fido2"))]
                window: None,
            },
            None,
        ),
    ] {
        authenticate_encrypted_key(key.public_key(), auth, requested.as_deref()).await;
    }
}

#[tokio::test]
pub(super) async fn generated_hybrid_mldsa_keys_authenticate_from_saved_key_material() {
    use crate::keychain::{KeyUpdate, prepare_update};
    use crate::keys::{KeyGeneration, MlDsaParameterSet, generate};

    for (parameters, algorithm) in [
        (MlDsaParameterSet::MlDsa44Ed25519, "ssh-mldsa44-ed25519"),
        (MlDsaParameterSet::MlDsa87P384, "ssh-mldsa87-p384"),
    ] {
        let passphrase = Zeroizing::new("test-passphrase".to_owned());
        let secret = generate(KeyGeneration::MlDsa(parameters), Some(&passphrase)).unwrap();
        let (entry, material) = prepare_update(
            uuid::Uuid::new_v4(),
            KeyUpdate {
                existing: None,
                label: "Hybrid test key".into(),
                secret: Some(secret),
                passphrase: Some(passphrase),
                remember_passphrase: true,
                comment: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(entry.algorithm, algorithm);
        let public_key = PublicKey::from_openssh(&entry.public_key).unwrap();
        assert_eq!(public_key.algorithm().as_str(), algorithm);

        authenticate_encrypted_key(
            &public_key,
            Authentication::StoredKey {
                label: entry.label,
                secret: material.secret,
                passphrase: material.passphrase,
                host_fingerprint: None,
                fallback_password: None,
                #[cfg(all(windows, feature = "fido2"))]
                window: None,
            },
            None,
        )
        .await;
    }
}

pub(super) async fn authenticate_encrypted_key(
    public_key: &PublicKey,
    auth: Authentication,
    label: Option<&str>,
) {
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let (target, server) = start_server(Some(public_key.clone())).await;
    let (_commands, mut events, cancel) =
        Sessions::default().spawn(store, target, SIZE, BackspaceMode::Default);
    let Event::ConfirmHost { answer, .. } = next(&mut events).await else {
        panic!("expected a host key confirmation")
    };
    answer.send(true).unwrap();
    let Event::Authenticate {
        methods, answer, ..
    } = next(&mut events).await
    else {
        panic!("expected authentication methods after verifying the host key");
    };
    assert_eq!(
        methods,
        [MethodKind::PublicKey, MethodKind::KeyboardInteractive]
    );
    assert!(answer.send(auth).is_ok());
    if let Some(label) = label {
        let Event::KeyPassphrase {
            label: requested,
            answer,
        } = next(&mut events).await
        else {
            panic!("expected a private key passphrase request")
        };
        assert_eq!(requested, label);
        answer
            .send(Zeroizing::new("test-passphrase".to_owned()))
            .unwrap();
    }

    assert!(matches!(
        next(&mut events).await,
        Event::AuthenticationContinues(MethodKind::KeyboardInteractive)
    ));
    for (label, value) in [
        ("Account passcode", "test-passcode"),
        ("One-time code", "012345"),
    ] {
        let Event::KeyboardInteractive {
            prompts, answer, ..
        } = next(&mut events).await
        else {
            panic!("expected challenge {label}")
        };
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].prompt, label);
        assert!(!prompts[0].echo);
        answer.send(Zeroizing::new(vec![value.to_owned()])).unwrap();
    }
    assert!(matches!(next(&mut events).await, Event::Connected { .. }));
    drop(cancel);
    assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
    server.abort();
}
