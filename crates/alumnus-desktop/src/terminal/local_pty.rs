use std::{
    error::Error,
    ffi::OsString,
    io::{self, Read, Write},
    path::PathBuf,
    sync::{Arc, LazyLock, Mutex},
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::{
    fs::File,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::process::CommandExt as _,
    },
    process::{Child as ProcessChild, Command as ProcessCommand, Stdio},
};

use alumnus_client_core::ssh::{Command, TerminalSize};
use portable_pty::{CommandBuilder, ExitStatus, PtySize};
#[cfg(windows)]
use portable_pty::{MasterPty, native_pty_system};
use tokio::{runtime::Handle, sync::mpsc};
use tokio_util::sync::{CancellationToken, DropGuard};

use super::{START_SIZE, local::Event};

type PtyResult<T> = Result<T, Box<dyn Error + Send + Sync>>;
#[cfg(unix)]
type MasterHandle = UnixMaster;
#[cfg(windows)]
type MasterHandle = Box<dyn MasterPty + Send>;
type Master = Arc<Mutex<Option<MasterHandle>>>;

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

pub(super) struct PtyCommand {
    program: PathBuf,
    args: Vec<OsString>,
    cwd: Option<PathBuf>,
    env: Vec<(OsString, Option<OsString>)>,
}

impl PtyCommand {
    pub(super) fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
        }
    }

    pub(super) fn arg(&mut self, arg: impl Into<OsString>) {
        self.args.push(arg.into());
    }

    pub(super) fn cwd(&mut self, directory: impl Into<PathBuf>) {
        self.cwd = Some(directory.into());
    }

    pub(super) fn env(&mut self, key: impl Into<OsString>, value: impl Into<OsString>) {
        self.env.push((key.into(), Some(value.into())));
    }

    pub(super) fn env_remove(&mut self, key: impl Into<OsString>) {
        self.env.push((key.into(), None));
    }

    #[cfg(windows)]
    fn into_portable(self) -> CommandBuilder {
        let mut command = CommandBuilder::new(self.program);
        command.args(self.args);
        if let Some(directory) = self.cwd {
            command.cwd(directory);
        }
        for (key, value) in self.env {
            match value {
                Some(value) => command.env(key, value),
                None => command.env_remove(key),
            }
        }
        command
    }

    #[cfg(unix)]
    fn into_std(self) -> ProcessCommand {
        let mut command = ProcessCommand::new(self.program);
        command.args(self.args);
        if let Some(directory) = self.cwd {
            command.current_dir(directory);
        }
        for (key, value) in self.env {
            match value {
                Some(value) => {
                    command.env(key, value);
                }
                None => {
                    command.env_remove(key);
                }
            }
        }
        command
    }
}

#[cfg(unix)]
struct UnixMaster(File);

#[cfg(unix)]
impl UnixMaster {
    fn resize(&self, size: PtySize) -> io::Result<()> {
        let window = libc::winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: size.pixel_width,
            ws_ypixel: size.pixel_height,
        };
        if unsafe { libc::ioctl(self.0.as_raw_fd(), libc::TIOCSWINSZ, &window) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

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
    let mut command = PtyCommand::new(shell);
    if let Some(directories) = directories::BaseDirs::new() {
        command.cwd(directories.home_dir());
    }
    spawn_command(runtime, command, START_SIZE)
}

pub(super) fn spawn_command(
    runtime: &Handle,
    mut command: PtyCommand,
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
    command: PtyCommand,
    size: TerminalSize,
    input: mpsc::Receiver<Command>,
    events: &mpsc::Sender<Event>,
    cancel: &CancellationToken,
) -> PtyResult<ExitStatus> {
    let (master_handle, reader, writer, mut child) = start_pty(command, size)?;
    let master = Arc::new(Mutex::new(Some(master_handle)));
    let stop_io = CancellationToken::new();
    let stop_read = CancellationToken::new();
    let _ = events.try_send(Event::Started);

    let read_task = runtime.spawn_blocking({
        let runtime = runtime.clone();
        let events = events.clone();
        let cancel = cancel.clone();
        let stop = stop_read.clone();
        move || read_output(&runtime, reader, events, &cancel, &stop)
    });
    let mut write_task = runtime.spawn_blocking({
        let runtime = runtime.clone();
        let master = Arc::clone(&master);
        let stop = stop_io.clone();
        move || handle_input(&runtime, &master, writer, input, &stop)
    });

    let result: PtyResult<ExitStatus> = (|| {
        loop {
            if let Some(status) = try_wait_child(&mut child)? {
                return Ok(status);
            }
            if cancel.is_cancelled() {
                return Err(io::Error::from(io::ErrorKind::Interrupted).into());
            }
            if write_task.is_finished() {
                let written = runtime.block_on(&mut write_task);
                if let Some(status) = try_wait_child(&mut child)? {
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
        #[cfg(unix)]
        {
            // Closing every master descriptor before waiting avoids blocking on
            // macOS TTY drain while still letting SIGHUP/SIGKILL terminate the child.
            stop_read.cancel();
            drop_master(&master);
            wait_until_finished(&write_task, EXIT_DRAIN_TIMEOUT);
            wait_until_finished(&read_task, EXIT_DRAIN_TIMEOUT);
            let _ = child.kill();
            reap_child_bounded(&mut child, EXIT_DRAIN_TIMEOUT);
            return result;
        }
        #[cfg(windows)]
        {
            let _ = child.kill();
            reap_child_bounded(&mut child, EXIT_DRAIN_TIMEOUT);
        }
    }
    // ConPTY can wait for its output pipe to drain when the master is dropped.
    // The reader keeps draining until EOF or the drain timeout expires.
    drop_master(&master);
    wait_until_finished(&write_task, EXIT_DRAIN_TIMEOUT);
    wait_until_finished(&read_task, EXIT_DRAIN_TIMEOUT);
    if read_task.is_finished() {
        if result.is_ok() {
            runtime.block_on(read_task)??;
        }
    } else {
        stop_read.cancel();
    }
    result
}

fn drop_master(master: &Master) {
    let pty = master
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    drop(pty);
}

fn wait_until_finished<T>(task: &tokio::task::JoinHandle<T>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !task.is_finished() && Instant::now() < deadline {
        thread::sleep(CHILD_POLL_INTERVAL);
    }
}

#[cfg(windows)]
fn start_pty(
    command: PtyCommand,
    size: TerminalSize,
) -> PtyResult<(
    MasterHandle,
    Reader,
    Writer,
    Box<dyn portable_pty::Child + Send + Sync>,
)> {
    let pair = native_pty_system().openpty(pty_size(size))?;
    let reader = pair.master.try_clone_reader()?;
    let writer = pair.master.take_writer()?;
    let child = pair.slave.spawn_command(command.into_portable())?;
    drop(pair.slave);
    Ok((pair.master, reader, writer, child))
}

#[cfg(windows)]
fn try_wait_child(
    child: &mut Box<dyn portable_pty::Child + Send + Sync>,
) -> io::Result<Option<ExitStatus>> {
    child.try_wait()
}

#[cfg(windows)]
fn reap_child_bounded(child: &mut Box<dyn portable_pty::Child + Send + Sync>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return;
        }
        thread::sleep(CHILD_POLL_INTERVAL);
    }
}

#[cfg(unix)]
fn start_pty(
    command: PtyCommand,
    size: TerminalSize,
) -> PtyResult<(MasterHandle, Reader, Writer, ProcessChild)> {
    let pty = pty_size(size);
    let window = libc::winsize {
        ws_row: pty.rows,
        ws_col: pty.cols,
        ws_xpixel: pty.pixel_width,
        ws_ypixel: pty.pixel_height,
    };
    let mut master_fd = -1;
    let mut slave_fd = -1;
    #[cfg(target_os = "macos")]
    let opened = {
        let mut window = window;
        unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut window,
            )
        }
    };
    #[cfg(not(target_os = "macos"))]
    let opened = unsafe {
        libc::openpty(
            &mut master_fd,
            &mut slave_fd,
            std::ptr::null_mut(),
            std::ptr::null(),
            &window,
        )
    };
    if opened != 0 {
        return Err(io::Error::last_os_error().into());
    }
    // Wrap both descriptors immediately so any setup failure closes them cleanly.
    let master = File::from(unsafe { OwnedFd::from_raw_fd(master_fd) });
    let slave = File::from(unsafe { OwnedFd::from_raw_fd(slave_fd) });
    set_cloexec(&master)?;
    set_cloexec(&slave)?;
    set_nonblocking(&master)?;

    let reader = master.try_clone()?;
    let writer = master.try_clone()?;

    let mut process = command.into_std();
    process
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));

    // Only async-signal-safe syscalls may run between fork and exec in a
    // multithreaded process; avoid portable-pty's /dev/fd directory scan.
    unsafe {
        process.pre_exec(|| {
            for signal in [
                libc::SIGCHLD,
                libc::SIGHUP,
                libc::SIGINT,
                libc::SIGQUIT,
                libc::SIGTERM,
                libc::SIGALRM,
            ] {
                libc::signal(signal, libc::SIG_DFL);
            }
            let empty: libc::sigset_t = std::mem::zeroed();
            libc::sigprocmask(libc::SIG_SETMASK, &empty, std::ptr::null_mut());
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            #[cfg(target_os = "macos")]
            let request = libc::c_ulong::from(libc::TIOCSCTTY);
            #[cfg(not(target_os = "macos"))]
            let request = libc::TIOCSCTTY;
            if libc::ioctl(0, request, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let child = process.spawn()?;
    Ok((UnixMaster(master), reader, writer, child))
}

#[cfg(unix)]
fn set_cloexec(file: &File) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
    if flags < 0
        || unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn set_nonblocking(file: &File) -> io::Result<()> {
    // Nonblocking I/O lets the workers exit even if a background job still has the slave open.
    let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn try_wait_child(child: &mut ProcessChild) -> io::Result<Option<ExitStatus>> {
    Ok(child.try_wait()?.map(ExitStatus::from))
}

#[cfg(unix)]
fn reap_child_bounded(child: &mut ProcessChild, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return;
        }
        thread::sleep(CHILD_POLL_INTERVAL);
    }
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
    events: mpsc::Sender<Event>,
    cancel: &CancellationToken,
    stop: &CancellationToken,
) -> io::Result<()> {
    let mut buffer = [0; 8192];
    let mut events = Some(events);
    loop {
        if cancel.is_cancelled() {
            events = None;
        }
        #[cfg(unix)]
        if !wait_for_io(&reader, libc::POLLIN, stop)? {
            return Ok(());
        }
        #[cfg(windows)]
        if stop.is_cancelled() {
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
            #[cfg(unix)]
            // The PTY master can report EIO once the last slave descriptor closes.
            Err(error) if error.raw_os_error() == Some(libc::EIO) => return Ok(()),
            Err(error) => return Err(error),
        };
        if let Some(sender) = &events {
            let keep = runtime.block_on(async {
                tokio::select! {
                    _ = cancel.cancelled() => false,
                    sent = sender.send(Event::Output(buffer[..size].to_vec())) => sent.is_ok(),
                }
            });
            if !keep {
                events = None;
            }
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
                Some(Command::Input(bytes)) => {
                    write_input(&mut writer, &bytes, stop)?;
                }
                Some(Command::InputWithReceipt { bytes, written }) => {
                    if write_input(&mut writer, &bytes, stop)? {
                        let _ = written.send(());
                    }
                }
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

fn write_input(
    writer: &mut Writer,
    mut bytes: &[u8],
    stop: &CancellationToken,
) -> io::Result<bool> {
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
    Ok(bytes.is_empty())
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
            let (written, receipt) = tokio::sync::oneshot::channel();
            commands
                .send(Command::InputWithReceipt {
                    bytes: command.as_bytes().to_vec(),
                    written,
                })
                .await
                .unwrap();
            let mut output = Vec::new();
            loop {
                match events.recv().await.expect("shell event") {
                    Event::Started => panic!("shell started twice"),
                    Event::Disconnected => panic!("unexpected network disconnect"),
                    Event::Output(bytes) => output.extend(bytes),
                    Event::Exited(status) => {
                        receipt.await.unwrap();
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
