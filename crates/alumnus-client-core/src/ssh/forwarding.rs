use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use alumnus_sync_protocol::{Forwarding, ForwardingEndpoint, ForwardingMode};
use russh::{Channel, client};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _, copy_bidirectional},
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc},
    task::JoinSet,
    time,
};
use tokio_util::sync::CancellationToken;

use super::{Error, Event, HostVerifier, deliver};

const MAX_CONNECTIONS: usize = 64;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) struct RemoteForward {
    listen: SocketAddr,
    destination: ForwardingEndpoint,
    permits: Arc<Semaphore>,
    cancel: CancellationToken,
    authorized: AtomicBool,
}

impl RemoteForward {
    pub(super) fn new(config: &Forwarding, cancel: CancellationToken) -> Option<Self> {
        if config.mode != ForwardingMode::Remote {
            return None;
        }
        Some(Self {
            listen: config.listen,
            destination: config.destination.clone()?,
            permits: Arc::new(Semaphore::new(MAX_CONNECTIONS)),
            cancel,
            authorized: AtomicBool::new(false),
        })
    }

    pub(super) fn authorize(&self) {
        self.authorized.store(true, Ordering::Release);
    }

    pub(super) fn accept(
        &self,
        address: &str,
        port: u32,
        channel: Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
    ) {
        let ip = self.listen.ip();
        let address_matches = address
            .parse::<IpAddr>()
            .ok()
            .is_some_and(|address| ip.is_unspecified() || ip == address)
            || (ip.is_loopback() && address.eq_ignore_ascii_case("localhost"))
            || (ip.is_unspecified() && matches!(address, "" | "*"));
        if !self.authorized.load(Ordering::Acquire)
            || !address_matches
            || port != u32::from(self.listen.port())
            || self.cancel.is_cancelled()
        {
            return;
        }
        let Ok(permit) = self.permits.clone().try_acquire_owned() else {
            return;
        };
        let destination = self.destination.clone();
        let cancel = self.cancel.clone();
        tokio::spawn(async move {
            let _permit = permit;
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = async move {
                    let Ok(Ok(mut stream)) = time::timeout(CONNECT_TIMEOUT,
                        TcpStream::connect((destination.host.as_str(), destination.port)),
                    ).await else { return };
                    reply.accept().await;
                    let _ = copy_bidirectional(&mut stream, &mut channel.into_stream()).await;
                } => {}
            }
        });
    }
}

pub(super) async fn run(
    session: Arc<client::Handle<HostVerifier>>,
    config: Forwarding,
    host_fingerprint: String,
    events: &mpsc::Sender<Event>,
) -> Result<(), Error> {
    let listener = match config.mode {
        ForwardingMode::Remote => {
            time::timeout(
                CONNECT_TIMEOUT,
                session.tcpip_forward(
                    config.listen.ip().to_string(),
                    u32::from(config.listen.port()),
                ),
            )
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(Error::ForwardingRequest)?;
            None
        }
        ForwardingMode::Local | ForwardingMode::Dynamic => Some(
            TcpListener::bind(config.listen)
                .await
                .map_err(Error::ForwardingListen)?,
        ),
    };
    deliver(events, Event::ForwardingReady { host_fingerprint }).await?;
    let mut connections = JoinSet::new();
    let mut liveness = time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            _ = liveness.tick() => {
                if session.is_closed() {
                    return Err(russh::Error::Disconnect.into());
                }
            }
            _ = connections.join_next(), if !connections.is_empty() => {}
            result = async { listener.as_ref().expect("local forwarding listener").accept().await }, if listener.is_some() => {
                let (stream, peer) = result.map_err(Error::ForwardingListen)?;
                if connections.len() >= MAX_CONNECTIONS {
                    continue;
                }
                let session = session.clone();
                let destination = config.destination.clone();
                connections.spawn(async move {
                    if let Err(error) = forward_connection(&session, stream, peer, destination).await {
                        tracing::debug!(%error, "Forwarded TCP connection ended");
                    }
                });
            }
        }
    }
}

async fn forward_connection(
    session: &client::Handle<HostVerifier>,
    mut stream: TcpStream,
    peer: SocketAddr,
    destination: Option<ForwardingEndpoint>,
) -> io::Result<()> {
    let is_socks = destination.is_none();
    let destination = match destination {
        Some(destination) => destination,
        None => time::timeout(CONNECT_TIMEOUT, socks_address(&mut stream)).await??,
    };
    let channel = time::timeout(
        CONNECT_TIMEOUT,
        session.channel_open_direct_tcpip(
            destination.host,
            u32::from(destination.port),
            peer.ip().to_string(),
            u32::from(peer.port()),
        ),
    )
    .await;
    if is_socks {
        let code = match &channel {
            Ok(Ok(_)) => 0,
            Ok(Err(_)) => 5,
            Err(_) => 4,
        };
        socks_reply(&mut stream, code).await?;
    }
    let channel = channel?.map_err(io::Error::other)?;
    copy_bidirectional(&mut stream, &mut channel.into_stream()).await?;
    Ok(())
}

async fn socks_address(stream: &mut TcpStream) -> io::Result<ForwardingEndpoint> {
    let version = stream.read_u8().await?;
    if version != 5 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SOCKS5 is required",
        ));
    }
    let count = stream.read_u8().await?;
    let mut methods = vec![0; count as usize];
    stream.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        stream.write_all(&[5, 255]).await?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Unsupported SOCKS5 authentication",
        ));
    }
    stream.write_all(&[5, 0]).await?;
    let mut header = [0; 4];
    stream.read_exact(&mut header).await?;
    if header[0] != 5 || header[2] != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid SOCKS5 request",
        ));
    }
    if header[1] != 1 {
        socks_reply(stream, 7).await?;
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Only SOCKS5 CONNECT is supported",
        ));
    }
    let host = match header[3] {
        1 => {
            let mut address = [0; 4];
            stream.read_exact(&mut address).await?;
            Ipv4Addr::from(address).to_string()
        }
        3 => {
            let length = stream.read_u8().await?;
            let mut address = vec![0; length as usize];
            stream.read_exact(&mut address).await?;
            String::from_utf8(address).map_err(io::Error::other)?
        }
        4 => {
            let mut address = [0; 16];
            stream.read_exact(&mut address).await?;
            Ipv6Addr::from(address).to_string()
        }
        _ => {
            socks_reply(stream, 8).await?;
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unsupported SOCKS5 address",
            ));
        }
    };
    let destination = ForwardingEndpoint {
        host,
        port: stream.read_u16().await?,
    };
    if !destination.is_valid() {
        socks_reply(stream, 8).await?;
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid SOCKS5 address or port",
        ));
    }
    Ok(destination)
}

async fn socks_reply(stream: &mut TcpStream, code: u8) -> io::Result<()> {
    stream.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}
