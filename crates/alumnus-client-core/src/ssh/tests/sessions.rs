use super::*;

pub(super) struct JumpServer {
    pub(super) next_port: u16,
}

impl server::Handler for JumpServer {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        user: &str,
        password: &str,
    ) -> Result<server::Auth, Self::Error> {
        Ok(if (user, password) == ("jump-user", "jump-password") {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: russh::Channel<server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!((host, port), ("127.0.0.1", u32::from(self.next_port)));
        let mut socket = TcpStream::connect(("127.0.0.1", self.next_port)).await?;
        reply.accept().await;
        tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut socket).await;
        });
        Ok(())
    }
}

pub(super) async fn start_jump(next_port: u16) -> (Target, JoinHandle<Result<(), russh::Error>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let config = Arc::new(server::Config {
        methods: [MethodKind::Password].as_slice().into(),
        keys: vec![PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap()],
        ..Default::default()
    });
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await?;
        server::run_stream(config, stream, JumpServer { next_port })
            .await?
            .await
    });
    (
        Target {
            host: "127.0.0.1".into(),
            port,
            username: "jump-user".into(),
        },
        server,
    )
}

async fn start_http_proxy(target: &Target) -> (proxy::Proxy, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_port = listener.local_addr().unwrap().port();
    let destination = alumnus_sync_protocol::host_port(&target.host, target.port);
    let tunnel = tokio::spawn(async move {
        let (mut client, _) = listener.accept().await.unwrap();
        let expected = format!("CONNECT {destination} HTTP/1.1\r\nHost: {destination}\r\n\r\n");
        let mut request = vec![0; expected.len()];
        client.read_exact(&mut request).await.unwrap();
        assert_eq!(request, expected.as_bytes());
        let mut server = TcpStream::connect(destination).await.unwrap();
        client
            .write_all(b"HTTP/1.1 200 Connected\r\n\r\n")
            .await
            .unwrap();
        tokio::io::copy_bidirectional(&mut client, &mut server)
            .await
            .unwrap();
    });
    let proxy = proxy::Proxy {
        settings: alumnus_sync_protocol::ProxySettings {
            kind: alumnus_sync_protocol::ProxyKind::Http,
            host: "127.0.0.1".into(),
            port: proxy_port,
            requires_authentication: false,
        },
        credentials: None,
    };
    (proxy, tunnel)
}

#[tokio::test]
pub(super) async fn authenticates_each_jump_and_opens_a_shell_only_on_the_destination() {
    let (target, destination_server) = start_server(None).await;
    let (last_proxy, last_tunnel) = start_http_proxy(&target).await;
    let (inner, inner_server) = start_jump(last_proxy.settings.port).await;
    let (outer, outer_server) = start_jump(inner.port).await;
    let (first_proxy, first_tunnel) = start_http_proxy(&outer).await;
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let (commands, mut events, cancel) = Sessions::default().spawn_hops(
        store,
        vec![
            RouteHop {
                target: outer,
                proxy: Some(first_proxy),
                legacy_rsa_host_key: None,
            },
            RouteHop {
                target: inner,
                proxy: None,
                legacy_rsa_host_key: None,
            },
            RouteHop {
                target,
                proxy: Some(last_proxy),
                legacy_rsa_host_key: None,
            },
        ],
        PtyOptions {
            size: SIZE,
            backspace: BackspaceMode::Default,
            terminal_type: TerminalType::default(),
            agent_forwarding_id: None,
            mosh: None,
            sftp: false,
            forwarding: None,
            key_export: None,
            probe: false,
            automation: None,
            environment: vec![
                EnvironmentVariable {
                    name: "APP_ENV".into(),
                    value: "fixture with spaces ".into(),
                },
                EnvironmentVariable {
                    name: "DENIED_ENV".into(),
                    value: String::new(),
                },
            ],
        },
    );
    for (index, secret) in ["jump-password", "jump-password", "test-password"]
        .into_iter()
        .enumerate()
    {
        assert!(matches!(next(&mut events).await, Event::HopStarted(actual) if actual == index));
        if index == 0 || index == 2 {
            assert!(matches!(next(&mut events).await, Event::OpeningProxy(_)));
        }
        let Event::ConfirmHost { key, answer } = next(&mut events).await else {
            panic!("host key must be verified for hop {index}");
        };
        answer.send(true).unwrap();
        let Event::Authenticate {
            host_key, answer, ..
        } = next(&mut events).await
        else {
            panic!("expected independent authentication for hop {index}");
        };
        assert_eq!(key, host_key);
        assert!(answer.send(password(secret)).is_ok());
        if index < 2 {
            assert!(
                matches!(next(&mut events).await, Event::HopAuthenticated(authenticated) if key == authenticated)
            );
        }
    }
    assert!(matches!(next(&mut events).await, Event::Connected { .. }));
    assert!(matches!(
        next(&mut events).await,
        Event::EnvironmentRejected(names) if names == ["DENIED_ENV"]
    ));
    commands
        .send(Command::Input(b"through both jumps".to_vec()))
        .await
        .unwrap();
    assert!(
        matches!(next(&mut events).await, Event::Output(bytes) if bytes == b"through both jumps")
    );
    drop(cancel);
    assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
    first_tunnel.await.unwrap();
    last_tunnel.await.unwrap();
    for server in [destination_server, inner_server, outer_server] {
        assert_remote_disconnected(remote_end(server).await);
    }
}

#[tokio::test]
pub(super) async fn a_platform_probe_does_not_block_or_write_to_the_terminal() {
    let (started, observed) = oneshot::channel();
    let (reply, pending) = oneshot::channel();
    let (target, server) = start_configured_server(
        None,
        Some(ProbeFixture {
            started,
            reply: pending,
        }),
        TerminalType::default(),
        TEST_IDENTIFICATION,
        Preferred::DEFAULT,
    )
    .await;
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let (commands, mut events, cancel) =
        Sessions::default().spawn(store.clone(), target.clone(), SIZE, BackspaceMode::Default);
    let Event::ConfirmHost { answer, .. } = next(&mut events).await else {
        panic!("expected host key verification");
    };
    answer.send(true).unwrap();
    let Event::Authenticate { answer, .. } = next(&mut events).await else {
        panic!("expected password authentication");
    };
    assert!(answer.send(password("test-password")).is_ok());
    assert!(matches!(next(&mut events).await, Event::Connected { .. }));
    let (written, receipt) = oneshot::channel();
    commands
        .send(Command::InputWithReceipt {
            bytes: b"terminal input".to_vec(),
            written,
        })
        .await
        .unwrap();
    assert!(matches!(next(&mut events).await, Event::Output(data) if data == b"terminal input"));
    time::timeout(Duration::from_secs(2), receipt)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(store.remote_platform(&target.host, target.port), None);

    time::timeout(Duration::from_secs(2), observed)
        .await
        .unwrap()
        .unwrap();
    reply.send(()).unwrap();
    assert!(matches!(next(&mut events).await, Event::PlatformDetected));
    assert_eq!(
        store.remote_platform(&target.host, target.port),
        Some(RemotePlatform::Debian)
    );
    drop(cancel);
    assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
    let _ = remote_end(server).await;
}

#[tokio::test]
pub(super) async fn platform_probes_require_permission_and_an_unknown_platform() {
    for (enabled, cached, identification, expected) in [
        (false, None, TEST_IDENTIFICATION, None),
        (
            true,
            Some(RemotePlatform::FreeBsd),
            TEST_IDENTIFICATION,
            Some(RemotePlatform::FreeBsd),
        ),
        (
            true,
            None,
            "SSH-2.0-OpenSSH_9.9 Debian-test",
            Some(RemotePlatform::Debian),
        ),
        (
            false,
            None,
            "SSH-2.0-OpenSSH_for_Windows_9.9",
            Some(RemotePlatform::Windows),
        ),
    ] {
        let (started, observed) = oneshot::channel();
        let (_reply, pending) = oneshot::channel();
        let (target, server) = start_configured_server(
            None,
            Some(ProbeFixture {
                started,
                reply: pending,
            }),
            TerminalType::default(),
            identification,
            Preferred::DEFAULT,
        )
        .await;
        let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let mut preferences = store.appearance().await.unwrap();
        preferences.terminal.detect_os = enabled;
        store.set_appearance(&preferences).await.unwrap();
        if let Some(platform) = cached {
            assert!(store.remember_platform(&target.host, target.port, platform));
        }

        let (_commands, mut events, cancel) =
            Sessions::default().spawn(store.clone(), target.clone(), SIZE, BackspaceMode::Default);
        let Event::ConfirmHost { answer, .. } = next(&mut events).await else {
            panic!("expected host key verification");
        };
        answer.send(true).unwrap();
        let Event::Authenticate { answer, .. } = next(&mut events).await else {
            panic!("expected password authentication");
        };
        assert!(answer.send(password("test-password")).is_ok());
        assert!(matches!(next(&mut events).await, Event::Connected { .. }));
        if cached != expected {
            assert!(matches!(next(&mut events).await, Event::PlatformDetected));
        }
        assert!(
            time::timeout(Duration::from_millis(200), observed)
                .await
                .is_err()
        );
        assert_eq!(store.remote_platform(&target.host, target.port), expected);
        drop(cancel);
        assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
        let _ = remote_end(server).await;
    }
}

#[tokio::test]
pub(super) async fn requests_the_selected_terminal_type_and_respects_colorterm_overrides() {
    for (selected, explicit, expected) in [
        (ColorTerm::Disabled, None, None),
        (ColorTerm::TrueColor, None, Some("truecolor")),
        (ColorTerm::Bit24, None, Some("24bit")),
        (ColorTerm::TrueColor, Some("custom"), Some("custom")),
        (ColorTerm::Disabled, Some("24bit"), Some("24bit")),
    ] {
        let terminal_type = TerminalType::Vt100;
        let (target, server) = start_configured_server(
            None,
            None,
            terminal_type,
            TEST_IDENTIFICATION,
            Preferred::DEFAULT,
        )
        .await;
        let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
            .await
            .unwrap();
        let mut preferences = store.appearance().await.unwrap();
        preferences.terminal.colorterm = selected;
        store.set_appearance(&preferences).await.unwrap();
        let (_commands, mut events, cancel) = Sessions::default().spawn_route_with_pty(
            store,
            Vec::new(),
            target,
            PtyOptions {
                size: SIZE,
                backspace: BackspaceMode::Default,
                terminal_type,
                agent_forwarding_id: None,
                mosh: None,
                sftp: false,
                forwarding: None,
                key_export: None,
                probe: false,
                automation: None,
                environment: explicit
                    .into_iter()
                    .map(|value| EnvironmentVariable {
                        name: "COLORTERM".into(),
                        value: value.into(),
                    })
                    .collect(),
            },
        );
        let Event::ConfirmHost { answer, .. } = next(&mut events).await else {
            panic!("expected host key verification");
        };
        answer.send(true).unwrap();
        let Event::Authenticate { answer, .. } = next(&mut events).await else {
            panic!("expected password authentication");
        };
        assert!(answer.send(password("test-password")).is_ok());
        // The fixture echoes each COLORTERM request before rejecting it.
        if let Some(value) = expected {
            assert!(
                matches!(next(&mut events).await, Event::Output(bytes) if bytes == value.as_bytes())
            );
        }
        assert!(matches!(next(&mut events).await, Event::Connected { .. }));
        if explicit.is_some() {
            assert!(
                matches!(next(&mut events).await, Event::EnvironmentRejected(names) if names == ["COLORTERM"])
            );
        }
        drop(cancel);
        assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
        let _ = remote_end(server).await;
    }
}

#[tokio::test]
pub(super) async fn saved_key_exchange_preference_controls_negotiation() {
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    for (enabled, algorithm, can_negotiate) in [
        (true, kex::MLKEM768X25519_SHA256, true),
        (false, kex::MLKEM768X25519_SHA256, false),
        (true, kex::CURVE25519, true),
    ] {
        let mut preferences = store.appearance().await.unwrap();
        preferences.terminal.post_quantum_key_exchange = enabled;
        store.set_appearance(&preferences).await.unwrap();
        let preferred = Preferred {
            kex: Cow::Owned(vec![algorithm]),
            ..Preferred::DEFAULT
        };
        let (target, server) = start_configured_server(
            None,
            None,
            TerminalType::default(),
            TEST_IDENTIFICATION,
            preferred,
        )
        .await;
        let (_, mut events, cancel) =
            Sessions::default().spawn(store.clone(), target, SIZE, BackspaceMode::Default);
        let event = next(&mut events).await;
        if can_negotiate {
            assert!(matches!(event, Event::ConfirmHost { .. }));
            drop(cancel);
            drop(event);
        } else {
            assert!(matches!(
                event,
                Event::Closed(Err(Error::Ssh(russh::Error::NoCommonAlgo { .. })))
            ));
        }
        let _ = remote_end(server).await;
    }
}

#[tokio::test]
pub(super) async fn legacy_rsa_host_keys_require_permission_for_the_host_and_still_verify() {
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let socket = Arc::new(TcpListener::bind(("127.0.0.1", 0)).await.unwrap());
    let target = Target {
        host: "127.0.0.1".into(),
        port: socket.local_addr().unwrap().port(),
        username: "test-user".into(),
    };
    let algorithm = Algorithm::Rsa { hash: None };
    let config = Arc::new(server::Config {
        methods: [MethodKind::Password].as_slice().into(),
        keys: vec![PrivateKey::random(&mut rand::rng(), algorithm.clone()).unwrap()],
        preferred: Preferred {
            key: Cow::Owned(vec![algorithm]),
            ..Preferred::DEFAULT
        },
        ..Default::default()
    });
    let id = uuid::Uuid::new_v4();
    let preference = compatibility::LegacyRsaHostKey::new("local", id, &target, None);
    assert!(!preference.is_allowed(&store).await.unwrap());
    let other_endpoint = Target {
        port: target.port.saturating_sub(1),
        ..target.clone()
    };
    let other_preference = compatibility::LegacyRsaHostKey::new("local", id, &other_endpoint, None);

    for (enabled, setting, expected_to_connect) in [
        (false, preference.clone(), false),
        (true, other_preference, false),
        (true, preference.clone(), true),
        (false, preference.clone(), false),
    ] {
        setting.set_allowed(&store, enabled).await.unwrap();
        let socket = socket.clone();
        let config = config.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = socket.accept().await?;
            server::run_stream(
                config,
                stream,
                EchoServer {
                    accepted_client_key: None,
                    interactive_round: 0,
                    platform_probe: None,
                    terminal_type: TerminalType::default(),
                },
            )
            .await?
            .await
        });
        let (_, mut events, cancel) = Sessions::default().spawn_hops(
            store.clone(),
            vec![RouteHop {
                target: target.clone(),
                proxy: None,
                legacy_rsa_host_key: Some(setting),
            }],
            PtyOptions {
                size: SIZE,
                backspace: BackspaceMode::Default,
                terminal_type: TerminalType::default(),
                agent_forwarding_id: None,
                environment: Vec::new(),
                mosh: None,
                sftp: false,
                forwarding: None,
                key_export: None,
                probe: false,
                automation: None,
            },
        );
        if expected_to_connect {
            let Event::ConfirmHost { key, answer } = next(&mut events).await else {
                panic!("legacy host key must be verified before authentication");
            };
            assert_eq!(key.algorithm, "ssh-rsa");
            answer.send(true).unwrap();
            let Event::Authenticate { answer, .. } = next(&mut events).await else {
                panic!("verified legacy host key must allow authentication");
            };
            answer.send(password("test-password")).ok().unwrap();
            assert!(matches!(next(&mut events).await, Event::Connected { .. }));
        } else {
            assert!(matches!(
                next(&mut events).await,
                Event::Closed(Err(error)) if error.offers_legacy_rsa_host_key()
            ));
        }
        drop(cancel);
        let _ = remote_end(server).await;
    }
}

#[test]
pub(super) fn zero_disables_keepalives_and_positive_values_are_seconds() {
    let mut preferences = TerminalPreferences::default();
    assert_eq!(
        transport_config(&preferences, false).keepalive_interval,
        None
    );
    preferences.keepalive_interval_secs = 42;
    assert_eq!(
        transport_config(&preferences, false).keepalive_interval,
        Some(Duration::from_secs(42))
    );
}

#[tokio::test]
pub(super) async fn invalid_address_reports_resolution_failure_before_opening_transport() {
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let target = Target {
        host: "invalid\0address".into(),
        port: DEFAULT_PORT,
        username: "test-user".into(),
    };
    let (_input, mut events, _cancel) =
        Sessions::default().spawn(store, target, SIZE, BackspaceMode::Default);
    assert!(matches!(
        time::timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap(),
        Some(Event::ResolvingAddress),
    ));
    assert!(matches!(
        time::timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap(),
        Some(Event::Closed(Err(Error::AddressResolution(_)))),
    ));
}

#[tokio::test]
pub(super) async fn shutdown_closes_sessions_waiting_for_host_confirmation_and_password() {
    let ssh = Sessions::default();
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let (unverified, unverified_server) = start_server(None).await;
    let (verified, verified_server) = start_server(None).await;
    let unverified_port = unverified.port;
    let (_, mut unverified_events, _unverified_guard) =
        ssh.spawn(store.clone(), unverified, SIZE, BackspaceMode::Default);
    let (input, mut verified_events, _verified_guard) =
        ssh.spawn(store.clone(), verified, SIZE, BackspaceMode::Default);
    let Event::ConfirmHost {
        key,
        answer: confirm,
    } = next(&mut unverified_events).await
    else {
        panic!("expected a host key confirmation");
    };
    let Event::ConfirmHost { answer, .. } = next(&mut verified_events).await else {
        panic!("expected a host key confirmation");
    };
    answer.send(true).unwrap();
    let Event::Authenticate {
        answer: password, ..
    } = next(&mut verified_events).await
    else {
        panic!("expected a password prompt");
    };
    while input.try_send(Command::Resize(SIZE)).is_ok() {}

    time::timeout(Duration::from_secs(3), ssh.shutdown())
        .await
        .unwrap();
    let handshake = remote_end(unverified_server).await;
    assert!(
        matches!(&handshake, Ok(()) | Err(russh::Error::Disconnect))
            || matches!(&handshake, Err(russh::Error::IO(error)) if matches!(error.kind(), std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset)),
        "{handshake:?}"
    );
    let authenticated_transport = remote_end(verified_server).await;
    assert!(
        matches!(
            authenticated_transport,
            Ok(()) | Err(russh::Error::Disconnect)
        ),
        "{authenticated_transport:?}"
    );
    assert!(confirm.send(true).is_err());
    assert!(password.send(Authentication::KeyboardInteractive).is_err());
    assert_eq!(
        store
            .check_host_key("127.0.0.1", unverified_port, &key)
            .await
            .unwrap(),
        HostTrust::Unknown
    );
}

#[tokio::test]
pub(super) async fn cancelling_a_stalled_key_exchange_closes_the_socket() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let (started, waiting) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        stream.write_all(b"SSH-2.0-SSH-Test\r\n").await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut greeting = String::new();
        reader.read_line(&mut greeting).await.unwrap();
        assert!(greeting.starts_with("SSH-2.0-"));
        reader.read_u8().await.unwrap();
        started.send(()).unwrap();
        reader.read_to_end(&mut Vec::new()).await
    });
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let target = Target {
        host: address.ip().to_string(),
        port: address.port(),
        username: "test-user".into(),
    };
    let (_input, mut events, cancel) =
        Sessions::default().spawn(store, target, SIZE, BackspaceMode::Default);
    time::timeout(Duration::from_secs(3), waiting)
        .await
        .unwrap()
        .unwrap();
    drop(cancel);
    assert!(matches!(next(&mut events).await, Event::Closed(Ok(None))));
    let disconnected = time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
    assert!(
        disconnected.is_ok()
            || matches!(&disconnected, Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset),
        "{disconnected:?}"
    );
}
