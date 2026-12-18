use super::{Reply, Request, pty::Pty};
use aws_lc_rs::hmac;
use serde::{Deserialize, Serialize};
use std::{io, path::Path, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Semaphore, mpsc, oneshot},
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const LOCATOR: &str = "agents-bridge.json";
const MAX_REQUEST: usize = 256 * 1024;
const MAX_REPLY: usize = 8 * 1024 * 1024;
const HANDSHAKE: Duration = Duration::from_secs(5);
const DURATION: Duration = Duration::from_secs(300);

pub(crate) struct Incoming {
    pub request: Request,
    pub reply: oneshot::Sender<Reply>,
    pub cancelled: CancellationToken,
}

pub(crate) enum Message {
    Call(Incoming),
    Attach {
        owner: Uuid,
        client: String,
        closed: CancellationToken,
    },
    Terminal {
        owner: Uuid,
        action: Pty,
        reply: oneshot::Sender<Reply>,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Hello {
    Call(Request),
    Attach { client: String },
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    address: String,
    secret: [u8; 32],
}

pub(crate) struct Bridge {
    _locator: tempfile::TempPath,
    _lock: std::fs::File,
    _stop: tokio_util::sync::DropGuard,
    #[cfg(unix)]
    _directory: tempfile::TempDir,
}

impl Bridge {
    pub(crate) fn start(
        directory: &Path,
        handle: &tokio::runtime::Handle,
    ) -> io::Result<(Self, mpsc::Receiver<Message>)> {
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join("agents.lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        let _enter = handle.enter();
        #[cfg(unix)]
        let socket_dir = tempfile::Builder::new()
            .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .tempdir_in("/tmp")?;
        #[cfg(unix)]
        let address = socket_dir
            .path()
            .join("agents.sock")
            .to_string_lossy()
            .into_owned();
        #[cfg(windows)]
        let address = format!(r"\\.\pipe\alumnus-{}", Uuid::new_v4());
        let mut listener = Listener::new(&address)?;
        let mut secret = [0; 32];
        aws_lc_rs::rand::fill(&mut secret)
            .map_err(|_| io::Error::other("Random source unavailable"))?;
        let key = Arc::new(hmac::Key::new(hmac::HMAC_SHA256, &secret));
        let mut locator = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut locator, &Endpoint { address, secret })?;
        locator
            .into_temp_path()
            .persist(directory.join(LOCATOR))
            .map_err(io::Error::other)?;
        let (tx, rx) = mpsc::channel(16);
        let stop = CancellationToken::new();
        let guard = stop.clone().drop_guard();
        handle.spawn(async move {
            let capacity = Arc::new(Semaphore::new(16));
            loop {
                let Ok(socket) = (tokio::select! {
                    _ = stop.cancelled() => break,
                    result = listener.accept() => result,
                }) else {
                    break;
                };
                let Ok(permit) = capacity.clone().try_acquire_owned() else {
                    continue;
                };
                let tx = tx.clone();
                let key = key.clone();
                let stop = stop.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    tokio::select! {
                        _ = stop.cancelled() => {},
                        _ = serve(socket, &key, tx) => {},
                    }
                });
            }
        });
        Ok((
            Self {
                _lock: lock,
                _locator: tempfile::TempPath::try_from_path(directory.join(LOCATOR))?,
                _stop: guard,
                #[cfg(unix)]
                _directory: socket_dir,
            },
            rx,
        ))
    }
}

#[cfg(windows)]
struct Listener {
    name: String,
    pipe: tokio::net::windows::named_pipe::NamedPipeServer,
}

#[cfg(windows)]
impl Listener {
    fn new(name: &str) -> io::Result<Self> {
        let pipe = tokio::net::windows::named_pipe::ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(name)?;
        Ok(Self {
            name: name.to_owned(),
            pipe,
        })
    }

    async fn accept(&mut self) -> io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
        self.pipe.connect().await?;
        let next = tokio::net::windows::named_pipe::ServerOptions::new()
            .reject_remote_clients(true)
            .create(&self.name)?;
        Ok(std::mem::replace(&mut self.pipe, next))
    }
}

#[cfg(unix)]
struct Listener(tokio::net::UnixListener);

#[cfg(unix)]
impl Listener {
    fn new(name: &str) -> io::Result<Self> {
        tokio::net::UnixListener::bind(name).map(Self)
    }

    async fn accept(&mut self) -> io::Result<tokio::net::UnixStream> {
        Ok(self.0.accept().await?.0)
    }
}

fn invalid() -> io::Error {
    io::Error::other("Invalid AI Agents message")
}

async fn read_frame(socket: &mut (impl AsyncRead + Unpin), max: usize) -> io::Result<Vec<u8>> {
    let len = socket.read_u32().await? as usize;
    if len > max {
        return Err(invalid());
    }
    let mut bytes = vec![0; len];
    socket.read_exact(&mut bytes).await?;
    Ok(bytes)
}

async fn write_frame(socket: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> io::Result<()> {
    socket.write_u32(bytes.len() as u32).await?;
    socket.write_all(bytes).await?;
    socket.flush().await
}

// Authenticate both ends before sending a command or accepting a request.
// The private profile file is replaced with a new key for every listener.
async fn serve(
    mut socket: impl AsyncRead + AsyncWrite + Unpin,
    key: &hmac::Key,
    tx: mpsc::Sender<Message>,
) -> io::Result<()> {
    let request = timeout(HANDSHAKE, async {
        let mut challenge = [0; 33];
        socket.read_exact(&mut challenge[1..17]).await?;
        challenge[17..].copy_from_slice(Uuid::new_v4().as_bytes());
        socket.write_all(&challenge[17..]).await?;
        socket
            .write_all(hmac::sign(key, &challenge).as_ref())
            .await?;
        let mut proof = [0; 32];
        socket.read_exact(&mut proof).await?;
        let bytes = read_frame(&mut socket, MAX_REQUEST).await?;
        challenge[0] = 1;
        hmac::verify(key, &[&challenge[..], &bytes].concat(), &proof).map_err(|_| invalid())?;
        serde_json::from_slice(&bytes).map_err(|_| invalid())
    })
    .await??;
    let cancelled = CancellationToken::new();
    let _stop = cancelled.clone().drop_guard();
    let request = match request {
        Hello::Attach { client } => {
            // Only the authenticated socket owns this ID. Tool arguments cannot supply it.
            let owner = Uuid::new_v4();
            tx.try_send(Message::Attach {
                owner,
                client,
                closed: cancelled,
            })
            .map_err(|_| invalid())?;
            timeout(HANDSHAKE, write_frame(&mut socket, b"ready")).await??;
            loop {
                let bytes = read_frame(&mut socket, MAX_REQUEST).await?;
                let action = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
                let (reply, rx) = oneshot::channel();
                tx.try_send(Message::Terminal {
                    owner,
                    action,
                    reply,
                })
                .map_err(|_| invalid())?;
                let response = tokio::select! {
                    _ = socket.read_u8() => return Ok(()),
                    result = rx => result.map_err(|_| invalid())?,
                };
                respond(&mut socket, response).await?;
            }
        }
        Hello::Call(request) => request,
    };
    let (reply, rx) = oneshot::channel();
    tx.try_send(Message::Call(Incoming {
        request,
        reply,
        cancelled,
    }))
    .map_err(|_| invalid())?;
    let response = tokio::select! {
        _ = socket.read_u8() => return Ok(()),
        result = rx => result.map_err(|_| invalid())?,
        _ = tokio::time::sleep(DURATION) => Err("Operation timed out. Check AI Agents for SSH sign-in prompts.".to_owned()),
    };
    respond(&mut socket, response).await
}

async fn respond(socket: &mut (impl AsyncWrite + Unpin), response: Reply) -> io::Result<()> {
    let mut data = serde_json::to_vec(&response)?;
    if data.len() > MAX_REPLY {
        data = serde_json::to_vec(&Reply::Err("Response too large".into()))?;
    }
    timeout(HANDSHAKE, write_frame(socket, &data)).await?
}

pub(super) async fn call(request: Request) -> Reply {
    let dir = crate::device_data::DeviceData::current_directory()
        .map_err(|_| "Alumnus profile unavailable")?;
    match timeout(DURATION + HANDSHAKE * 2, exchange(&dir, &request)).await {
        Ok(Ok(reply)) => reply,
        Ok(Err(_)) => Err(
            "Cannot reach Alumnus. Open the app and enable AI Agents in the same profile.".into(),
        ),
        Err(_) => Err("Alumnus did not respond in time".into()),
    }
}

async fn exchange(dir: &Path, request: &Request) -> io::Result<Reply> {
    let data = serde_json::to_vec(request)?;
    if data.len() > MAX_REQUEST {
        return Ok(Err("Request exceeds 256 KiB".into()));
    }
    let mut socket = connect(dir, &data).await?;
    receive(&mut socket).await
}

async fn receive(socket: &mut (impl AsyncRead + Unpin)) -> io::Result<Reply> {
    Ok(serde_json::from_slice(
        &read_frame(socket, MAX_REPLY).await?,
    )?)
}

#[cfg(windows)]
type Socket = tokio::net::windows::named_pipe::NamedPipeClient;
#[cfg(unix)]
type Socket = tokio::net::UnixStream;

async fn connect(dir: &Path, data: &[u8]) -> io::Result<Socket> {
    let Endpoint { address, secret } = serde_json::from_slice(&std::fs::read(dir.join(LOCATOR))?)?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, &secret);
    #[cfg(unix)]
    let mut socket = tokio::net::UnixStream::connect(address).await?;
    #[cfg(windows)]
    let mut socket = {
        if !address.starts_with(r"\\.\pipe\alumnus-") {
            return Err(invalid());
        }
        let mut retries = 20;
        loop {
            match tokio::net::windows::named_pipe::ClientOptions::new().open(&address) {
                Ok(socket) => break socket,
                Err(error) if error.raw_os_error() == Some(231) && retries > 0 => {
                    retries -= 1;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(error) => return Err(error),
            }
        }
    };
    let mut challenge = [0; 33];
    challenge[1..17].copy_from_slice(Uuid::new_v4().as_bytes());
    socket.write_all(&challenge[1..17]).await?;
    socket.read_exact(&mut challenge[17..]).await?;
    let mut proof = [0; 32];
    socket.read_exact(&mut proof).await?;
    hmac::verify(&key, &challenge, &proof).map_err(|_| invalid())?;
    challenge[0] = 1;
    socket
        .write_all(hmac::sign(&key, &[&challenge[..], data].concat()).as_ref())
        .await?;
    write_frame(&mut socket, data).await?;
    Ok(socket)
}

#[derive(Default)]
pub(super) struct Client {
    name: String,
    socket: Option<Socket>,
}

impl Client {
    pub(super) async fn attach(&mut self, name: Option<&str>) -> io::Result<()> {
        if let Some(name) = name {
            self.name = name.chars().take(48).collect();
        }
        if self.socket.is_none() {
            let dir = crate::device_data::DeviceData::current_directory().map_err(|_| invalid())?;
            self.attach_at(&dir).await?;
        }
        Ok(())
    }

    async fn attach_at(&mut self, dir: &Path) -> io::Result<()> {
        let data = serde_json::to_vec(&serde_json::json!({"client":self.name}))?;
        self.socket = Some(
            timeout(HANDSHAKE, async {
                let mut socket = connect(dir, &data).await?;
                if read_frame(&mut socket, 16).await? != b"ready" {
                    return Err(invalid());
                }
                Ok(socket)
            })
            .await??,
        );
        Ok(())
    }

    pub(super) async fn call(&mut self, action: Pty) -> Reply {
        let data = serde_json::to_vec(&action).map_err(|_| "Invalid PTY request")?;
        if data.len() > MAX_REQUEST {
            return Err("Request exceeds 256 KiB".into());
        }
        self.attach(None)
            .await
            .map_err(|_| "Open Alumnus and enable AI Agents in the same profile.")?;
        // Drop an interrupted stream instead of matching its reply to the next call.
        let mut socket = self.socket.take().ok_or("MCP connection lost")?;
        let result = timeout(HANDSHAKE * 2, async {
            write_frame(&mut socket, &data).await?;
            receive(&mut socket).await
        })
        .await;
        if let Ok(Ok(reply)) = result {
            self.socket = Some(socket);
            reply
        } else {
            Err("MCP connection lost. Check pty_list before retrying. Input may have been delivered.".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn terminal_owner_follows_the_authenticated_socket_until_eof() {
        let dir = tempfile::tempdir().unwrap();
        let (_bridge, mut rx) =
            Bridge::start(dir.path(), &tokio::runtime::Handle::current()).unwrap();
        let mut first = Client::default();
        let mut second = Client::default();
        first.attach_at(dir.path()).await.unwrap();
        let Message::Attach { owner, closed, .. } = rx.recv().await.unwrap() else {
            panic!()
        };
        second.attach_at(dir.path()).await.unwrap();
        let Message::Attach {
            owner: other,
            closed: other_closed,
            ..
        } = rx.recv().await.unwrap()
        else {
            panic!()
        };
        assert_ne!(owner, other);
        for expected in [owner, other, owner] {
            let client = if expected == owner {
                &mut first
            } else {
                &mut second
            };
            let (result, ()) = tokio::join!(client.call(Pty::List {}), async {
                let Message::Terminal {
                    owner,
                    action: Pty::List {},
                    reply,
                } = rx.recv().await.unwrap()
                else {
                    panic!()
                };
                assert_eq!(owner, expected);
                reply.send(Ok(serde_json::json!({"sessions":[]}))).unwrap();
            });
            assert_eq!(result.unwrap()["sessions"], serde_json::json!([]));
        }
        assert!(!closed.is_cancelled());
        drop(first);
        timeout(HANDSHAKE, closed.cancelled()).await.unwrap();
        assert!(!other_closed.is_cancelled());
        drop(second);
        timeout(HANDSHAKE, other_closed.cancelled()).await.unwrap();
    }

    #[tokio::test]
    async fn bridge_only_accepts_the_current_profile_secret() {
        let dir = tempfile::tempdir().unwrap();
        let (bridge, mut rx) =
            Bridge::start(dir.path(), &tokio::runtime::Handle::current()).unwrap();
        let req = Request::HostsList {
            query: String::new(),
        };
        let mut endpoint: Endpoint =
            serde_json::from_slice(&std::fs::read(dir.path().join(LOCATOR)).unwrap()).unwrap();
        endpoint.secret[0] ^= 1;
        let other = tempfile::tempdir().unwrap();
        std::fs::write(
            other.path().join(LOCATOR),
            serde_json::to_vec(&endpoint).unwrap(),
        )
        .unwrap();
        assert!(exchange(other.path(), &req).await.is_err());
        assert!(rx.try_recv().is_err());
        let (reply, ()) = tokio::join!(exchange(dir.path(), &req), async {
            let Message::Call(incoming) = rx.recv().await.unwrap() else {
                panic!()
            };
            assert_eq!(incoming.request.tool(), "hosts_list");
            incoming.reply.send(Ok(serde_json::json!([]))).unwrap();
        });
        assert_eq!(reply.unwrap().unwrap(), serde_json::json!([]));
        drop(bridge);
        assert!(exchange(dir.path(), &req).await.is_err());
    }
}
