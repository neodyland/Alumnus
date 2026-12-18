use super::*;

#[sqlx::test]
#[ignore = "requires a PostgreSQL DATABASE_URL"]
pub(super) async fn local_users_sign_in_without_oidc_and_reset_revokes_sessions(pool: PgPool) {
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let root = reqwest::Certificate::from_der(cert.cert.der()).unwrap();
    let tls = RustlsConfig::from_pem(
        cert.cert.pem().into_bytes(),
        cert.signing_key.serialize_pem().into_bytes(),
    )
    .await
    .unwrap();
    let listener = StdListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("https://{}", listener.local_addr().unwrap());
    let api = SyncApi::with_test_root(&base, root.clone()).unwrap();
    let client = reqwest::Client::builder()
        .tls_backend_rustls()
        .no_proxy()
        .tls_certs_merge([root])
        .build()
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let admin_key = "fixture-administrator-key-for-local-users";
    let app = Arc::new(AppState {
        password: PasswordAuth::new(pool.clone()),
        sync: SyncService::new(pool, CursorCodec::new(&[1; 32], Uuid::new_v4()).unwrap()),
        identity: Identity::new(client.clone(), None).await.unwrap(),
    });
    let (handle, _server) = serve_tls(
        router(
            app,
            Some(admin::Configuration::for_test(
                directory.path().join("oidc.json"),
                admin_key,
            )),
        ),
        listener,
        tls,
    )
    .await;
    assert!(api.sign_in_configuration().await.is_err());

    let users = format!("{base}/admin/users");
    let request = json!({"username": "Alice", "password": "fixture-passphrase-one"});
    assert_eq!(
        client
            .post(&users)
            .json(&request)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED,
    );
    let created = client
        .post(&users)
        .bearer_auth(admin_key)
        .json(&request)
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    assert!(created.headers().contains_key("x-request-id"));
    assert_eq!(created.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(created.headers()[header::REFERRER_POLICY], "no-referrer");
    let created: serde_json::Value = created.json().await.unwrap();
    assert_eq!(created["username"], "alice");
    let oversized = client
        .post(&users)
        .bearer_auth(admin_key)
        .json(&json!({"username": "unused", "password": "x".repeat(9 * 1024)}))
        .send()
        .await
        .unwrap();
    assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(created.get("password_hash").is_none());
    let config = api.sign_in_configuration().await.unwrap();
    assert!(config.password);
    assert!(config.oidc.is_none());
    assert_eq!(
        client
            .get(format!("{base}/health/ready"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );

    assert_eq!(
        api.password_sign_in("alice".into(), "wrong password")
            .await
            .err()
            .unwrap()
            .code(),
        Some(ErrorCode::Unauthorized)
    );
    let alice = api
        .password_sign_in("ALICE".into(), "fixture-passphrase-one")
        .await
        .unwrap();
    let snapshot = api.snapshot(&alice.access_token).await.unwrap();
    let plaintext = Operation {
        id: Uuid::new_v4(),
        cursor: snapshot.cursor.clone(),
        base_revision: None,
        mutation: Mutation::put(record(Uuid::new_v4(), "Alice's server")),
    };
    assert_eq!(
        api.apply(&alice.access_token, &plaintext)
            .await
            .unwrap_err()
            .code(),
        Some(ErrorCode::InvalidRequest)
    );
    api.apply(
        &alice.access_token,
        &Operation {
            id: Uuid::new_v4(),
            cursor: snapshot.cursor,
            base_revision: None,
            mutation: Mutation::put(Document::Encrypted {
                key: plaintext.mutation.key(),
                sealed: "A".repeat(48),
            }),
        },
    )
    .await
    .unwrap();

    client
        .post(&users)
        .bearer_auth(admin_key)
        .json(&json!({"username": "bob", "password": "fixture-passphrase-two"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let bob = api
        .password_sign_in("bob".into(), "fixture-passphrase-two")
        .await
        .unwrap();
    assert!(
        api.snapshot(&bob.access_token)
            .await
            .unwrap()
            .records
            .is_empty()
    );
    let bob_refresh = bob.refresh_token.as_deref().unwrap();
    api.password_revoke(bob_refresh).await.unwrap();
    assert!(api.snapshot(&bob.access_token).await.is_err());

    let refresh = alice.refresh_token.as_deref().unwrap();
    let renewed = api.password_refresh(refresh).await.unwrap();
    assert_eq!(renewed.subject, alice.subject);
    assert_eq!(
        api.snapshot(&renewed.access_token)
            .await
            .unwrap()
            .records
            .len(),
        1
    );
    let next = renewed.refresh_token.as_deref().unwrap();
    assert_ne!(refresh, next);
    assert!(api.snapshot(&alice.access_token).await.is_err());
    let refresh = next;
    let id = created["id"].as_str().unwrap();
    let reset = client
        .put(format!("{users}/{id}/password"))
        .bearer_auth(admin_key)
        .json(&json!({"password": "fixture-reset-password"}))
        .send()
        .await
        .unwrap();
    assert_eq!(reset.status(), StatusCode::NO_CONTENT);
    assert!(api.snapshot(&renewed.access_token).await.is_err());
    assert!(api.password_refresh(refresh).await.is_err());
    let alice = api
        .password_sign_in("alice".into(), "fixture-reset-password")
        .await
        .unwrap();
    assert_eq!(
        api.snapshot(&alice.access_token)
            .await
            .unwrap()
            .records
            .len(),
        1
    );
    let disabled_route = format!("{users}/{id}/disabled");
    client
        .put(&disabled_route)
        .bearer_auth(admin_key)
        .json(&json!({"disabled": true}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        api.snapshot(&alice.access_token)
            .await
            .unwrap_err()
            .is_unauthorized()
    );
    assert!(
        api.password_refresh(alice.refresh_token.as_deref().unwrap())
            .await
            .err()
            .unwrap()
            .is_unauthorized()
    );
    assert!(
        api.password_sign_in("alice".into(), "fixture-reset-password")
            .await
            .err()
            .unwrap()
            .is_unauthorized()
    );
    client
        .put(&disabled_route)
        .bearer_auth(admin_key)
        .json(&json!({"disabled": false}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        api.password_sign_in("alice".into(), "fixture-reset-password")
            .await
            .is_ok()
    );
    handle.shutdown();
}

#[tokio::test]
pub(super) async fn verifier_refreshes_a_rotated_signing_key_and_ignores_encryption_keys() {
    let rsa = PrivateKey::new(&mut rand::rng(), 2048).unwrap();
    let key = EncodingKey::from_rsa_der(rsa.to_pkcs1_der().unwrap().as_bytes());
    let mut initial = Jwk::from_encoding_key(&key, Algorithm::RS256).unwrap();
    initial.common.key_id = Some(KEY_ID.into());
    let keys = Arc::new(tokio::sync::RwLock::new(JwkSet {
        keys: vec![initial],
    }));
    let observed = keys.clone();
    let listener = StdListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("https://{}/jwks", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let router = Router::new().route(
        "/jwks",
        get(move || {
            let keys = observed.clone();
            async move { Json(keys.read().await.clone()) }
        }),
    );
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let root = reqwest::Certificate::from_der(cert.cert.der()).unwrap();
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    // Requiring this group makes JWKS retrieval fail if the production client loses hybrid KEX.
    provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768];
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
        )
        .unwrap();
    let (handle, server) =
        serve_tls(router, listener, RustlsConfig::from_config(Arc::new(tls))).await;
    let client = crate::identity::http_client()
        .no_proxy()
        .tls_certs_merge([root])
        .build()
        .unwrap();
    let auth = JwtVerifier::new(client, url, ISSUER, AUDIENCE)
        .await
        .unwrap();
    assert!(auth.verify(&token(&key, "alice", AUDIENCE)).await.is_some());

    let rsa = PrivateKey::new(&mut rand::rng(), 2048).unwrap();
    let rotated = EncodingKey::from_rsa_der(rsa.to_pkcs1_der().unwrap().as_bytes());
    let mut signing = Jwk::from_encoding_key(&rotated, Algorithm::RS256).unwrap();
    signing.common.key_id = Some("rotated-signing-key".into());
    let mut encryption = signing.clone();
    encryption.common.key_id = Some("encryption-key".into());
    encryption.common.public_key_use = Some(jsonwebtoken::jwk::PublicKeyUse::Encryption);
    keys.write().await.keys = vec![signing, encryption];

    let token = token_with_key_id(&rotated, "alice", AUDIENCE, "rotated-signing-key");
    assert!(auth.verify(&token).await.is_none());
    let (refreshed, verified) = tokio::join!(biased; auth.refresh(), auth.verify(&token));
    refreshed.unwrap();
    assert!(verified.is_some());
    let token = token_with_key_id(&rotated, "alice", AUDIENCE, "encryption-key");
    assert!(auth.verify(&token).await.is_none());
    handle.shutdown();
    server.await.unwrap();
}
