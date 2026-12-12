use super::*;

pub(super) struct EchoServer {
    pub(super) accepted_client_key: Option<PublicKey>,
    pub(super) interactive_round: u8,
    pub(super) platform_probe: Option<ProbeFixture>,
    pub(super) terminal_type: TerminalType,
}

pub(super) struct ProbeFixture {
    pub(super) started: oneshot::Sender<()>,
    pub(super) reply: oneshot::Receiver<()>,
}

pub(super) const TEST_IDENTIFICATION: &str = "SSH-2.0-AlumnusTest";

impl server::Handler for EchoServer {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        if user == "test-user" && password == "test-password" {
            Ok(server::Auth::Accept)
        } else {
            Ok(server::Auth::Reject {
                proceed_with_methods: Some([MethodKind::Password].as_slice().into()),
                partial_success: false,
            })
        }
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<server::Auth, Self::Error> {
        match (user, self.accepted_client_key.as_ref()) {
            ("test-user", Some(expected)) if key.public_key.key_data() == expected.key_data() => {
                Ok(server::Auth::Reject {
                    proceed_with_methods: Some([MethodKind::KeyboardInteractive].as_slice().into()),
                    partial_success: true,
                })
            }
            _ => Ok(server::Auth::reject()),
        }
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        user: &str,
        _: &str,
        response: Option<server::Response<'a>>,
    ) -> Result<server::Auth, Self::Error> {
        if user != "test-user" || self.accepted_client_key.is_none() {
            return Ok(server::Auth::reject());
        }
        let mut values = response.into_iter().flatten();
        match (self.interactive_round, values.next().as_deref()) {
            (0, None) => {
                self.interactive_round = 1;
                Ok(challenge("Account passcode"))
            }
            (1, Some(b"test-passcode")) => {
                self.interactive_round = 2;
                Ok(challenge("One-time code"))
            }
            (2, Some(b"012345")) => Ok(server::Auth::Accept),
            _ => Ok(server::Auth::reject()),
        }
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

    async fn env_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        value: &str,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        match (name, value) {
            ("COLORTERM", _) => {
                session.data(channel, value.as_bytes().to_vec())?;
                session.channel_failure(channel)
            }
            ("APP_ENV", "fixture with spaces ") => session.channel_success(channel),
            ("DENIED_ENV", "") => session.channel_failure(channel),
            _ => panic!("unexpected environment request"),
        }
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!((term, cols, rows), (self.terminal_type.as_str(), 80, 24));
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let Some(probe) = self.platform_probe.take() else {
            session.channel_failure(channel)?;
            return Ok(());
        };
        let _ = probe.started.send(());
        session.channel_success(channel)?;
        let handle = session.handle();
        tokio::spawn(async move {
            if probe.reply.await.is_ok() {
                let _ = handle
                    .data(channel, b"Alumnus-OS: Linux\nID=debian\n".to_vec())
                    .await;
                let _ = handle.exit_status_request(channel, 0).await;
                let _ = handle.close(channel).await;
            }
        });
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.data(channel, data.to_vec())?;
        Ok(())
    }
}

pub(super) fn challenge(prompt: &'static str) -> server::Auth {
    server::Auth::Partial {
        name: "Test authentication".into(),
        instructions: "".into(),
        prompts: Cow::Owned(vec![(prompt.into(), false)]),
    }
}

pub(super) async fn start_server(
    accepted_client_key: Option<PublicKey>,
) -> (Target, JoinHandle<Result<(), russh::Error>>) {
    start_configured_server(
        accepted_client_key,
        None,
        TerminalType::default(),
        TEST_IDENTIFICATION,
        Preferred::DEFAULT,
    )
    .await
}

pub(super) async fn start_configured_server(
    accepted_client_key: Option<PublicKey>,
    platform_probe: Option<ProbeFixture>,
    terminal_type: TerminalType,
    identification: &'static str,
    preferred: Preferred,
) -> (Target, JoinHandle<Result<(), russh::Error>>) {
    let socket = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = socket.local_addr().unwrap().port();
    let methods: &[_] = if accepted_client_key.is_some() {
        &[MethodKind::PublicKey, MethodKind::KeyboardInteractive]
    } else {
        &[MethodKind::Password]
    };
    let config = server::Config {
        server_id: russh::SshId::Standard(identification.into()),
        preferred,
        methods: methods.into(),
        keys: vec![PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap()],
        ..Default::default()
    };
    let server = tokio::spawn(async move {
        let (stream, _) = socket.accept().await?;
        let handler = EchoServer {
            accepted_client_key,
            interactive_round: 0,
            platform_probe,
            terminal_type,
        };
        server::run_stream(Arc::new(config), stream, handler)
            .await?
            .await
    });
    (
        Target {
            host: "127.0.0.1".into(),
            port,
            username: "test-user".into(),
        },
        server,
    )
}

pub(super) async fn remote_end(
    server: JoinHandle<Result<(), russh::Error>>,
) -> Result<(), russh::Error> {
    time::timeout(Duration::from_secs(3), server)
        .await
        .expect("the SSH server did not observe a closed connection")
        .expect("the SSH server task failed")
}

pub(super) fn assert_remote_disconnected(result: Result<(), russh::Error>) {
    assert!(
        matches!(result, Ok(()) | Err(russh::Error::Disconnect))
            || matches!(&result, Err(russh::Error::IO(error))
                if matches!(error.kind(), std::io::ErrorKind::ConnectionAborted | std::io::ErrorKind::ConnectionReset)),
        "{result:?}"
    );
}

pub(super) async fn next(events: &mut mpsc::Receiver<Event>) -> Event {
    time::timeout(Duration::from_secs(10), async {
        while let Some(event) = events.recv().await {
            if !matches!(event, Event::ResolvingAddress | Event::OpeningTransport) {
                return event;
            }
        }
        panic!("SSH event channel closed");
    })
    .await
    .expect("timed out waiting for an SSH event")
}

pub(super) fn password(value: &str) -> Authentication {
    Authentication::Password {
        password: Zeroizing::new(value.to_owned()),
        host_fingerprint: None,
    }
}

pub(super) const SIZE: TerminalSize = TerminalSize {
    columns: 80,
    rows: 24,
    width: 0,
    height: 0,
};
