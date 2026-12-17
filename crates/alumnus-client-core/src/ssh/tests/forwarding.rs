use std::net::{Ipv4Addr, SocketAddr};

use alumnus_sync_protocol::{Forwarding, ForwardingEndpoint, ForwardingMode};

use super::*;

struct ForwardingServer {
    destination: u16,
    reverse: Option<JoinHandle<()>>,
}

impl Drop for ForwardingServer {
    fn drop(&mut self) {
        if let Some(task) = self.reverse.take() {
            task.abort();
        }
    }
}

impl server::Handler for ForwardingServer {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        _: &str,
        candidate: &str,
    ) -> Result<server::Auth, Self::Error> {
        Ok(if candidate == "test-password" {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<server::Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!((host, port), ("127.0.0.1", u32::from(self.destination)));
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, self.destination)).await?;
        reply.accept().await;
        tokio::spawn(async move {
            let _ = tokio::io::copy_bidirectional(&mut socket, &mut channel.into_stream()).await;
        });
        Ok(())
    }

    async fn tcpip_forward(
        &mut self,
        host: &str,
        port: &mut u32,
        session: &mut server::Session,
    ) -> Result<bool, Self::Error> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, *port as u16));
        assert_eq!(host, "127.0.0.1");
        let listener = TcpListener::bind(addr).await?;
        let session = session.handle();
        self.reverse = Some(tokio::spawn(async move {
            let (mut socket, peer) = listener.accept().await.unwrap();
            let channel = session
                .channel_open_forwarded_tcpip(
                    addr.ip().to_string(),
                    addr.port().into(),
                    peer.ip().to_string(),
                    peer.port().into(),
                )
                .await
                .unwrap();
            let _ = tokio::io::copy_bidirectional(&mut socket, &mut channel.into_stream()).await;
        }));
        Ok(true)
    }
}

#[tokio::test]
async fn local_remote_and_dynamic_forward_actual_tcp_streams() {
    for mode in ForwardingMode::ALL {
        time::timeout(Duration::from_secs(12), exchange(mode))
            .await
            .unwrap();
    }
}

async fn exchange(mode: ForwardingMode) {
    let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let target_port = target.local_addr().unwrap().port();
    let ssh = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let ssh_port = ssh.local_addr().unwrap().port();
    let echo = tokio::spawn(async move {
        let (mut socket, _) = target.accept().await.unwrap();
        let mut payload = [0; 12];
        socket.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"through SSH!");
        socket.write_all(b"reply").await.unwrap();
    });
    let requested = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let listen = requested.local_addr().unwrap();
    drop(requested);
    let fixture = tokio::spawn(async move {
        let (stream, _) = ssh.accept().await.unwrap();
        let config = server::Config {
            keys: vec![PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap()],
            methods: [MethodKind::Password].as_slice().into(),
            ..Default::default()
        };
        let _ = server::run_stream(
            Arc::new(config),
            stream,
            ForwardingServer {
                destination: target_port,
                reverse: None,
            },
        )
        .await
        .unwrap()
        .await;
    });
    let store = Store::connect(SqliteConnectOptions::new().in_memory(true))
        .await
        .unwrap();
    let sessions = Sessions::default();
    let (_input, mut events, guard) = sessions.spawn_route_with_pty(
        store,
        vec![],
        Target {
            host: "127.0.0.1".into(),
            port: ssh_port,
            username: "tester".into(),
        },
        PtyOptions {
            size: SIZE,
            backspace: BackspaceMode::default(),
            terminal_type: TerminalType::default(),
            agent_forwarding_id: None,
            environment: vec![],
            mosh: None,
            sftp: false,
            key_export: None,
            probe: false,
            automation: None,
            forwarding: Some(Forwarding {
                mode,
                listen,
                destination: (mode != ForwardingMode::Dynamic).then(|| ForwardingEndpoint {
                    host: "127.0.0.1".into(),
                    port: target_port,
                }),
            }),
        },
    );
    loop {
        match next(&mut events).await {
            Event::ConfirmHost { answer, .. } => answer.send(true).unwrap(),
            Event::Authenticate { answer, .. } => {
                assert!(answer.send(password("test-password")).is_ok())
            }
            Event::ForwardingReady { .. } => break,
            Event::Closed(result) => panic!("{mode:?} closed before listening: {result:?}"),
            _ => {}
        }
    }
    let mut client = TcpStream::connect(listen).await.unwrap();
    if mode == ForwardingMode::Dynamic {
        client.write_all(&[5, 1, 0]).await.unwrap();
        let mut hello = [0; 2];
        client.read_exact(&mut hello).await.unwrap();
        assert_eq!(hello, [5, 0]);
        let mut connect = vec![5, 1, 0, 3, 9];
        connect.extend_from_slice(b"127.0.0.1");
        connect.extend_from_slice(&target_port.to_be_bytes());
        client.write_all(&connect).await.unwrap();
        let mut response = [0; 10];
        client.read_exact(&mut response).await.unwrap();
        assert_eq!(&response[..2], &[5, 0]);
    }
    client.write_all(b"through SSH!").await.unwrap();
    let mut response = [0; 5];
    client.read_exact(&mut response).await.unwrap();
    assert_eq!(&response, b"reply");
    drop(client);
    echo.await.unwrap();
    drop(guard);
    fixture.await.unwrap();
    assert!(TcpStream::connect(listen).await.is_err());
}
