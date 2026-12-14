use super::*;

pub(super) const ISSUER: &str = "https://identity.example.test";
pub(super) const AUDIENCE: &str = "https://sync.example.test";
pub(super) const KEY_ID: &str = "test-signing-key";
const TEAM_CREDENTIAL_KEY: [u8; 32] = [17; 32];

pub(super) struct TestApi {
    pub(super) api: SyncApi,
    pub(super) key: EncodingKey,
    pub(super) jwks: reqwest::Url,
    pub(super) issuer: JoinHandle<()>,
    pub(super) listener: StdListener,
    pub(super) tls: RustlsConfig,
    pub(super) handle: Handle<SocketAddr>,
    pub(super) server: JoinHandle<()>,
}

impl TestApi {
    pub(super) async fn restart(&mut self, pool: PgPool) {
        self.restart_with_team_key(pool, TEAM_CREDENTIAL_KEY).await;
    }

    pub(super) async fn restart_with_team_key(&mut self, pool: PgPool, key: [u8; 32]) {
        self.handle.graceful_shutdown(Some(Duration::from_secs(1)));
        tokio::time::timeout(Duration::from_secs(5), &mut self.server)
            .await
            .expect("the previous server should stop")
            .unwrap();
        (self.handle, self.server) = serve(
            pool,
            self.jwks.clone(),
            self.listener.try_clone().unwrap(),
            self.tls.clone(),
            key,
            std::convert::identity,
        )
        .await;
    }
}

impl Drop for TestApi {
    fn drop(&mut self) {
        self.handle.shutdown();
        self.server.abort();
        self.issuer.abort();
    }
}

pub(super) async fn serve(
    pool: PgPool,
    jwks: reqwest::Url,
    listener: StdListener,
    tls: RustlsConfig,
    team_credential_key: [u8; 32],
    wrap: impl FnOnce(Router) -> Router,
) -> (Handle<SocketAddr>, JoinHandle<()>) {
    let auth = JwtVerifier::new(
        reqwest::Client::builder().no_proxy().build().unwrap(),
        jwks,
        ISSUER,
        AUDIENCE,
    )
    .await
    .unwrap();
    let password = PasswordAuth::new(pool.clone());
    let sync = SyncService::new(pool, CursorCodec::new(&[42; 32], Uuid::new_v4()).unwrap())
        .with_team_credential_key(&team_credential_key)
        .unwrap();
    let identity = crate::identity::Identity::with_verifier(
        auth,
        crate::identity::Settings {
            issuer: ISSUER.into(),
            api_audience: AUDIENCE.into(),
            client_id: "alumnus-desktop".into(),
            resource: Some(AUDIENCE.into()),
            ..Default::default()
        },
    );
    let router = wrap(router(
        Arc::new(AppState {
            sync,
            identity,
            password,
        }),
        None,
    ));
    serve_tls(router, listener, tls).await
}

pub(super) async fn serve_tls(
    router: Router,
    listener: StdListener,
    tls: RustlsConfig,
) -> (Handle<SocketAddr>, JoinHandle<()>) {
    let handle = Handle::new();
    let tls_server = axum_server::from_tcp_rustls(listener, tls)
        .unwrap()
        .handle(handle.clone());
    let task = tokio::spawn(async move {
        tls_server.serve(router.into_make_service()).await.unwrap();
    });
    assert!(handle.listening().await.is_some());
    (handle, task)
}

pub(super) async fn setup(pool: PgPool, wrap: impl FnOnce(Router) -> Router) -> TestApi {
    let rsa = PrivateKey::new(&mut rand::rng(), 2048).unwrap();
    let key = EncodingKey::from_rsa_der(rsa.to_pkcs1_der().unwrap().as_bytes());
    let mut public = Jwk::from_encoding_key(&key, Algorithm::RS256).unwrap();
    public.common.key_id = Some(KEY_ID.to_owned());
    let keys = JwkSet { keys: vec![public] };
    let provider = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let jwks: reqwest::Url = format!("http://{}/jwks", provider.local_addr().unwrap())
        .parse()
        .unwrap();
    let provider = tokio::spawn(async move {
        let router = Router::new().route(
            "/jwks",
            get(move || {
                let keys = keys.clone();
                async move { Json(keys) }
            }),
        );
        axum::serve(provider, router).await.unwrap();
    });
    let listener = StdListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let server_url = format!("https://{}", listener.local_addr().unwrap());
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_owned()]).unwrap();
    let root = reqwest::Certificate::from_der(cert.cert.der()).unwrap();
    let tls = RustlsConfig::from_pem(
        cert.cert.pem().into_bytes(),
        cert.signing_key.serialize_pem().into_bytes(),
    )
    .await
    .unwrap();
    let (handle, server) = serve(
        pool,
        jwks.clone(),
        listener.try_clone().unwrap(),
        tls.clone(),
        TEAM_CREDENTIAL_KEY,
        wrap,
    )
    .await;
    TestApi {
        api: SyncApi::with_test_root(&server_url, root).unwrap(),
        key,
        jwks,
        issuer: provider,
        listener,
        tls,
        handle,
        server,
    }
}

pub(super) fn token(key: &EncodingKey, subject: &str, aud: &str) -> String {
    token_with_key_id(key, subject, aud, KEY_ID)
}

pub(super) fn token_with_key_id(key: &EncodingKey, subject: &str, aud: &str, kid: &str) -> String {
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some(kid.to_owned());
    encode(
        &header,
        &json!({
            "iss": ISSUER, "sub": subject, "aud": aud, "exp": get_current_timestamp() + 600,
        }),
        key,
    )
    .unwrap()
}

pub(super) fn record(id: Uuid, name: &str) -> Document {
    Document::Group {
        id,
        name: name.into(),
        parent_id: None,
        settings: Default::default(),
    }
}

pub(super) fn protected_replica(store: Store, api: SyncApi, account: Account) -> Replica {
    let scope = format!("fixture-{}", account.subject);
    let replica = Replica::new(store, api, account);
    let keyring = PrivateVault::personal(scope.clone(), Arc::new(replica.credentials()))
        .with_ephemeral_keyring_key(Some([42; 32]));
    replica.with_private_vault(scope, keyring)
}
