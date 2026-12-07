use std::{
    error::Error,
    io::{self, Read, Write},
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::{
    fs::File,
    os::fd::{AsRawFd, BorrowedFd},
};

use alumnus_client_core::ssh::{Command, TerminalSize};
use portable_pty::{CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use tokio::{runtime::Handle, sync::mpsc};
use tokio_util::sync::{CancellationToken, DropGuard};

use super::{START_SIZE, local::Event};

type PtyResult<T> = Result<T, Box<dyn Error + Send + Sync>>;
type Master = Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>;

#[cfg(unix)]
type Reader = File;
#[cfg(unix)]
type Writer = File;
#[cfg(windows)]
type Reader = Box<dyn Read + Send>;
#[cfg(windows)]
type Writer = Box<dyn Write + Send>;

const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(25);
const EXIT_DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) fn default_shell() -> PathBuf {
    static SHELL: LazyLock<PathBuf> = LazyLock::new(system_shell);
    SHELL.clone()
}

fn system_shell() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .map(|root| {
                root.join("System32")
                    .join("WindowsPowerShell")
                    .join("v1.0")
                    .join("powershell.exe")
            })
            .filter(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from("powershell.exe"))
    }
    #[cfg(not(windows))]
    {
        CommandBuilder::new_default_prog().get_shell().into()
    }
}

pub(super) fn spawn(
    runtime: &Handle,
    shell: PathBuf,
) -> (mpsc::Sender<Command>, mpsc::Receiver<Event>, DropGuard) {
    let mut command = CommandBuilder::new(shell);
    if let Some(directories) = directories::BaseDirs::new() {
        command.cwd(directories.home_dir());
    }
    spawn_command(runtime, command, START_SIZE)
}

pub(super) fn spawn_command(
    runtime: &Handle,
    mut command: CommandBuilder,
    size: TerminalSize,
) -> (mpsc::Sender<Command>, mpsc::Receiver<Event>, DropGuard) {
    command.env("TERM", "xterm-256color");
    command.env("COLORTERM", "truecolor");
    let (commands, input) = mpsc::channel(64);
    let (events, output) = mpsc::channel(64);
    let cancel = CancellationToken::new();
    let guard = cancel.clone().drop_guard();
    let backend = runtime.clone();
    runtime.spawn_blocking(move || {
        if cancel.is_cancelled() {
            return;
        }
        let result = run(&backend, command, size, input, &events, &cancel)
            .map_err(|error| error.to_string());
        backend.block_on(async {
            tokio::select! {
                _ = cancel.cancelled() => {}
                _ = events.send(Event::Exited(result)) => {}
            }
        });
    });
    (commands, output, guard)
}

fn run(
    runtime: &Handle,
    command: CommandBuilder,
    size: TerminalSize,
    input: mpsc::Receiver<Command>,
    events: &mpsc::Sender<Event>,
    cancel: &CancellationToken,
) -> PtyResult<ExitStatus> {
    let pair = native_pty_system().openpty(pty_size(size))?;
    let (reader, writer) = open_io(&*pair.master)?;
    let mut child = pair.slave.spawn_command(command)?;
    drop(pair.slave);
    let master = Arc::new(Mutex::new(Some(pair.master)));
    let stop_io = CancellationToken::new();
    let stop_read = cancel.child_token();
    let _ = events.try_send(Event::Started);

    let read_task = runtime.spawn_blocking({
        let runtime = runtime.clone();
        let events = events.clone();
        let stop = stop_read.clone();
        move || read_output(&runtime, reader, &events, &stop)
    });
    let mut write_task = runtime.spawn_blocking({
        let runtime = runtime.clone();
        let master = Arc::clone(&master);
        let stop = stop_io.clone();
        move || handle_input(&runtime, &master, writer, input, &stop)
    });

    let result: PtyResult<ExitStatus> = (|| {
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if cancel.is_cancelled() {
                return Err(io::Error::from(io::ErrorKind::Interrupted).into());
            }
            if write_task.is_finished() {
                let written = runtime.block_on(&mut write_task);
                if let Some(status) = child.try_wait()? {
                    return Ok(status);
                }
                written??;
                return Err(io::Error::from(io::ErrorKind::BrokenPipe).into());
            }
            thread::sleep(CHILD_POLL_INTERVAL);
        }
    })();

    stop_io.cancel();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    // ConPTY can wait for its output pipe to drain when the master is dropped.
    // The reader keeps draining even after the tab has been closed.
    let pty = master
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    drop(pty);
    let deadline = Instant::now() + EXIT_DRAIN_TIMEOUT;
    while !read_task.is_finished() && Instant::now() < deadline {
        thread::sleep(CHILD_POLL_INTERVAL);
    }
    if read_task.is_finished() {
        if result.is_ok() {
            runtime.block_on(read_task)??;
        }
    } else {
        stop_read.cancel();
    }
    result
}

#[cfg(windows)]
fn open_io(pty: &dyn MasterPty) -> PtyResult<(Reader, Writer)> {
    Ok((pty.try_clone_reader()?, pty.take_writer()?))
}

#[cfg(unix)]
fn open_io(pty: &dyn MasterPty) -> PtyResult<(Reader, Writer)> {
    let fd = pty
        .as_raw_fd()
        .ok_or_else(|| io::Error::other("The local PTY has no file descriptor"))?;
    // The master owns the original descriptor for the duration of both clones.
    let fd = unsafe { BorrowedFd::borrow_raw(fd) };
    let reader = File::from(fd.try_clone_to_owned()?);
    let writer = File::from(fd.try_clone_to_owned()?);
    // Nonblocking I/O lets the workers exit even if a background job still has the slave open.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok((reader, writer))
}

#[cfg(unix)]
fn wait_for_io(file: &File, interest: libc::c_short, stop: &CancellationToken) -> io::Result<bool> {
    let mut poll = libc::pollfd {
        fd: file.as_raw_fd(),
        events: interest,
        revents: 0,
    };
    while !stop.is_cancelled() {
        // The poll descriptor refers to the borrowed file and never outlives it.
        let ready = unsafe { libc::poll(&mut poll, 1, 100) };
        if ready > 0 {
            return Ok(true);
        }
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
    Ok(false)
}

fn read_output(
    runtime: &Handle,
    mut reader: Reader,
    events: &mpsc::Sender<Event>,
    cancel: &CancellationToken,
) -> io::Result<()> {
    let mut buffer = [0; 8192];
    let mut discard = false;
    loop {
        #[cfg(unix)]
        if !wait_for_io(&reader, libc::POLLIN, cancel)? {
            return Ok(());
        }
        let size = match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(size) => size,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) =>
            {
                continue;
            }
            #[cfg(target_os = "linux")]
            // The Linux PTY master reports EIO when the last slave is closed.
            Err(error) if error.raw_os_error() == Some(libc::EIO) => return Ok(()),
            Err(error) => return Err(error),
        };
        if !discard {
            discard = !runtime.block_on(async {
                tokio::select! {
                    _ = cancel.cancelled() => false,
                    sent = events.send(Event::Output(buffer[..size].to_vec())) => sent.is_ok(),
                }
            });
        }
    }
}

fn handle_input(
    runtime: &Handle,
    master: &Master,
    mut writer: Writer,
    mut input: mpsc::Receiver<Command>,
    stop: &CancellationToken,
) -> PtyResult<()> {
    runtime.block_on(async {
        loop {
            let command = tokio::select! {
                _ = stop.cancelled() => return Ok(()),
                command = input.recv() => command,
            };
            match command {
                Some(Command::Input(bytes)) => write_input(&mut writer, &bytes, stop)?,
                Some(Command::Resize(size)) => {
                    let pty = master.lock().unwrap_or_else(|error| error.into_inner());
                    if let Some(pty) = pty.as_ref() {
                        pty.resize(pty_size(size))?;
                    }
                }
                None => return Ok(()),
            }
        }
    })
}

fn write_input(writer: &mut Writer, mut bytes: &[u8], stop: &CancellationToken) -> io::Result<()> {
    while !bytes.is_empty() && !stop.is_cancelled() {
        #[cfg(unix)]
        if !wait_for_io(writer, libc::POLLOUT, stop)? {
            break;
        }
        match writer.write(bytes) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(written) => bytes = &bytes[written..],
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn pty_size(size: TerminalSize) -> PtySize {
    let dimension = |value: u32| value.min(i16::MAX as u32) as u16;
    PtySize {
        rows: dimension(size.rows).max(1),
        cols: dimension(size.columns).max(1),
        pixel_width: dimension(size.width),
        pixel_height: dimension(size.height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_local_shell_processes_input_and_preserves_its_exit_code() {
        let (commands, mut events, _cancel) = spawn(&Handle::current(), test_shell());
        let output = tokio::time::timeout(Duration::from_secs(10), async {
            assert!(matches!(events.recv().await, Some(Event::Started)));
            #[cfg(windows)]
            {
                let mut startup = Vec::new();
                loop {
                    let Some(Event::Output(bytes)) = events.recv().await else {
                        panic!("expected ConPTY startup output");
                    };
                    startup.extend(bytes);
                    if startup.windows(4).any(|part| part == b"\x1b[6n") {
                        // A terminal normally sends this cursor-position reply before input.
                        commands
                            .send(Command::Input(b"\x1b[1;1R".to_vec()))
                            .await
                            .unwrap();
                        break;
                    }
                    if startup.contains(&b'>') {
                        break;
                    }
                }
            }
            #[cfg(windows)]
            let command = "echo ALUMNUS^_LOCAL_PTY_0 & exit 7\r";
            #[cfg(not(windows))]
            let command = "printf '%s%s\\n' ALUMNUS _LOCAL_PTY_0\nexit 7\n";
            commands
                .send(Command::Input(command.as_bytes().to_vec()))
                .await
                .unwrap();
            let mut output = Vec::new();
            loop {
                match events.recv().await.expect("shell event") {
                    Event::Started => panic!("shell started twice"),
                    Event::Output(bytes) => output.extend(bytes),
                    Event::Exited(status) => {
                        assert_eq!(status.unwrap().exit_code(), 7);
                        return output;
                    }
                }
            }
        })
        .await
        .expect("shell output and exit");
        assert!(String::from_utf8_lossy(&output).contains("ALUMNUS_LOCAL_PTY_0"));
    }

    #[tokio::test]
    async fn closing_the_terminal_stops_the_local_shell() {
        let (_commands, mut events, cancel) = spawn(&Handle::current(), test_shell());
        tokio::time::timeout(Duration::from_secs(10), async {
            assert!(matches!(events.recv().await, Some(Event::Started)));
            drop(cancel);
            while events.recv().await.is_some() {}
        })
        .await
        .expect("closing the tab released the PTY and its shell");
    }

    fn test_shell() -> PathBuf {
        #[cfg(windows)]
        {
            std::env::var_os("ComSpec")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("cmd.exe"))
        }
        #[cfg(not(windows))]
        {
            PathBuf::from("/bin/sh")
        }
    }
}
