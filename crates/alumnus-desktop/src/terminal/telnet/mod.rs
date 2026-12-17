mod codec;
mod login;
pub(crate) use login::Login;

use std::{io, time::Duration};

use alumnus_client_core::ssh::{Command, TerminalType};
use alumnus_sync_protocol::{BackspaceMode, TerminalEncoding, TerminalTheme};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpStream,
    runtime::Handle,
    sync::mpsc,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use super::local::{Event, Transport};
use crate::library_usage::Item;

#[derive(Clone)]
pub(crate) struct Target {
    pub host: String,
    pub port: u16,
    pub encoding: TerminalEncoding,
    pub theme: Option<TerminalTheme>,
    pub backspace: BackspaceMode,
    pub usage: Item,
}

pub(super) fn spawn(
    runtime: &Handle,
    target: Target,
    terminal: TerminalType,
    login: Option<Login>,
) -> Transport {
    let (commands, input) = mpsc::channel(64);
    let (events, output) = mpsc::channel(64);
    let cancel = CancellationToken::new();
    let guard = cancel.clone().drop_guard();
    runtime.spawn(async move {
        let result = tokio::select! {
            _ = cancel.cancelled() => return,
            result = run(target, terminal, input, &events, login) => result,
        };
        let event = match result {
            Ok(()) => Event::Disconnected,
            Err(error) => Event::Exited(Err(error.to_string())),
        };
        let _ = events.send(event).await;
    });
    (commands, output, guard)
}

async fn run(
    target: Target,
    terminal: TerminalType,
    mut input: mpsc::Receiver<Command>,
    events: &mpsc::Sender<Event>,
    mut login: Option<Login>,
) -> io::Result<()> {
    let mut stream = timeout(
        Duration::from_secs(15),
        TcpStream::connect((
            alumnus_sync_protocol::unbracket_host(&target.host),
            target.port,
        )),
    )
    .await??;
    stream.set_nodelay(true)?;
    let mut codec = codec::Codec::default();
    let mut bytes = zeroize::Zeroizing::new(codec.start(terminal));
    stream.write_all(&bytes).await?;
    if events.send(Event::Started).await.is_err() {
        return Ok(());
    }
    let mut buffer = [0; 8192];
    let deadline = tokio::time::sleep(Duration::from_secs(45));
    tokio::pin!(deadline);
    loop {
        bytes.clear();
        let mut receipt = None;
        tokio::select! {
            _ = &mut deadline, if login.is_some() => login = None,
            read = stream.read(&mut buffer) => {
                let size = read?;
                if size == 0 {
                    return Ok(());
                }
                let mut output = Vec::with_capacity(size);
                codec.receive(&buffer[..size], &mut output, &mut bytes);
                if let Some(prompt) = &mut login {
                    if let Some(answer) = prompt.answer(&output) {
                        codec.input(&answer, &mut bytes);
                    }
                    if prompt.finished() { login = None; }
                }
                if !output.is_empty() && events.send(Event::Output(output)).await.is_err() {
                    return Ok(());
                }
            }
            command = input.recv() => match command {
                None => return Ok(()),
                Some(Command::Resize(size)) => codec.resize(size, &mut bytes),
                Some(Command::Input(data)) => {
                    login = None;
                    codec.input(&data, &mut bytes);
                }
                Some(Command::InputWithReceipt {bytes: data, written}) => {
                    login = None;
                    codec.input(&data, &mut bytes);
                    receipt = Some(written);
                }
            }
        }
        if !bytes.is_empty() {
            timeout(Duration::from_secs(30), stream.write_all(&bytes)).await??;
            zeroize::Zeroize::zeroize(&mut *bytes);
        }
        if let Some(written) = receipt {
            let _ = written.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn real_socket_negotiates_and_delivers_input_and_disconnect() {
        timeout(Duration::from_secs(5), async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let target = Target {
                host: "127.0.0.1".into(),
                port,
                encoding: Default::default(),
                theme: None,
                backspace: Default::default(),
                usage: Item::known_host("localhost", port),
            };
            let (tx, mut events, _guard) =
                spawn(&Handle::current(), target, TerminalType::Xterm, None);
            let (mut peer, _) = listener.accept().await.unwrap();
            assert!(matches!(events.recv().await, Some(Event::Started)));
            let mut negotiation = [0; 15];
            peer.read_exact(&mut negotiation).await.unwrap();
            peer.write_all(b"\xff\xfb\x01hello\r\n").await.unwrap();
            let mut output = vec![];
            while output.len() < 7 {
                let Some(Event::Output(chunk)) = events.recv().await else {
                    panic!()
                };
                output.extend(chunk);
            }
            assert_eq!(output, b"hello\r\n");
            let (written, receipt) = tokio::sync::oneshot::channel();
            tx.send(Command::InputWithReceipt {
                bytes: b"hi\r".to_vec(),
                written,
            })
            .await
            .unwrap();
            receipt.await.unwrap();
            let mut input = [0; 4];
            peer.read_exact(&mut input).await.unwrap();
            assert_eq!(&input, b"hi\r\n");
            drop(peer);
            assert!(matches!(events.recv().await, Some(Event::Disconnected)));
        })
        .await
        .unwrap();
    }
}
