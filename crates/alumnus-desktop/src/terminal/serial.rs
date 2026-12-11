use std::{io, path::Path};

use alumnus_client_core::ssh::Command;
use serial2_tokio::{CharSize, FlowControl, Parity, SerialPort, Settings, StopBits};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _},
    runtime::Handle,
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

use super::local::{Event, Transport};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    None,
    RtsCts,
    DsrDtr,
    XonXoff,
}

impl Flow {
    pub(crate) fn supported(self) -> bool {
        self != Self::DsrDtr || cfg!(any(windows, target_os = "macos"))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Options {
    pub baud_rate: u32,
    pub data_bits: CharSize,
    pub stop_bits: StopBits,
    pub flow: Flow,
    pub parity: Parity,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            baud_rate: 9600,
            data_bits: CharSize::Bits8,
            stop_bits: StopBits::One,
            flow: Flow::None,
            parity: Parity::None,
        }
    }
}

pub(crate) fn open(path: &Path, options: Options) -> io::Result<SerialPort> {
    SerialPort::open(path, |mut settings: Settings| {
        settings.set_raw();
        settings.set_baud_rate(options.baud_rate)?;
        settings.set_char_size(options.data_bits);
        settings.set_stop_bits(options.stop_bits);
        settings.set_parity(options.parity);
        set_flow(&mut settings, options.flow)?;
        Ok(settings)
    })
}

fn set_flow(settings: &mut Settings, flow: Flow) -> io::Result<()> {
    if !flow.supported() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "DSR/DTR flow control is unavailable on this platform",
        ));
    }
    settings.set_flow_control(match flow {
        Flow::None | Flow::DsrDtr => FlowControl::None,
        Flow::RtsCts => FlowControl::RtsCts,
        Flow::XonXoff => FlowControl::XonXoff,
    });
    #[cfg(windows)]
    configure_modem_lines(settings, flow);
    #[cfg(target_os = "macos")]
    {
        // Darwin's termios.h defines these separately from RTS/CTS flow control.
        const CDTR_IFLOW: libc::tcflag_t = 0x0004_0000;
        const CDSR_OFLOW: libc::tcflag_t = 0x0008_0000;
        let flags = &mut settings.as_termios_mut().c_cflag;
        *flags &= !(CDTR_IFLOW | CDSR_OFLOW);
        if flow == Flow::DsrDtr {
            *flags |= CDTR_IFLOW | CDSR_OFLOW;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn configure_modem_lines(settings: &mut Settings, flow: Flow) {
    // Windows DCB encodes modem-line policy as pairs of bits.
    const DSR_OUTPUT_FLOW: u32 = 1 << 3;
    const DTR_SHIFT: u32 = 4;
    const RTS_SHIFT: u32 = 12;
    const ENABLE: u32 = 1;
    const HANDSHAKE: u32 = 2;
    let dcb = settings.as_raw_dbc_mut();
    if flow == Flow::XonXoff {
        dcb.XonChar = 0x11;
        dcb.XoffChar = 0x13;
    }
    let flags = &mut dcb._bitfield;
    *flags &= !(DSR_OUTPUT_FLOW | (3 << DTR_SHIFT) | (3 << RTS_SHIFT));
    *flags |= match flow {
        Flow::DsrDtr => DSR_OUTPUT_FLOW | (HANDSHAKE << DTR_SHIFT) | (ENABLE << RTS_SHIFT),
        Flow::RtsCts => (ENABLE << DTR_SHIFT) | (HANDSHAKE << RTS_SHIFT),
        _ => (ENABLE << DTR_SHIFT) | (ENABLE << RTS_SHIFT),
    };
}

pub(super) fn spawn(runtime: &Handle, port: SerialPort) -> Transport {
    let (commands, input) = mpsc::channel(64);
    let (events, output) = mpsc::channel(64);
    let cancel = CancellationToken::new();
    let guard = cancel.clone().drop_guard();
    let (reader, writer) = tokio::io::split(port);
    runtime.spawn(run(reader, writer, input, events, cancel));
    (commands, output, guard)
}

async fn run(
    mut reader: impl AsyncRead + Unpin,
    mut writer: impl AsyncWrite + Unpin,
    mut input: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
    cancel: CancellationToken,
) {
    if events.try_send(Event::Started).is_err() {
        return;
    }
    let read = async {
        let mut buffer = [0; 4096];
        loop {
            let size = reader.read(&mut buffer).await?;
            if size == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
            }
            if events
                .send(Event::Output(buffer[..size].to_vec()))
                .await
                .is_err()
            {
                return Ok(());
            }
        }
    };
    let write = async {
        while let Some(command) = input.recv().await {
            let (bytes, written) = match command {
                Command::Input(bytes) => (bytes, None),
                Command::InputWithReceipt { bytes, written } => (bytes, Some(written)),
                Command::Resize(_) => continue,
            };
            writer.write_all(&bytes).await?;
            if let Some(written) = written {
                let _ = written.send(());
            }
        }
        Ok(())
    };
    let result = tokio::select! {
        _ = cancel.cancelled() => return,
        result = read => result,
        result = write => result,
    };
    drop((reader, writer));
    if let Err(error) = result {
        tokio::select! {
            _ = cancel.cancelled() => {}
            _ = events.send(Event::Exited(Err(error.to_string()))) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn serial_terminal_moves_bytes_both_ways_and_reports_disconnect() {
        tokio::time::timeout(Duration::from_secs(2), async {
            let (port, mut device) = tokio::io::duplex(64);
            let (reader, writer) = tokio::io::split(port);
            let (input, commands) = mpsc::channel(4);
            let (events, mut output) = mpsc::channel(4);
            let task = tokio::spawn(run(
                reader,
                writer,
                commands,
                events,
                CancellationToken::new(),
            ));

            assert!(matches!(output.recv().await, Some(Event::Started)));
            device.write_all(b"ready\r\n").await.unwrap();
            let mut received = Vec::new();
            while received.len() < b"ready\r\n".len() {
                let Some(Event::Output(bytes)) = output.recv().await else {
                    panic!("expected bytes from the serial device");
                };
                received.extend(bytes);
            }
            assert_eq!(received, b"ready\r\n");

            input
                .send(Command::Resize(super::super::START_SIZE))
                .await
                .unwrap();
            let (written, receipt) = tokio::sync::oneshot::channel();
            input
                .send(Command::InputWithReceipt {
                    bytes: b"hello\r".to_vec(),
                    written,
                })
                .await
                .unwrap();
            let mut received = [0; 6];
            device.read_exact(&mut received).await.unwrap();
            assert_eq!(&received, b"hello\r");
            receipt.await.unwrap();

            drop(device);
            assert!(matches!(output.recv().await, Some(Event::Exited(Err(_)))));
            task.await.unwrap();
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn failed_serial_write_does_not_confirm_snippet_delivery() {
        let (reader, _peer) = tokio::io::duplex(4);
        let (writer, disconnected) = tokio::io::duplex(4);
        drop(disconnected);
        let (input, commands) = mpsc::channel(1);
        let (events, mut output) = mpsc::channel(2);
        let (written, receipt) = tokio::sync::oneshot::channel();
        input
            .send(Command::InputWithReceipt {
                bytes: b"hello\r".to_vec(),
                written,
            })
            .await
            .unwrap();

        tokio::time::timeout(
            Duration::from_secs(2),
            run(reader, writer, commands, events, CancellationToken::new()),
        )
        .await
        .unwrap();

        assert!(receipt.await.is_err());
        assert!(matches!(output.recv().await, Some(Event::Started)));
        assert!(matches!(output.recv().await, Some(Event::Exited(Err(_)))));
    }

    #[tokio::test]
    async fn closing_serial_tab_releases_the_port_while_reading() {
        let (port, mut device) = tokio::io::duplex(64);
        let (reader, writer) = tokio::io::split(port);
        let (_input, commands) = mpsc::channel(4);
        let (events, mut output) = mpsc::channel(4);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(run(reader, writer, commands, events, cancel.clone()));
        assert!(matches!(output.recv().await, Some(Event::Started)));

        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(device.read(&mut [0; 1]).await.unwrap(), 0);
    }
}
