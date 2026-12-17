use super::*;
use crate::ssh::probe::Outcome;

#[derive(Default)]
struct ProbeServer {
    requests: Arc<std::sync::Mutex<Vec<&'static str>>>,
}

impl ProbeServer {
    fn record(&self, request: &'static str) {
        self.requests.lock().unwrap().push(request);
    }
}

impl server::Handler for ProbeServer {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        _: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        Ok(if password == "test-password" {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.record("pty");
        session.channel_failure(channel)
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.record("shell");
        session.channel_failure(channel)
    }

    async fn env_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.record("env");
        session.channel_failure(channel)
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.record("exec");
        session.channel_success(channel)?;
        if command == b"run test" {
            session.data(channel, b"out".to_vec())?;
            session.extended_data(channel, 1, b"err".to_vec())?;
            session.exit_status_request(channel, 7)?;
            return session.close(channel);
        }
        session.data(channel, b"Alumnus-OS: Linux\nID=debian\n".to_vec())?;
        session.exit_status_request(channel, 0)?;
        session.close(channel)
    }
}

async fn probe_server(
    host_key: PrivateKey,
) -> (
    Target,
    Arc<std::sync::Mutex<Vec<&'static str>>>,
    JoinHandle<Result<(), russh::Error>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handler = ProbeServer::default();
    let requests = handler.requests.clone();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        server::run_stream(
            Arc::new(server::Config {
                keys: vec![host_key],
                methods: [MethodKind::Password].as_slice().into(),
                ..Default::default()
            }),
            stream,
            handler,
        )
        .await?
        .await
    });
    let target = Target {
        host: "127.0.0.1".into(),
        port,
        username: "test-user".into(),
    };
    (target, requests, server)
}

fn probe_options() -> PtyOptions {
    PtyOptions {
        size: SIZE,
        backspace: BackspaceMode::default(),
        terminal_type: TerminalType::default(),
        agent_forwarding_id: None,
        environment: Vec::new(),
        mosh: None,
        sftp: false,
        forwarding: None,
        key_export: None,
        probe: true,
        automation: None,
    }
}

async fn memory_store() -> Store {
    Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap()
}

fn random_key() -> PrivateKey {
    PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap()
}

#[tokio::test]
async fn a_probe_detects_the_platform_and_closes_without_a_terminal() {
    let (target, requests, server) = probe_server(random_key()).await;
    let store = memory_store().await;
    let (_commands, mut events, _cancel) = Sessions::default().spawn_route_with_pty(
        store.clone(),
        Vec::new(),
        target.clone(),
        probe_options(),
    );
    let Event::ConfirmHost { answer, .. } = next(&mut events).await else {
        panic!("expected host key verification");
    };
    answer.send(true).unwrap();
    let Event::Authenticate { answer, .. } = next(&mut events).await else {
        panic!("expected password authentication");
    };
    assert!(answer.send(password("test-password")).is_ok());
    assert!(matches!(
        next(&mut events).await,
        Event::Probed {
            platform: Some(RemotePlatform::Debian)
        }
    ));
    assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
    assert_eq!(
        store.remote_platform(&target.host, target.port),
        Some(RemotePlatform::Debian)
    );
    assert!(
        store
            .saved_host_key(&target.host, target.port)
            .await
            .unwrap()
            .is_some()
    );
    assert_remote_disconnected(remote_end(server).await);
    assert_eq!(*requests.lock().unwrap(), ["exec"]);
}

#[tokio::test]
async fn a_declined_new_host_key_needs_verification() {
    let (target, requests, server) = probe_server(random_key()).await;
    let store = memory_store().await;
    let (_commands, mut events, _cancel) = Sessions::default().spawn_route_with_pty(
        store.clone(),
        Vec::new(),
        target.clone(),
        probe_options(),
    );
    let Event::ConfirmHost { answer, .. } = next(&mut events).await else {
        panic!("expected host key verification");
    };
    answer.send(false).unwrap();
    let Event::Closed(Err(error)) = next(&mut events).await else {
        panic!("expected the probe to stop");
    };
    assert_eq!(Outcome::from_error(&error), Outcome::NeedsVerification);
    assert!(
        store
            .saved_host_key(&target.host, target.port)
            .await
            .unwrap()
            .is_none()
    );
    let _ = remote_end(server).await;
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_changed_host_key_is_never_offered_for_trust() {
    let (target, requests, server) = probe_server(random_key()).await;
    let store = memory_store().await;
    let saved = HostKey::from_public_key(random_key().public_key()).unwrap();
    store
        .trust_host_key(&target.host, target.port, &saved)
        .await
        .unwrap();
    let (_commands, mut events, _cancel) = Sessions::default().spawn_route_with_pty(
        store.clone(),
        Vec::new(),
        target.clone(),
        probe_options(),
    );
    let Event::Closed(Err(error)) = next(&mut events).await else {
        panic!("expected the changed key to stop the probe before any prompt");
    };
    assert!(matches!(error, Error::HostKeyChanged { .. }));
    assert_eq!(Outcome::from_error(&error), Outcome::NeedsVerification);
    assert_eq!(
        store
            .saved_host_key(&target.host, target.port)
            .await
            .unwrap()
            .map(|key| key.fingerprint),
        Some(saved.fingerprint)
    );
    let _ = remote_end(server).await;
    assert!(requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_refused_connection_is_unreachable() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let (_commands, mut events, _cancel) = Sessions::default().spawn_route_with_pty(
        memory_store().await,
        Vec::new(),
        Target {
            host: "127.0.0.1".into(),
            port,
            username: "test-user".into(),
        },
        probe_options(),
    );
    let Event::Closed(Err(error)) = next(&mut events).await else {
        panic!("expected the connection to fail");
    };
    assert_eq!(Outcome::from_error(&error), Outcome::Unreachable);
}

#[tokio::test]
async fn automation_exec_checks_host_and_authenticates_without_opening_a_shell() {
    let (target, requests, server) = probe_server(random_key()).await;
    let (_commands, mut events, _cancel) = Sessions::default().spawn_route_with_pty(
        memory_store().await,
        Vec::new(),
        target,
        PtyOptions {
            probe: false,
            automation: Some(automation::Operation::Exec("run test".into())),
            ..probe_options()
        },
    );
    let Event::ConfirmHost { answer, .. } = next(&mut events).await else {
        panic!()
    };
    answer.send(true).unwrap();
    let Event::Authenticate { answer, .. } = next(&mut events).await else {
        panic!()
    };
    assert!(answer.send(password("test-password")).is_ok());
    let Event::AutomationFinished {
        result:
            automation::Output::Exec {
                stdout,
                stderr,
                exit_code,
                truncated,
            },
        ..
    } = next(&mut events).await
    else {
        panic!()
    };
    assert_eq!(stdout, b"out");
    assert_eq!(stderr, b"err");
    assert_eq!(exit_code, Some(7));
    assert!(!truncated);
    assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
    assert_eq!(*requests.lock().unwrap(), ["exec"]);
    let _ = server.await;
}
