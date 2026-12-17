use super::*;
use crate::ssh::key_export::{DEFAULT_SCRIPT, KeyExport};

struct ExportServer {
    status: u32,
    command: Option<oneshot::Sender<Vec<u8>>>,
}

impl server::Handler for ExportServer {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        _: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        assert_eq!(password, "test-password");
        Ok(server::Auth::Accept)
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

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        command: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let command_sender = self.command.take().expect("one command per export");
        command_sender.send(command.to_vec()).unwrap();
        session.channel_success(channel)?;
        if self.status != 0 {
            session.extended_data(channel, 1, b"Permission denied\n".to_vec())?;
        }
        session.exit_status_request(channel, self.status)?;
        session.close(channel)?;
        Ok(())
    }
}

#[tokio::test]
async fn export_reports_the_authenticated_destination_result() {
    for status in [0, 1] {
        let host_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
        let public_key = host_key.public_key().to_openssh().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (command, executed) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            server::run_stream(
                Arc::new(server::Config {
                    keys: vec![host_key],
                    methods: [MethodKind::Password].as_slice().into(),
                    ..Default::default()
                }),
                stream,
                ExportServer {
                    status,
                    command: Some(command),
                },
            )
            .await
            .unwrap()
            .await
        });
        let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let target = Target {
            host: "127.0.0.1".into(),
            port,
            username: "test-user".into(),
        };
        let (_commands, mut events, _cancel) = Sessions::default().spawn_route_with_pty(
            store,
            Vec::new(),
            target,
            PtyOptions {
                size: SIZE,
                backspace: BackspaceMode::default(),
                terminal_type: TerminalType::default(),
                agent_forwarding_id: None,
                environment: Vec::new(),
                mosh: None,
                sftp: false,
                forwarding: None,
                key_export: Some(KeyExport {
                    directory: "ssh keys/'special'".into(),
                    filename: "authorized_keys".into(),
                    public_key: public_key.clone(),
                    script: DEFAULT_SCRIPT.into(),
                }),
                probe: false,
                automation: None,
            },
        );
        let Event::ConfirmHost { key, answer } = next(&mut events).await else {
            panic!("expected host verification");
        };
        answer.send(true).unwrap();
        let Event::Authenticate { answer, .. } = next(&mut events).await else {
            panic!("expected password authentication");
        };
        assert!(answer.send(password("test-password")).is_ok());
        assert!(matches!(next(&mut events).await, Event::KeyExportStarted));
        let executed = String::from_utf8(executed.await.unwrap()).unwrap();
        assert!(executed.ends_with(&format!(
            " 'ssh keys/'\\''special'\\''' 'authorized_keys' '{public_key}'"
        )));
        if status == 0 {
            assert!(
                matches!(next(&mut events).await, Event::KeyExported { host_fingerprint } if host_fingerprint == key.fingerprint)
            );
            assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
        } else {
            assert!(
                matches!(next(&mut events).await, Event::Closed(Err(Error::KeyExport(message))) if message == "Permission denied")
            );
        }
        let _ = remote_end(server).await;
    }
}
