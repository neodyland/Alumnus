use super::*;

#[derive(Clone, Default)]
pub struct Sessions {
    pub(super) shutdown: CancellationToken,
    pub(super) tasks: TaskTracker,
}

pub struct RouteHop {
    pub target: Target,
    pub proxy: Option<proxy::Proxy>,
    pub legacy_rsa_host_key: Option<compatibility::LegacyRsaHostKey>,
}

impl Sessions {
    pub fn spawn(
        &self,
        store: Store,
        target: Target,
        size: TerminalSize,
        backspace: BackspaceMode,
    ) -> (mpsc::Sender<Command>, mpsc::Receiver<Event>, DropGuard) {
        self.spawn_route(store, Vec::new(), target, size, backspace)
    }

    pub fn spawn_route(
        &self,
        store: Store,
        jumps: Vec<Target>,
        target: Target,
        size: TerminalSize,
        backspace: BackspaceMode,
    ) -> (mpsc::Sender<Command>, mpsc::Receiver<Event>, DropGuard) {
        self.spawn_route_with_pty(
            store,
            jumps,
            target,
            PtyOptions {
                size,
                backspace,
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
        )
    }

    pub fn spawn_route_with_pty(
        &self,
        store: Store,
        jumps: Vec<Target>,
        target: Target,
        pty: PtyOptions,
    ) -> (mpsc::Sender<Command>, mpsc::Receiver<Event>, DropGuard) {
        self.spawn_route_with_proxy(store, jumps, target, pty, None)
    }

    pub fn spawn_route_with_proxy(
        &self,
        store: Store,
        mut jumps: Vec<Target>,
        target: Target,
        pty: PtyOptions,
        mut proxy: Option<proxy::Proxy>,
    ) -> (mpsc::Sender<Command>, mpsc::Receiver<Event>, DropGuard) {
        jumps.push(target);
        let route = jumps
            .into_iter()
            .map(|target| RouteHop {
                target,
                proxy: proxy.take(),
                legacy_rsa_host_key: None,
            })
            .collect();
        self.spawn_hops(store, route, pty)
    }

    pub fn spawn_hops(
        &self,
        store: Store,
        route: Vec<RouteHop>,
        pty: PtyOptions,
    ) -> (mpsc::Sender<Command>, mpsc::Receiver<Event>, DropGuard) {
        let (commands, input) = mpsc::channel(64);
        let (events, output) = mpsc::channel(64);
        let shutdown = self.shutdown.clone();
        let cancel = shutdown.child_token();
        let guard = cancel.clone().drop_guard();
        self.tasks.spawn(async move {
            let mut endpoints = HashSet::new();
            let result = if validate_environment(&pty.environment).is_err() {
                Err(Error::InvalidEnvironment)
            } else if route.is_empty()
                || route.len() > MAX_JUMP_HOSTS + 1
                || route.iter().any(|hop| {
                    !endpoints.insert((
                        crate::store::canonical_host(&hop.target.host),
                        hop.target.port,
                    ))
                })
            {
                Err(Error::MissingJumpHost)
            } else {
                run(store, route, pty, input, &events, &cancel).await
            };
            cancel.cancel();
            tokio::select! {
                _ = events.send(Event::Closed(result)) => {},
                _ = shutdown.cancelled() => {},
            }
        });
        (commands, output, guard)
    }

    pub async fn shutdown(&self) {
        self.shutdown.cancel();
        self.tasks.close();
        self.tasks.wait().await;
    }
}

pub(super) struct HostVerifier {
    pub(super) store: Store,
    pub(super) target: Arc<Target>,
    pub(super) accepted_key: Arc<OnceLock<(HostKey, bool)>>,
    pub(super) events: mpsc::Sender<Event>,
    pub(super) cancel: CancellationToken,
    pub(super) disconnected: CancellationToken,
    pub(super) agent_forwarder: Option<Arc<OnceLock<agent_forwarding::Forwarder>>>,
    pub(super) remote_forward: Option<Arc<forwarding::RemoteForward>>,
}

pub(super) struct CloseTransport(Option<std::net::TcpStream>);

impl Drop for CloseTransport {
    fn drop(&mut self) {
        // russh owns the session's socket before the SSH handshake returns its handle.
        if let Some(stream) = &self.0 {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

impl client::Handler for HostVerifier {
    type Error = Error;

    async fn disconnected(&mut self, reason: DisconnectReason<Self::Error>) -> Result<(), Error> {
        self.disconnected.cancel();
        match reason {
            DisconnectReason::ReceivedDisconnect(_) => Ok(()),
            DisconnectReason::Error(error) => Err(error),
        }
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        channel: Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Error> {
        if let Some(forwarder) = self.agent_forwarder.as_ref().and_then(|state| state.get()) {
            forwarder.accept(channel, reply);
        }
        // A reply dropped before forwarding is authorized rejects the remote channel.
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<client::Msg>,
        connected_address: &str,
        connected_port: u32,
        _: &str,
        _: u32,
        reply: client::ChannelOpenHandle,
        _: &mut client::Session,
    ) -> Result<(), Error> {
        if let Some(forward) = &self.remote_forward {
            forward.accept(connected_address, connected_port, channel, reply);
        }
        Ok(())
    }

    async fn check_server_key(
        &mut self,
        server_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let presented =
            HostKey::from_public_key(&server_key.public_key()).map_err(keys::Error::from)?;
        let first_use = match self
            .store
            .check_host_key(&self.target.host, self.target.port, &presented)
            .await?
        {
            HostTrust::Changed { saved } => {
                return Err(Error::HostKeyChanged {
                    saved: Box::new(saved),
                    presented: Box::new(presented),
                });
            }
            HostTrust::Trusted => false,
            HostTrust::Unknown => {
                let (answer, decision) = oneshot::channel();
                deliver(
                    &self.events,
                    Event::ConfirmHost {
                        key: presented.clone(),
                        answer,
                    },
                )
                .await?;
                let accepted = tokio::select! {
                    decision = decision => decision.map_err(|_| Error::Cancelled)?,
                    _ = self.cancel.cancelled() => return Err(Error::Cancelled),
                };
                if !accepted {
                    return Err(Error::HostKeyDeclined);
                }
                true
            }
        };
        let _ = self.accepted_key.set((presented, first_use));
        Ok(true)
    }
}

pub(super) async fn run(
    store: Store,
    route: Vec<RouteHop>,
    pty: PtyOptions,
    mut commands: mpsc::Receiver<Command>,
    events: &mpsc::Sender<Event>,
    cancel: &CancellationToken,
) -> Result<Option<u32>, Error> {
    let stop = async {
        tokio::select! {
            _ = cancel.cancelled() => {},
            _ = events.closed() => {},
        }
    };
    let mut transport = CloseTransport(None);
    let mut sessions: Vec<client::Handle<HostVerifier>> = Vec::with_capacity(route.len());
    let mut forwarding_session = None;
    let last = route.len() - 1;
    let mosh = pty.mosh;
    let agent_forwarder = Arc::new(OnceLock::new());
    let forward_cancel = cancel.child_token();
    let remote_forward = pty
        .forwarding
        .as_ref()
        .and_then(|config| forwarding::RemoteForward::new(config, forward_cancel.clone()))
        .map(Arc::new);
    let shell = async {
        let preferences = store
            .appearance()
            .await
            .map_err(Error::LoadPreferences)?
            .terminal;
        let mut destination = None;
        let mut direct_address = None;
        for (index, hop) in route.into_iter().enumerate() {
            if last != 0 {
                deliver(events, Event::HopStarted(index)).await?;
            }
            let RouteHop {
                target,
                proxy,
                legacy_rsa_host_key,
            } = hop;
            let allow_legacy_rsa = match legacy_rsa_host_key {
                Some(preference) if preference.matches_target(&target) => preference
                    .is_allowed(&store)
                    .await
                    .map_err(Error::LoadPreferences)?,
                _ => false,
            };
            let config = Arc::new(transport_config(&preferences, allow_legacy_rsa));
            let target = Arc::new(target);
            if let Some(proxy) = &proxy {
                proxy.validate(&target)?;
                deliver(events, Event::OpeningProxy(proxy.settings.address())).await?;
            }
            let accepted_key = Arc::new(OnceLock::new());
            let hint = platform::PlatformHint::default();
            let disconnected = CancellationToken::new();
            let verifier = HostVerifier {
                store: store.clone(),
                target: target.clone(),
                accepted_key: accepted_key.clone(),
                events: events.clone(),
                cancel: cancel.clone(),
                disconnected: disconnected.clone(),
                agent_forwarder: (index == last).then(|| agent_forwarder.clone()),
                remote_forward: (index == last).then(|| remote_forward.clone()).flatten(),
            };
            let session = if let Some(parent) = sessions.last() {
                let (host, port) = match &proxy {
                    Some(proxy) => (
                        alumnus_sync_protocol::unbracket_host(&proxy.settings.host),
                        proxy.settings.port,
                    ),
                    None => {
                        deliver(events, Event::OpeningTransport).await?;
                        (target.host.as_str(), target.port)
                    }
                };
                let channel = time::timeout(
                    Duration::from_secs(15),
                    parent.channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0),
                )
                .await
                .map_err(|_| Error::Timeout)??;
                let stream = channel.into_stream();
                handshake_through_proxy(
                    proxy.as_ref(),
                    &target,
                    stream,
                    config,
                    verifier,
                    hint.clone(),
                )
                .await?
            } else {
                let stream = if let Some(proxy) = &proxy {
                    time::timeout(Duration::from_secs(15), proxy.socket())
                        .await
                        .map_err(|_| proxy::Error::Timeout)??
                } else {
                    let stream =
                        time::timeout(Duration::from_secs(15), open_socket(&target, events))
                            .await
                            .map_err(|_| Error::Timeout)??;
                    if last == 0 && mosh.is_some() {
                        direct_address = Some(stream.peer_addr()?);
                    }
                    stream
                };
                let stream = stream.into_std()?;
                transport.0 = Some(stream.try_clone()?);
                let session = handshake_through_proxy(
                    proxy.as_ref(),
                    &target,
                    TcpStream::from_std(stream)?,
                    config,
                    verifier,
                    hint.clone(),
                )
                .await?;
                // Once the handle exists, the ordered SSH shutdown below owns the socket.
                transport.0.take();
                session
            };
            sessions.push(session);
            let session = sessions
                .last_mut()
                .expect("the completed SSH handshake has a session");
            let (host_key, first_use) = accepted_key.get().ok_or(Error::MissingHostKey)?;
            verify_target(&store, &target, host_key, *first_use).await?;
            tokio::select! {
                result = authenticate(session, &target.username, host_key, events) => result?,
                _ = disconnected.cancelled() => return Err(russh::Error::Disconnect.into()),
            }
            if index != last {
                deliver(events, Event::HopAuthenticated(host_key.clone())).await?;
            } else {
                destination = Some((
                    target,
                    hint.get().copied().flatten(),
                    host_key.fingerprint.clone(),
                ));
            }
        }
        let (target, hint, host_fingerprint) =
            destination.expect("the route includes the destination");
        if let Some(config) = pty.forwarding {
            config.validate().map_err(|_| Error::InvalidForwarding)?;
            let session = Arc::new(sessions.pop().expect("the route includes the destination"));
            forwarding_session = Some(session.clone());
            if let Some(remote) = &remote_forward {
                remote.authorize();
            }
            forwarding::run(session, config, host_fingerprint, events).await?;
            return Ok(mosh::Bootstrap::ShellExited(None));
        }
        let session = sessions.last().expect("the route includes the destination");
        if pty.probe {
            let platform = platform::detect(session).await.or(hint);
            if let Some(platform) = platform {
                store.remember_platform(&target.host, target.port, platform);
            }
            deliver(events, Event::Probed { platform }).await?;
            return Ok(mosh::Bootstrap::ShellExited(None));
        }
        if let Some(operation) = pty.automation {
            let channel = session.channel_open_session().await?;
            let result = automation::run(channel, operation, &host_fingerprint, events).await?;
            deliver(
                events,
                Event::AutomationFinished {
                    result,
                    host_fingerprint,
                },
            )
            .await?;
            return Ok(mosh::Bootstrap::ShellExited(None));
        }
        if let Some(export) = pty.key_export {
            let platform = hint.or_else(|| store.remote_platform(&target.host, target.port));
            deliver(events, Event::KeyExportStarted).await?;
            key_export::install(session, export, platform, events).await?;
            deliver(events, Event::KeyExported { host_fingerprint }).await?;
            return Ok(mosh::Bootstrap::ShellExited(None));
        }
        let mut channel = session.channel_open_session().await?;
        if pty.sftp {
            let connection = open_sftp(channel, host_fingerprint.clone(), events).await?;
            deliver(
                events,
                Event::SftpReady {
                    connection: Arc::new(connection),
                    host_fingerprint,
                },
            )
            .await?;
            if let Some(platform) = hint
                && store.remember_platform(&target.host, target.port, platform)
            {
                deliver(events, Event::PlatformDetected).await?;
            }
            while !session.is_closed() {
                time::sleep(Duration::from_millis(300)).await;
            }
            return Err(russh::Error::Disconnect.into());
        }
        let rejected_environment = time::timeout(
            Duration::from_secs(15),
            request_environment(&mut channel, pty.environment, preferences.colorterm, events),
        )
        .await
        .map_err(|_| Error::Timeout)??;
        if mosh.is_some() {
            deliver(events, Event::StartingMosh).await?;
            let endpoint = mosh::bootstrap(&mut channel, &target, direct_address).await?;
            if let Some(id) = pty.agent_forwarding_id {
                let enabled =
                    tokio::task::spawn_blocking(move || agent_forwarding::is_enabled(&id)).await?;
                match enabled {
                    Ok(true) => {
                        deliver(
                            events,
                            Event::AgentForwardingUnavailable(AgentForwardingIssue::Mosh),
                        )
                        .await?
                    }
                    Err(_) => {
                        deliver(
                            events,
                            Event::AgentForwardingUnavailable(AgentForwardingIssue::Preference),
                        )
                        .await?
                    }
                    Ok(false) => {}
                }
            }
            if let Some(platform) = hint
                && store.remember_platform(&target.host, target.port, platform)
            {
                deliver(events, Event::PlatformDetected).await?;
            }
            return Ok(mosh::Bootstrap::Ready {
                endpoint,
                host_fingerprint,
                rejected_environment,
            });
        }
        if let Some(id) = pty.agent_forwarding_id
            && let Some(issue) = agent_forwarding::request(
                id,
                session,
                &mut channel,
                &agent_forwarder,
                cancel,
                events,
            )
            .await?
        {
            deliver(events, Event::AgentForwardingUnavailable(issue)).await?;
        }
        let erase = [(Pty::VERASE, u32::from(pty.backspace.byte()))];
        let modes = if pty.backspace == BackspaceMode::Default {
            &[][..]
        } else {
            &erase[..]
        };
        channel
            .request_pty(
                true,
                pty.terminal_type.as_str(),
                pty.size.columns.max(1),
                pty.size.rows.max(1),
                pty.size.width,
                pty.size.height,
                modes,
            )
            .await?;
        channel_reply(&mut channel, events).await?;
        channel.request_shell(true).await?;
        channel_reply(&mut channel, events).await?;
        deliver(events, Event::Connected { host_fingerprint }).await?;
        if !rejected_environment.is_empty() {
            deliver(events, Event::EnvironmentRejected(rejected_environment)).await?;
        }
        let detect_platform = async {
            let platform = match hint {
                Some(platform) => Some(platform),
                None if preferences.detect_os
                    && store.remote_platform(&target.host, target.port).is_none() =>
                {
                    platform::detect(session).await
                }
                None => None,
            };
            if let Some(platform) = platform
                && store.remember_platform(&target.host, target.port, platform)
            {
                let _ = deliver(events, Event::PlatformDetected).await;
            }
        };
        let terminal = terminal_io(channel, &mut commands, events);
        tokio::pin!(terminal);
        tokio::select! {
            result = &mut terminal => result,
            () = detect_platform => terminal.await,
        }
        .map(mosh::Bootstrap::ShellExited)
    };
    let result = tokio::select! {
        result = shell => result,
        _ = stop => Ok(mosh::Bootstrap::ShellExited(None)),
    };
    forward_cancel.cancel();
    // Close nested streams before their parents so each SSH disconnect can reach its peer.
    let _ = time::timeout(Duration::from_secs(1), async {
        if let Some(session) = forwarding_session {
            let _ = session
                .disconnect(Disconnect::ByApplication, "", "en")
                .await;
            if let Ok(session) = Arc::try_unwrap(session) {
                let _ = session.await;
            }
        }
        for session in sessions.into_iter().rev() {
            let _ = session
                .disconnect(Disconnect::ByApplication, "", "en")
                .await;
            let _ = session.await;
        }
    })
    .await;
    match result? {
        mosh::Bootstrap::ShellExited(status) => Ok(status),
        mosh::Bootstrap::Ready {
            endpoint,
            host_fingerprint,
            rejected_environment,
        } => {
            if cancel.is_cancelled() || events.is_closed() {
                return Ok(None);
            }
            let launch = mosh.expect("the Mosh bootstrap requires a launcher");
            launch(mosh::ClientSession {
                endpoint,
                host_fingerprint,
                rejected_environment,
                size: pty.size,
                commands,
                events: events.clone(),
                cancel: cancel.clone(),
            })
            .await
        }
    }
}

pub(super) async fn open_socket(
    target: &Target,
    events: &mpsc::Sender<Event>,
) -> Result<TcpStream, Error> {
    deliver(events, Event::ResolvingAddress).await?;
    let addresses: Vec<_> = lookup_host((target.host.as_str(), target.port))
        .await
        .map_err(Error::AddressResolution)?
        .collect();
    if addresses.is_empty() {
        return Err(Error::AddressResolution(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "No addresses found",
        )));
    }
    deliver(events, Event::OpeningTransport).await?;
    Ok(TcpStream::connect(addresses.as_slice()).await?)
}

pub(super) fn transport_config(
    preferences: &TerminalPreferences,
    allow_legacy_rsa: bool,
) -> client::Config {
    let mut preferred = Preferred::DEFAULT;
    if !preferences.post_quantum_key_exchange {
        preferred
            .kex
            .to_mut()
            .retain(|algorithm| *algorithm != kex::MLKEM768X25519_SHA256);
    }
    let legacy_rsa = Algorithm::Rsa { hash: None };
    let keys = preferred.key.to_mut();
    keys.retain(|key| key != &legacy_rsa);
    if allow_legacy_rsa {
        keys.push(legacy_rsa);
    }
    client::Config {
        keepalive_interval: (preferences.keepalive_interval_secs != 0)
            .then(|| Duration::from_secs(u64::from(preferences.keepalive_interval_secs))),
        keepalive_max: 3,
        channel_buffer_size: 32,
        preferred,
        ..Default::default()
    }
}

pub(super) async fn handshake(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    config: Arc<client::Config>,
    verifier: HostVerifier,
    hint: platform::PlatformHint,
) -> Result<client::Handle<HostVerifier>, Error> {
    time::timeout(
        Duration::from_secs(180),
        client::connect_stream(
            config,
            platform::ObservedIdentification::new(stream, hint),
            verifier,
        ),
    )
    .await
    .map_err(|_| Error::Timeout)?
}

async fn handshake_through_proxy(
    proxy: Option<&proxy::Proxy>,
    target: &Target,
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    config: Arc<client::Config>,
    verifier: HostVerifier,
    hint: platform::PlatformHint,
) -> Result<client::Handle<HostVerifier>, Error> {
    if let Some(proxy) = proxy {
        let stream = time::timeout(Duration::from_secs(15), proxy.tunnel(target, stream))
            .await
            .map_err(|_| proxy::Error::Timeout)??;
        handshake(stream, config, verifier, hint).await
    } else {
        handshake(stream, config, verifier, hint).await
    }
}

pub(super) async fn verify_target(
    store: &Store,
    target: &Target,
    host_key: &HostKey,
    first_use: bool,
) -> Result<(), Error> {
    // Commit a first-use key only after the handshake proves possession and before sending credentials.
    let trust = if first_use {
        store
            .trust_host_key(&target.host, target.port, host_key)
            .await?
    } else {
        store
            .check_host_key(&target.host, target.port, host_key)
            .await?
    };
    match trust {
        HostTrust::Trusted => Ok(()),
        HostTrust::Unknown => Err(Error::HostKeyDeclined),
        HostTrust::Changed { saved } => Err(Error::HostKeyChanged {
            saved: Box::new(saved),
            presented: Box::new(host_key.clone()),
        }),
    }
}

pub(super) async fn channel_reply(
    channel: &mut Channel<client::Msg>,
    events: &mpsc::Sender<Event>,
) -> Result<(), Error> {
    if channel_request_accepted(channel, events).await? {
        Ok(())
    } else {
        Err(Error::TerminalRequestFailed)
    }
}

pub(super) async fn request_environment(
    channel: &mut Channel<client::Msg>,
    environment: Vec<EnvironmentVariable>,
    colorterm: ColorTerm,
    events: &mpsc::Sender<Event>,
) -> Result<Vec<String>, Error> {
    if let Some(value) = colorterm.as_str()
        && !environment
            .iter()
            .any(|variable| variable.name == "COLORTERM")
    {
        // Many servers restrict AcceptEnv. Only explicit host settings require a reply.
        channel.set_env(false, "COLORTERM", value).await?;
    }
    let mut names = Vec::with_capacity(environment.len());
    for EnvironmentVariable { name, value } in environment {
        channel.set_env(true, name.clone(), value).await?;
        names.push(name);
    }

    let mut rejected = Vec::new();
    for name in names {
        if !channel_request_accepted(channel, events).await? {
            rejected.push(name);
        }
    }
    Ok(rejected)
}

pub(super) async fn channel_request_accepted(
    channel: &mut Channel<client::Msg>,
    events: &mpsc::Sender<Event>,
) -> Result<bool, Error> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(true),
            Some(ChannelMsg::Failure) => return Ok(false),
            Some(ChannelMsg::Close) | None => {
                return Err(Error::TerminalRequestFailed);
            }
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                deliver(events, Event::Output(data.to_vec())).await?;
            }
            _ => {}
        }
    }
}

pub(super) async fn terminal_io(
    channel: Channel<client::Msg>,
    commands: &mut mpsc::Receiver<Command>,
    events: &mpsc::Sender<Event>,
) -> Result<Option<u32>, Error> {
    let (mut reader, writer) = channel.split();
    let input = async {
        while let Some(command) = commands.recv().await {
            match command {
                Command::Input(bytes) => writer.data_bytes(bytes).await?,
                Command::InputWithReceipt { bytes, written } => {
                    writer.data_bytes(bytes).await?;
                    let _ = written.send(());
                }
                Command::Resize(size) => {
                    writer
                        .window_change(
                            size.columns.max(1),
                            size.rows.max(1),
                            size.width,
                            size.height,
                        )
                        .await?
                }
            }
        }
        Ok(None)
    };
    let output = async {
        let mut status = None;
        while let Some(message) = reader.wait().await {
            match message {
                ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                    deliver(events, Event::Output(data.to_vec())).await?;
                }
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        Ok(status)
    };
    tokio::select! {
        result = input => result,
        result = output => result,
    }
}

pub(super) async fn deliver(events: &mpsc::Sender<Event>, event: Event) -> Result<(), Error> {
    events.send(event).await.map_err(|_| Error::Cancelled)
}

pub(super) async fn open_sftp(
    mut channel: Channel<client::Msg>,
    host_fingerprint: String,
    events: &mpsc::Sender<Event>,
) -> Result<sftp::Remote, Error> {
    time::timeout(Duration::from_secs(20), async {
        channel.request_subsystem(true, "sftp").await?;
        if !channel_request_accepted(&mut channel, events).await? {
            return Err(Error::SftpUnavailable);
        }
        sftp::Remote::connect(channel.into_stream(), host_fingerprint)
            .await
            .map_err(|_| Error::SftpUnavailable)
    })
    .await
    .map_err(|_| Error::Timeout)?
}
