use std::{path::PathBuf, rc::Rc, time::Duration};

use alumnus_client_core::ssh::Command;
use alumnus_sync_protocol::{BackspaceMode, TerminalEncoding};
use gpui::{AnyElement, Entity, ScrollHandle, Task, Window, div, prelude::*, rgb};
use mf2::{Message, native::NativeI18n};
use portable_pty::ExitStatus;
use tokio::{runtime::Handle, sync::mpsc};
use tokio_util::sync::DropGuard;

use super::{
    ReplyBatch, Terminal, TerminalAppearance,
    appearance::{appearance_controls, appearance_rail_body},
    local_pty, serial, telnet,
};
use crate::{
    appearance::{Appearance, terminal_preferences},
    sessions::SessionTabStatus,
    tr,
    ui::{CHROME, ERROR, MUTED},
};

pub(crate) use super::local_pty::default_shell;

enum State {
    Starting,
    Running,
    Disconnected,
    Exited(Result<ExitStatus, String>),
}

pub(super) enum Event {
    Started,
    Disconnected,
    Output(Vec<u8>),
    Exited(Result<ExitStatus, String>),
}

pub(super) type Transport = (mpsc::Sender<Command>, mpsc::Receiver<Event>, DropGuard);

pub(crate) enum Source {
    Shell(PathBuf),
    Telnet(telnet::Target, Option<telnet::Login>),
    Serial(
        serial2_tokio::SerialPort,
        TerminalEncoding,
        crate::session_logs::Recording,
    ),
}

pub(crate) struct LocalTerminal {
    terminal: Entity<Terminal>,
    state: State,
    recording: crate::session_logs::Recording,
    messages: Rc<NativeI18n>,
    preferences: Entity<Appearance>,
    appearance: TerminalAppearance,
    show_font_settings: bool,
    serial: bool,
    pub(crate) telnet: Option<telnet::Target>,
    scroll: ScrollHandle,
    _cancel: DropGuard,
    _output: Task<()>,
}

impl LocalTerminal {
    pub(crate) fn connected(&self) -> bool {
        matches!(self.state, State::Running)
    }

    pub(crate) fn snippet_terminal(&self) -> &Entity<Terminal> {
        &self.terminal
    }

    pub(crate) fn new(
        source: Source,
        runtime: &Handle,
        messages: Rc<NativeI18n>,
        preferences: Entity<Appearance>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let defaults = terminal_preferences(cx);
        let mut appearance = TerminalAppearance {
            theme: defaults.theme,
            font_size: defaults.font_size,
        };
        let is_serial = matches!(source, Source::Serial(..));
        let mut telnet = None;
        let mut backspace = BackspaceMode::default();
        let ((commands, mut events, cancel), encoding, recording) = match source {
            Source::Telnet(target, login) => {
                let address = alumnus_sync_protocol::host_port(&target.host, target.port);
                let recording = crate::session_logs::Recording::start("Telnet", address, cx);
                appearance.theme = target.theme.unwrap_or(defaults.theme);
                backspace = target.backspace;
                let encoding = target.encoding;
                telnet = Some(target.clone());
                (
                    telnet::spawn(runtime, target, defaults.emulation, login),
                    encoding,
                    recording,
                )
            }
            Source::Shell(path) => {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let recording = crate::session_logs::Recording::start("Local", name, cx);
                (
                    local_pty::spawn(runtime, path),
                    TerminalEncoding::Utf8,
                    recording,
                )
            }
            Source::Serial(port, encoding, recording) => {
                (serial::spawn(runtime, port), encoding, recording)
            }
        };
        let terminal = cx.new(|cx| {
            Terminal::new(
                commands.clone(),
                &messages,
                appearance,
                backspace,
                encoding,
                cx,
            )
        });
        let output = cx.spawn_in(window, async move |this, cx| {
            let mut events_batch = Vec::with_capacity(32);
            while let Some(event) = events.recv().await {
                events_batch.push(event);
                while events_batch.len() < 32 {
                    match events.try_recv() {
                        Ok(event) => events_batch.push(event),
                        Err(_) => break,
                    }
                }
                let mut replies = ReplyBatch::default();
                let update = this.update_in(cx, |this, window, cx| {
                    let mut state_changed = false;
                    this.terminal.clone().update(cx, |terminal, cx| {
                        for event in events_batch.drain(..) {
                            match event {
                                Event::Started => {
                                    this.recording.connected();
                                    if let Some(target) = &this.telnet {
                                        crate::library_usage::record(vec![target.usage.clone()], cx);
                                    }
                                    this.state = State::Running;
                                    state_changed = true;
                                    terminal.set_connected(true, cx);
                                }
                                Event::Output(bytes) => {
                                    state_changed |= terminal.receive(&bytes, &mut replies, Some(&mut this.recording), window, cx);
                                }
                                Event::Disconnected => {
                                    this.recording.finish(None);
                                    this.state = State::Disconnected;
                                    state_changed = true;
                                    terminal.set_connected(false, cx);
                                }
                                Event::Exited(result) => {
                                    let outcome = match &result {
                                        Ok(status) if !this.serial => Some(this.text(tr!("shell_exit", status = status.exit_code()))),
                                        Ok(_) => None,
                                        Err(_) => Some(this.text(tr!("session_log_failed"))),
                                    };
                                    this.recording.finish(outcome);
                                    this.state = State::Exited(result);
                                    state_changed = true;
                                    terminal.set_connected(false, cx);
                                }
                            }
                        }
                        cx.notify();
                    });
                    if state_changed {
                        cx.notify();
                    }
                });
                if update.is_err() {
                    break;
                }
                if !replies.bytes.is_empty()
                    && matches!(
                        commands.try_send(Command::Input(replies.bytes)),
                        Err(tokio::sync::mpsc::error::TrySendError::Full(_))
                    )
                {
                    tracing::debug!(
                        "Dropped terminal query replies while the local terminal send queue was full"
                    );
                }
                if !events.is_empty() {
                    cx.background_executor()
                        .timer(Duration::from_millis(1))
                        .await;
                }
            }
        });
        Self {
            terminal,
            state: State::Starting,
            recording,
            messages,
            preferences,
            appearance,
            show_font_settings: false,
            serial: is_serial,
            telnet,
            scroll: ScrollHandle::new(),
            _cancel: cancel,
            _output: output,
        }
    }

    pub(crate) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal.read(cx).preferred_focus(cx).focus(window, cx);
    }

    pub(crate) fn is_serial(&self) -> bool {
        self.serial
    }

    pub(crate) fn tab_status(&self) -> SessionTabStatus {
        match &self.state {
            State::Starting => SessionTabStatus::Connecting,
            State::Exited(Err(_)) => SessionTabStatus::Failed,
            State::Running | State::Disconnected | State::Exited(Ok(_)) => SessionTabStatus::Idle,
        }
    }

    pub(crate) fn panel_content(&self, cx: &Context<Self>) -> AnyElement {
        appearance_rail_body(&self.scroll)
            .child(appearance_controls(
                self.appearance,
                self.show_font_settings,
                self.preferences.read(cx),
                &self.messages,
                |this: &mut Self, cx| {
                    this.show_font_settings = !this.show_font_settings;
                    cx.notify();
                },
                Self::set_appearance,
                cx,
            ))
            .into_any_element()
    }

    fn text(&self, message: impl Message) -> String {
        self.messages.format(&message)
    }

    fn set_appearance(&mut self, appearance: TerminalAppearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        self.terminal
            .update(cx, |terminal, cx| terminal.set_appearance(appearance, cx));
        cx.notify();
    }
}

impl Render for LocalTerminal {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let status = match &self.state {
            State::Starting if self.telnet.is_some() => {
                Some((self.text(tr!("telnet_connecting")), MUTED))
            }
            State::Disconnected => Some((self.text(tr!("telnet_closed")), MUTED)),
            State::Exited(Err(error)) if self.telnet.is_some() => Some((
                self.text(tr!("telnet_failed", reason = error.as_str())),
                ERROR,
            )),
            State::Starting if self.serial => Some((self.text(tr!("serial_opening")), MUTED)),
            State::Starting => Some((self.text(tr!("local_terminal_starting")), MUTED)),
            State::Running => None,
            State::Exited(Ok(status)) => Some((
                self.text(tr!("local_terminal_exited", code = status.exit_code())),
                MUTED,
            )),
            State::Exited(Err(error)) if self.serial => Some((
                self.text(tr!("serial_disconnected", reason = error.as_str())),
                ERROR,
            )),
            State::Exited(Err(error)) => Some((
                self.text(tr!("local_terminal_error", reason = error.as_str())),
                ERROR,
            )),
        };
        div()
            .id("local-terminal-screen")
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(self.appearance.colors().background))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .when_some(status, |body, (status, color)| {
                        body.child(
                            div()
                                .px_3()
                                .py_2()
                                .bg(CHROME.rgb())
                                .text_color(color.rgb())
                                .child(status),
                        )
                    })
                    .child(div().flex_1().min_h_0().child(self.terminal.clone())),
            )
    }
}
