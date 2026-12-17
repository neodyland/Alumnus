use super::*;
use crate::ssh::key_export::{DEFAULT_SCRIPT, KeyExport};

#[derive(Clone, Copy)]
enum Destination {
    Unix(u32),
    WindowsUser,
    WindowsAdmin(bool),
}

struct ExportServer {
    destination: Destination,
    commands: mpsc::UnboundedSender<Vec<u8>>,
    input: Vec<u8>,
    probed: bool,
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
        session.channel_success(channel)?;
        let Destination::Unix(status) = self.destination else {
            assert_eq!(
                command,
                b"powershell.exe -NoLogo -NoProfile -NonInteractive -Command -"
            );
            return Ok(());
        };
        self.commands.send(command.to_vec()).unwrap();
        if status != 0 {
            session.extended_data(channel, 1, b"Permission denied\n".to_vec())?;
        }
        session.exit_status_request(channel, status)?;
        session.close(channel)?;
        Ok(())
    }

    async fn data(
        &mut self,
        _: ChannelId,
        data: &[u8],
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.input.extend_from_slice(data);
        Ok(())
    }

    async fn channel_eof(
        &mut self,
        channel: ChannelId,
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.commands.send(std::mem::take(&mut self.input)).unwrap();
        let output = if self.probed {
            "ALUMNUS_OK"
        } else if matches!(self.destination, Destination::WindowsAdmin(_)) {
            "ALUMNUS_ADMIN"
        } else {
            "ALUMNUS_USER"
        };
        self.probed = true;
        session.data(channel, output.as_bytes().to_vec())?;
        session.exit_status_request(channel, 0)?;
        session.close(channel)?;
        Ok(())
    }
}

#[tokio::test]
async fn export_reports_the_authenticated_destination_result() {
    use Destination::*;
    for destination in [
        Unix(0),
        Unix(1),
        WindowsUser,
        WindowsAdmin(false),
        WindowsAdmin(true),
    ] {
        let windows = !matches!(destination, Unix(_));
        let host_key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
        let public_key = host_key.public_key().to_openssh().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (commands, mut executed) = mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            server::run_stream(
                Arc::new(server::Config {
                    server_id: russh::SshId::Standard(if windows {
                        "SSH-2.0-OpenSSH_for_Windows_9.9".into()
                    } else {
                        TEST_IDENTIFICATION.into()
                    }),
                    keys: vec![host_key],
                    methods: [MethodKind::Password].as_slice().into(),
                    ..Default::default()
                }),
                stream,
                ExportServer {
                    destination,
                    commands,
                    input: Vec::new(),
                    probed: false,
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
                    directory: if windows {
                        ".ssh"
                    } else {
                        "ssh keys/'special'"
                    }
                    .into(),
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
        let first = String::from_utf8(executed.recv().await.unwrap()).unwrap();
        if windows {
            assert!(first.contains("WindowsIdentity"));
            assert!(!first.contains("authorized_keys"));
            if let WindowsAdmin(approve) = destination {
                let Event::ConfirmAdministratorKeyExport { answer } = next(&mut events).await
                else {
                    panic!("expected shared key confirmation");
                };
                assert!(executed.is_empty());
                answer.send(approve).unwrap();
                if !approve {
                    assert!(matches!(
                        next(&mut events).await,
                        Event::Closed(Err(Error::Cancelled))
                    ));
                    let _ = remote_end(server).await;
                    assert!(executed.is_empty());
                    continue;
                }
            }
        } else {
            assert!(first.ends_with(&format!(
                " 'ssh keys/'\\''special'\\''' 'authorized_keys' '{public_key}'"
            )));
        }
        if !matches!(destination, Unix(1)) {
            assert!(
                matches!(next(&mut events).await, Event::KeyExported { host_fingerprint } if host_fingerprint == key.fingerprint)
            );
            assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
            if windows {
                let script = String::from_utf8(executed.recv().await.unwrap()).unwrap();
                let shared = matches!(destination, WindowsAdmin(true));
                assert!(script.contains(&format!("$shared = ${shared}")));
            }
        } else {
            assert!(
                matches!(next(&mut events).await, Event::Closed(Err(Error::KeyExport(message))) if message == "Permission denied")
            );
        }
        let _ = remote_end(server).await;
    }
}
