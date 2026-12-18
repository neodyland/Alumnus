use std::{
    cell::RefCell,
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    grid::{Dimensions, Scroll},
    index::{Column, Point, Side},
    selection::{Selection, SelectionType},
    term::{
        ClipboardType, Config, Osc52, TermMode,
        cell::{Cell, Flags},
    },
    vte::ansi::{ClearMode, Handler, Processor},
};
use alumnus_client_core::ssh::{Command, TerminalSize};
use alumnus_sync_protocol::{BackspaceMode, TerminalEncoding};
use gpui::{
    App, Bounds, ClipboardItem, FocusHandle, Global, Keystroke, Pixels, PromptButton, PromptLevel,
    Task, Window, prelude::*, px,
};
use gpui_base::AutoScroll;
use mf2::native::NativeI18n;
use tokio::sync::{mpsc, oneshot};

use super::{
    appearance::{TerminalAppearance, index_color, rgb_channels},
    encoding::TerminalCodec,
    keyboard::Keyboard,
    keys::encode_key,
    mouse::Mouse,
};

pub(super) fn append_cell_text(text: &mut String, cell: &Cell) {
    if cell
        .flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
    {
        return;
    }
    if cell.flags.contains(Flags::HIDDEN) || cell.c == ' ' {
        text.push(' ');
    } else {
        text.push(cell.c);
        text.extend(cell.zerowidth().into_iter().flatten());
    }
}

fn select_buffer(term: &mut Term<Replies>) {
    let mut selection = Selection::new(
        SelectionType::Simple,
        Point::new(term.topmost_line(), Column(0)),
        Side::Left,
    );
    selection.update(
        Point::new(term.bottommost_line(), term.last_column()),
        Side::Right,
    );
    term.selection = Some(selection);
}

fn clear_history(term: &mut Term<Replies>, limit: usize, allow_copy: bool) {
    if term.mode().contains(TermMode::ALT_SCREEN) {
        // Scrollback belongs to the inactive primary grid. Swapping grids would erase the TUI.
        term.set_options(terminal_config(0, allow_copy));
        term.set_options(terminal_config(limit, allow_copy));
    } else {
        term.clear_screen(ClearMode::Saved);
    }
}

pub struct TerminalFont(pub gpui::Font);

impl TerminalFont {
    pub const DEFAULT_FAMILY: &str = if cfg!(windows) {
        "Consolas"
    } else if cfg!(target_os = "macos") {
        "Menlo"
    } else {
        "DejaVu Sans Mono"
    };
}

impl Global for TerminalFont {}

fn terminal_config(scrolling_history: usize, allow_copy: bool) -> Config {
    Config {
        scrolling_history,
        // Keyboard answers CSI ? u in order with the other PTY replies.
        kitty_keyboard: false,
        osc52: if allow_copy {
            Osc52::OnlyCopy
        } else {
            Osc52::Disabled
        },
        ..Config::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct GridSize {
    pub(super) columns: usize,
    pub(super) rows: usize,
    pub(super) width: u32,
    pub(super) height: u32,
}

pub const START_SIZE: TerminalSize = TerminalSize {
    columns: 80,
    rows: 24,
    width: 0,
    height: 0,
};

impl GridSize {
    pub(super) const INITIAL: Self = Self {
        columns: START_SIZE.columns as usize,
        rows: START_SIZE.rows as usize,
        width: 0,
        height: 0,
    };

    pub(super) fn from_viewport(
        viewport: gpui::Size<Pixels>,
        column_width: Pixels,
        row_height: f32,
    ) -> Self {
        Self {
            columns: ((viewport.width / column_width) as usize).clamp(2, 500),
            rows: ((viewport.height / px(row_height)) as usize).clamp(1, 250),
            width: f32::from(viewport.width).max(0.) as u32,
            height: f32::from(viewport.height).max(0.) as u32,
        }
    }

    pub(super) fn pty(self) -> TerminalSize {
        TerminalSize {
            columns: self.columns as u32,
            rows: self.rows as u32,
            width: self.width,
            height: self.height,
        }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

#[derive(Clone, Default)]
pub(super) struct Replies(Rc<RefCell<ReplyQueue>>);

#[derive(Default)]
struct ReplyQueue {
    events: Vec<Event>,
    bell: bool,
    title: Option<Option<String>>,
    clipboard: Option<String>,
}
const BELL_INTERVAL: Duration = Duration::from_millis(250);

const MAX_REPLY_EVENTS: usize = 64;
const MAX_REPLY_BYTES: usize = 4096;

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        match event {
            Event::Title(ref title) => {
                self.0.borrow_mut().title = Some(super::shell::clean_title(title));
                return;
            }
            Event::ResetTitle => {
                self.0.borrow_mut().title = Some(None);
                return;
            }
            _ => {}
        }
        if let Event::ClipboardStore(ClipboardType::Clipboard, text) = event {
            if text.len() <= 1024 * 1024 && !text.contains('\0') {
                self.0.borrow_mut().clipboard = Some(text);
            }
            return;
        }
        if matches!(event, Event::Bell) {
            self.0.borrow_mut().bell = true;
            return;
        }
        if matches!(
            event,
            Event::PtyWrite(_) | Event::ColorRequest(..) | Event::TextAreaSizeRequest(_)
        ) {
            let mut queue = self.0.borrow_mut();
            let replies = &mut queue.events;
            if replies.len() < MAX_REPLY_EVENTS
                && !matches!(&event, Event::PtyWrite(reply) if reply.len() > MAX_REPLY_BYTES)
            {
                replies.push(event);
            }
        }
    }
}

pub struct Terminal {
    pub focus: FocusHandle,
    focus_observers: Vec<gpui::Subscription>,
    focused: bool,
    pending_focus: Option<Task<()>>,
    pub(super) sender: mpsc::Sender<Command>,
    pub(super) pending_resize: Option<Task<()>>,
    pub(super) term: Term<Replies>,
    pub(super) replies: Replies,
    pub(super) parser: Processor,
    sync_timer: Option<Task<()>>,
    pub(super) keyboard: Keyboard,
    #[cfg(windows)]
    keypad_tracker: Option<super::keypad::Tracker>,
    pub(super) codec: TerminalCodec,
    pub(super) grid: GridSize,
    pub(super) viewport: Bounds<Pixels>,
    pub(super) column_width: Pixels,
    pub(super) mouse: Mouse,
    pub(super) shared: Option<super::agent::Shared>,
    pub(super) search: super::search::Search,
    pub(super) shell: super::shell::Shell,
    pub(super) shell_labels: super::shell::Labels,
    pub(super) scroll_pixels: f32,
    pub(super) selection_scroll: AutoScroll,
    pub(super) selection_scroll_pixels: f32,
    pub(super) marked: String,
    pub(super) marked_selection: Range<usize>,
    pub(super) connected: bool,
    pub(super) editing_input: bool,
    input_sent: bool,
    history_prompt: Option<super::history::Prompt>,
    pub(super) input_issue: Option<InputIssue>,
    pub(super) busy_text: String,
    pub(super) unmappable_text: String,
    pub(super) paste_prompt: [String; 4],
    pub(super) link_prompt: [String; 3],
    pub(super) appearance: TerminalAppearance,
    pub(super) backspace: BackspaceMode,
    scrollback_limit: usize,
    allow_copy: bool,
    last_bell: Option<Instant>,
    cursor_timer: Option<Task<()>>,
    pub(super) cursor_off: bool,
}

pub(super) enum InputIssue {
    Busy,
    Unmappable,
}

impl Terminal {
    pub fn new(
        sender: mpsc::Sender<Command>,
        messages: &NativeI18n,
        appearance: TerminalAppearance,
        backspace: BackspaceMode,
        encoding: TerminalEncoding,
        cx: &mut Context<Self>,
    ) -> Self {
        let grid = GridSize::INITIAL;
        let replies = Replies::default();
        let preferences = crate::appearance::terminal_preferences(cx);
        let scrollback_limit = preferences.scrollback_limit();
        let allow_copy = preferences.allow_osc52_copy;
        Self {
            focus: cx.focus_handle(),
            focused: false,
            pending_focus: None,
            focus_observers: Vec::new(),
            sender,
            pending_resize: None,
            term: Term::new(
                terminal_config(scrollback_limit, allow_copy),
                &grid,
                replies.clone(),
            ),
            replies,
            parser: Processor::new(),
            sync_timer: None,
            keyboard: Keyboard::default(),
            #[cfg(windows)]
            keypad_tracker: None,
            codec: TerminalCodec::new(encoding),
            grid,
            viewport: Bounds::default(),
            column_width: px(8.),
            mouse: Mouse::default(),
            shared: None,
            search: super::search::Search::new(messages),
            shell: Default::default(),
            shell_labels: super::shell::Labels::new(messages),
            scroll_pixels: 0.,
            selection_scroll: AutoScroll::default(),
            selection_scroll_pixels: 0.,
            marked: String::new(),
            marked_selection: 0..0,
            connected: false,
            editing_input: false,
            input_sent: false,
            history_prompt: None,
            input_issue: None,
            busy_text: messages.format(&crate::tr!("terminal_input_full")),
            unmappable_text: messages.format(&crate::tr!("terminal_encoding_unmappable")),
            link_prompt: [
                messages.format(&crate::tr!("terminal_link_title")),
                messages.format(&crate::tr!("cancel")),
                messages.format(&crate::tr!("terminal_link_open")),
            ],
            paste_prompt: [
                messages.format(&crate::tr!("terminal_paste_title")),
                messages.format(&crate::tr!("terminal_paste_confirmation")),
                messages.format(&crate::tr!("cancel")),
                messages.format(&crate::tr!("terminal_paste_confirm")),
            ],
            appearance,
            backspace,
            scrollback_limit,
            allow_copy,
            last_bell: None,
            cursor_timer: None,
            cursor_off: false,
        }
    }

    pub fn set_appearance(&mut self, appearance: TerminalAppearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    pub(super) fn reset_blink(&mut self) {
        self.cursor_timer = None;
        self.cursor_off = false;
    }

    pub(super) fn update_blink(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.connected
            || !self.focus.is_focused(window)
            || !window.is_window_active()
            || !self.term.cursor_style().blinking
            || !self.term.mode().contains(TermMode::SHOW_CURSOR)
            || cx.reduce_motion()
            || !self.marked.is_empty()
        {
            self.reset_blink();
        } else if self.cursor_timer.is_none() {
            let clock = cx.background_executor().clone();
            self.cursor_timer = Some(cx.spawn(async move |terminal, cx| {
                clock.timer(Duration::from_millis(550)).await;
                let _ = terminal.update(cx, |terminal, cx| {
                    terminal.cursor_timer = None;
                    terminal.cursor_off = !terminal.cursor_off;
                    cx.notify();
                });
            }));
        }
    }

    pub fn set_connected(&mut self, connected: bool, cx: &mut Context<Self>) {
        if connected {
            self.send_resize(cx);
        } else {
            if self.connected {
                self.parser.advance(&mut self.term, self.codec.finish());
                if self.parser.sync_timeout().sync_timeout().is_some() {
                    self.parser.stop_sync(&mut self.term);
                }
                self.sync_timer = None;
                self.search.invalidate();
            }
            self.pending_resize = None;
            self.pending_focus = None;
            self.keyboard = Keyboard::default();
            self.shell = Default::default();
            self.mouse = Mouse::default();
            self.input_issue = None;
            self.editing_input = false;
            self.history_prompt = None;
            self.marked.clear();
            self.marked_selection = 0..0;
        }
        self.reset_blink();
        self.connected = connected;
        self.update_keypad_tracker();
        cx.notify();
    }

    fn schedule_sync_timeout(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(deadline) = self.parser.sync_timeout().sync_timeout() else {
            self.sync_timer = None;
            return;
        };
        // More output must not postpone the deadline. A new begin sequence can extend it.
        if self.sync_timer.is_some() {
            return;
        }
        let clock = cx.background_executor().clone();
        self.sync_timer = Some(cx.spawn_in(window, async move |terminal, cx| {
            clock
                .timer(deadline.saturating_duration_since(Instant::now()))
                .await;
            let _ = terminal.update_in(cx, |terminal, window, cx| {
                terminal.sync_timer = None;
                let mut replies = Vec::new();
                if terminal.receive(&[], &mut replies, None, window, cx) {
                    cx.refresh_windows();
                }
                if !replies.is_empty() {
                    let _ = terminal.sender.try_send(Command::Input(replies));
                }
                cx.notify();
            });
        }));
    }

    pub fn receive(
        &mut self,
        bytes: &[u8],
        response: &mut Vec<u8>,
        recording: Option<&mut crate::session_logs::Recording>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.update_options(cx);
        self.search.invalidate();
        let previous_mode = *self.term.mode();
        let cursor = (self.term.grid().cursor.point, self.term.cursor_style());
        self.shell.expire_sync(
            &mut self.term,
            &mut self.parser,
            Instant::now(),
            self.scrollback_limit,
        );
        let decoded = self.codec.decode(bytes);
        if let Some(shared) = &mut self.shared {
            shared.append(decoded);
        }
        if let Some(recording) = recording {
            recording.output(decoded, cx);
        }
        self.keyboard.advance(decoded, |chunk, reply, control| {
            self.shell.advance(
                &mut self.term,
                &mut self.parser,
                chunk,
                control,
                self.scrollback_limit,
            );
            if let Some(reply) = reply {
                self.replies.send_event(Event::PtyWrite(reply));
            }
        });
        self.schedule_sync_timeout(window, cx);
        self.update_keypad_tracker();
        if cursor != (self.term.grid().cursor.point, self.term.cursor_style()) {
            self.reset_blink();
        }
        if (previous_mode ^ *self.term.mode())
            .intersects(TermMode::MOUSE_MODE | TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
            && !self.term.mode().intersects(TermMode::MOUSE_MODE)
        {
            self.mouse = Mouse::default();
        }
        if self.term.mode().contains(TermMode::ALT_SCREEN)
            || self
                .history_prompt
                .as_ref()
                .is_some_and(|prompt| prompt.is_empty_at_cursor(&self.term))
        {
            self.editing_input = false;
            self.history_prompt = None;
        }
        let replies = self.replies.0.take();
        if !self.term.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.pending_focus = None;
        }
        if self.allow_copy
            && self.focus.is_focused(window)
            && window.is_window_active()
            && let Some(text) = replies.clipboard
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        if crate::appearance::terminal_preferences(cx).bell_sound
            && self
                .last_bell
                .is_none_or(|last| last.elapsed() >= BELL_INTERVAL)
            && replies.bell
        {
            window.play_system_bell();
            self.last_bell = Some(Instant::now());
        }
        for event in replies.events {
            let reply = match event {
                Event::PtyWrite(reply) => reply,
                Event::ColorRequest(index, format) => {
                    let color = self.term.colors()[index].unwrap_or_else(|| {
                        rgb_channels(index_color(index, &self.appearance.colors()))
                    });
                    format(color)
                }
                Event::TextAreaSizeRequest(format) => format(WindowSize {
                    num_cols: self.grid.columns as u16,
                    num_lines: self.grid.rows as u16,
                    cell_width: f32::from(self.column_width).round() as u16,
                    cell_height: self.appearance.row_height() as u16,
                }),
                _ => continue,
            };
            if reply.len() <= MAX_REPLY_BYTES - response.len() {
                response.extend_from_slice(reply.as_bytes());
            }
        }
        self.shell.update_title(replies.title)
    }

    pub(super) fn observe_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_observers.is_empty() {
            self.focused = self.focus.is_focused(window) && window.is_window_active();
            self.update_keypad_tracker();
            self.keyboard.reset_modifiers(window.modifiers());
            self.focus_observers = vec![
                cx.on_focus(&self.focus, window, Self::focus_changed),
                cx.on_blur(&self.focus, window, Self::focus_changed),
                cx.observe_window_activation(window, Self::focus_changed),
            ];
        }
    }

    fn focus_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focus.is_focused(window) && window.is_window_active();
        if self.focused == focused {
            return;
        }
        self.focused = focused;
        self.update_keypad_tracker();
        if !focused {
            self.deactivate();
        } else {
            self.keyboard.reset_modifiers(window.modifiers());
        }
        if self.connected && self.term.mode().contains(TermMode::FOCUS_IN_OUT) {
            // Focus notifications must not suppress startup snippets.
            let bytes = if focused { b"\x1b[I" } else { b"\x1b[O" };
            self.pending_focus = None;
            if let Err(mpsc::error::TrySendError::Full(command)) =
                self.sender.try_send(Command::Input(bytes.to_vec()))
            {
                let sender = self.sender.clone();
                self.pending_focus = Some(cx.spawn(async move |_, _| {
                    let _ = sender.send(command).await;
                }));
            }
        }
        cx.notify();
    }

    pub(super) fn update_options(&mut self, cx: &App) {
        let preferences = crate::appearance::terminal_preferences(cx);
        let limit = preferences.scrollback_limit();
        if self.scrollback_limit != limit || self.allow_copy != preferences.allow_osc52_copy {
            self.scrollback_limit = limit;
            self.allow_copy = preferences.allow_osc52_copy;
            if limit < self.term.history_size() {
                self.search.invalidate();
                self.shell.trim(limit);
                self.term.selection = None;
                self.selection_scroll.stop();
            }
            self.term
                .set_options(terminal_config(limit, self.allow_copy));
        }
    }

    pub(super) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selection_scroll.stop();
        select_buffer(&mut self.term);
        if crate::appearance::terminal_preferences(cx).copy_on_selection {
            self.copy(cx);
        }
        cx.notify();
    }

    pub(super) fn clear_scrollback(&mut self, cx: &mut Context<Self>) {
        self.selection_scroll.stop();
        clear_history(&mut self.term, self.scrollback_limit, self.allow_copy);
        self.shell.trim(0);
        self.search.invalidate();
        self.search.reset();
        cx.notify();
    }

    pub(super) fn reset_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deactivate();
        self.sync_timer = None;
        self.pending_focus = None;
        self.parser = Processor::new();
        self.codec.reset();
        self.keyboard = Keyboard::default();
        self.keyboard.reset_modifiers(window.modifiers());
        self.replies.0.take();
        self.term = Term::new(
            terminal_config(self.scrollback_limit, self.allow_copy),
            &self.grid,
            self.replies.clone(),
        );
        self.shell = Default::default();
        self.update_keypad_tracker();
        self.history_prompt = None;
        self.scroll_pixels = 0.;
        self.selection_scroll_pixels = 0.;
        self.marked.clear();
        self.marked_selection = 0..0;
        self.input_issue = None;
        self.close_search(window, cx);
        cx.refresh_windows();
    }

    pub fn copy(&self, cx: &App) -> bool {
        if let Some(selection) = self
            .term
            .selection_to_string()
            .filter(|text| !text.is_empty())
        {
            cx.write_to_clipboard(ClipboardItem::new_string(selection));
            true
        } else {
            false
        }
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(text, window, cx);
        }
    }

    pub(crate) fn paste_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if !self.connected {
            return;
        }
        if !self.term.mode().contains(TermMode::BRACKETED_PASTE) && text.contains(['\r', '\n']) {
            let [title, detail, cancel, paste] = &self.paste_prompt;
            let answer = window.prompt(
                PromptLevel::Warning,
                title,
                Some(detail),
                &[
                    PromptButton::cancel(cancel.clone()),
                    PromptButton::ok(paste.clone()),
                ],
                cx,
            );
            cx.spawn(async move |terminal, cx| {
                if answer.await == Ok(1) {
                    let _ = terminal.update(cx, |terminal, cx| terminal.send_paste(&text, cx));
                }
            })
            .detach();
        } else {
            self.send_paste(&text, cx);
        }
    }

    pub(super) fn send_paste(&mut self, text: &str, cx: &mut Context<Self>) {
        let safe = sanitize_paste(text);
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            self.send_text(
                &format!("\x1b[200~{safe}\x1b[201~"),
                (!safe.is_empty()).then_some(true),
                cx,
            );
        } else {
            let text = safe.replace("\r\n", "\r").replace('\n', "\r");
            self.send_text(&text, Some(!text.ends_with('\r')), cx);
        }
    }

    pub(super) fn type_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let encoded = self.keyboard.committed_text(text);
        self.send_text(encoded.as_deref().unwrap_or(text), Some(true), cx);
    }

    fn send_text(&mut self, text: &str, editing: Option<bool>, cx: &mut Context<Self>) -> bool {
        self.send_input(text, editing, None, cx)
    }

    pub(super) fn send_input(
        &mut self,
        text: &str,
        editing: Option<bool>,
        written: Option<oneshot::Sender<()>>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.connected && !text.is_empty() {
            let Some(bytes) = self.codec.encode(text) else {
                self.input_issue = Some(InputIssue::Unmappable);
                cx.notify();
                return false;
            };
            let prompt = if editing == Some(true) && !self.editing_input {
                super::history::Prompt::at_cursor(&self.term)
            } else {
                None
            };
            self.reset_blink();
            self.shell.follow_latest();
            self.term.scroll_display(Scroll::Bottom);
            self.term.selection = None;
            self.selection_scroll.stop();
            let command = match written {
                Some(written) => Command::InputWithReceipt { bytes, written },
                None => Command::Input(bytes),
            };
            let sent = self.queue_input(command, cx);
            if sent && let Some(editing) = editing {
                if !editing {
                    if matches!(text, "\r" | "\n")
                        && let Some(command) = self
                            .history_prompt
                            .as_ref()
                            .and_then(|prompt| prompt.command(&self.term))
                    {
                        super::history::record(&command, cx);
                    }
                    self.history_prompt = None;
                } else if prompt.is_some() {
                    self.history_prompt = prompt;
                }
                self.editing_input = editing && !self.term.mode().contains(TermMode::ALT_SCREEN);
            }
            cx.notify();
            return sent;
        }
        false
    }

    pub(super) fn queue_input(&mut self, command: Command, cx: &mut Context<Self>) -> bool {
        let sent = self.sender.try_send(command);
        self.input_sent |= sent.is_ok();
        let busy = matches!(sent, Err(mpsc::error::TrySendError::Full(_)));
        if busy != self.input_issue.is_some() {
            cx.notify();
        }
        self.input_issue = busy.then_some(InputIssue::Busy);
        sent.is_ok()
    }

    pub(crate) fn can_run_snippet(&self) -> bool {
        self.connected && !self.editing_input && !self.term.mode().contains(TermMode::ALT_SCREEN)
    }

    pub(crate) fn run_startup_snippet(&mut self, script: &str, cx: &mut Context<Self>) -> bool {
        !self.input_sent && self.run_snippet(script, None, cx)
    }

    pub(crate) fn can_paste_snippet(&self) -> bool {
        self.connected
    }

    pub(crate) fn paste_snippet(&mut self, script: &str, cx: &mut Context<Self>) -> bool {
        let script = sanitize_paste(script);
        if !self.connected || script.trim().is_empty() {
            return false;
        }
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            self.send_text(&format!("\x1b[200~{script}\x1b[201~"), Some(true), cx)
        } else {
            let script = script.trim_end_matches(['\r', '\n']);
            !script.contains(['\r', '\n']) && self.send_text(script, Some(true), cx)
        }
    }

    pub(crate) fn run_snippet(
        &mut self,
        script: &str,
        written: Option<oneshot::Sender<()>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let script = sanitize_paste(script);
        if !self.can_run_snippet() || script.trim().is_empty() {
            return false;
        }
        let script = script.trim_end_matches(['\r', '\n']);
        let text = if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            format!("\x1b[200~{script}\x1b[201~\r")
        } else {
            format!("{}\r", script.replace("\r\n", "\r").replace('\n', "\r"))
        };
        if self.send_input(&text, Some(false), written, cx) {
            super::history::record(script, cx);
            true
        } else {
            false
        }
    }

    pub(super) fn send_resize(&mut self, cx: &mut Context<Self>) {
        self.pending_resize = None;
        if let Err(mpsc::error::TrySendError::Full(command)) =
            self.sender.try_send(Command::Resize(self.grid.pty()))
        {
            let sender = self.sender.clone();
            self.pending_resize = Some(cx.spawn(async move |_, _| {
                let _ = sender.send(command).await;
            }));
        }
    }

    fn distinguishes_keypad(&self) -> bool {
        self.term.mode().contains(TermMode::APP_KEYPAD) || self.keyboard.distinguishes_keypad()
    }

    fn update_keypad_tracker(&mut self) {
        #[cfg(windows)]
        {
            let active = self.connected && self.focused && self.distinguishes_keypad();
            if active != self.keypad_tracker.is_some() {
                self.keypad_tracker = active.then(super::keypad::Tracker::new);
            }
        }
    }

    fn keypad_key(&self, key: &Keystroke) -> Option<Keystroke> {
        if self.distinguishes_keypad() {
            super::keypad::normalize(key)
        } else {
            None
        }
    }

    pub(super) fn key_up(&mut self, key: &Keystroke, caps: bool, cx: &mut Context<Self>) -> bool {
        let keypad = self.keypad_key(key);
        let key = keypad.as_ref().unwrap_or(key);
        if self.connected
            && let Some(text) = self.keyboard.release(key, caps)
        {
            self.queue_input(Command::Input(text.into_bytes()), cx);
            return true;
        }
        false
    }

    pub(super) fn key_down(
        &mut self,
        event: &gpui::KeyDownEvent,
        caps: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let keypad = self
            .keypad_key(&event.keystroke)
            .map(|keystroke| gpui::KeyDownEvent {
                keystroke,
                is_held: event.is_held,
                prefer_character_input: false,
            });
        let event = keypad.as_ref().unwrap_or(event);
        let key = &event.keystroke;
        let modifiers = key.modifiers;
        if !event.prefer_character_input
            && modifiers.shift
            && !modifiers.control
            && !modifiers.alt
            && !self.term.mode().contains(TermMode::ALT_SCREEN)
        {
            let scroll = match key.key.as_str() {
                "pageup" => Some(Scroll::PageUp),
                "pagedown" => Some(Scroll::PageDown),
                _ => None,
            };
            if let Some(scroll) = scroll {
                self.term.scroll_display(scroll);
                cx.notify();
                return true;
            }
        }
        if !self.marked.is_empty() || !self.connected {
            return false;
        }
        let encoded = self.keyboard.encode_down(event, caps);
        if event.prefer_character_input && encoded.is_none() {
            return false;
        }
        let enhanced = encoded.is_some();
        if let Some(text) = encoded.or_else(|| encode_key(key, *self.term.mode(), self.backspace)) {
            let symbol = key.key.as_str();
            let editing = if !modifiers.alt
                && (matches!(symbol, "enter" | "kp_enter")
                    || modifiers.control && matches!(symbol, "c" | "j" | "m"))
            {
                Some(false)
            } else if matches!(symbol, "up" | "down" | "tab")
                || modifiers.control && matches!(symbol, "r" | "y")
            {
                // History and completion can fill an editable line without any typed text.
                Some(true)
            } else if key.key_char.is_some() && !modifiers.control && !modifiers.alt {
                Some(true)
            } else {
                None
            };
            if self.send_text(&text, editing, cx) && enhanced {
                self.keyboard.remember_press(key);
            }
            return true;
        }
        false
    }
}

fn sanitize_paste(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\t' | '\n' | '\r'))
        .collect()
}

#[cfg(test)]
pub(super) fn screen(text: &str, columns: usize, rows: usize) -> Term<Replies> {
    let size = GridSize {
        columns,
        rows,
        width: 0,
        height: 0,
    };
    let mut term = Term::new(Config::default(), &size, Replies::default());
    let mut parser: Processor = Processor::new();
    parser.advance(&mut term, text.as_bytes());
    term
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{index::Column, term::cell::Flags};

    #[test]
    fn buffer_selection_and_scroll_clear_include_scrolled_off_rows() {
        let grid = GridSize {
            columns: 6,
            rows: 2,
            width: 0,
            height: 0,
        };
        let mut term = Term::new(terminal_config(20, false), &grid, Replies::default());
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"old\r\nabc\r\ndef");
        term.scroll_display(Scroll::Top);
        select_buffer(&mut term);
        assert_eq!(
            term.selection_to_string().unwrap().trim_end(),
            "old\nabc\ndef"
        );
        clear_history(&mut term, 20, false);
        assert_eq!(term.grid().display_offset(), 0);
        assert!(term.selection.is_none());
        select_buffer(&mut term);
        assert_eq!(term.selection_to_string().unwrap().trim_end(), "abc\ndef");
        parser.advance(&mut term, b"\r\nghi\x1b[?1049h\x1b[Happ");
        clear_history(&mut term, 20, false);
        assert_eq!(term.grid()[term.topmost_line()][Column(0)].c, 'a');
        parser.advance(&mut term, b"\x1b[?1049l");
        assert_eq!(term.history_size(), 0);
        parser.advance(&mut term, b"\r\njkl");
        assert_eq!(term.history_size(), 1);
    }

    #[test]
    fn osc_title_changes_are_coalesced_and_empty_titles_restore_the_host_name() {
        let grid = GridSize {
            columns: 20,
            rows: 4,
            width: 0,
            height: 0,
        };
        let replies = Replies::default();
        let mut term = Term::new(Config::default(), &grid, replies.clone());
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"\x1b]0;first\x07\x1b]2;build");
        assert_eq!(replies.0.take().title, Some(Some("first".into())));
        parser.advance(&mut term, b";log\x1b\\");
        assert_eq!(replies.0.take().title, Some(Some("build;log".into())));
        parser.advance(&mut term, b"\x1b]0;one\x07\x1b]2;\x07");
        assert_eq!(replies.0.take().title, Some(None));
    }

    #[test]
    fn osc52_requires_opt_in_and_never_returns_clipboard_contents() {
        let grid = GridSize {
            columns: 80,
            rows: 24,
            width: 0,
            height: 0,
        };
        let replies = Replies::default();
        let mut term = Term::new(terminal_config(0, false), &grid, replies.clone());
        let mut parser: Processor = Processor::new();
        for enabled in [false, true, false] {
            term.set_options(terminal_config(0, enabled));
            parser.advance(&mut term, b"\x1b]52;c;aGVs");
            parser.advance(&mut term, b"bG8=\x07\x1b]52;c;?\x1b\\");
            let queue = replies.0.take();
            assert_eq!(queue.clipboard.as_deref(), enabled.then_some("hello"));
            assert!(queue.events.is_empty());
        }
    }

    #[test]
    fn snippet_text_strips_terminal_controls_and_preserves_line_breaks() {
        assert_eq!(
            sanitize_paste("one\x1b\x03\x1c\x1a\x04\u{009b}\ntwo\tthree\r\n"),
            "one\ntwo\tthree\r\n"
        );
    }

    #[test]
    pub(super) fn cjk_text_consumes_two_columns_without_displacing_the_cursor() {
        let geometry = GridSize {
            columns: 8,
            rows: 2,
            width: 0,
            height: 0,
        };
        let mut terminal = Term::new(Config::default(), &geometry, Replies::default());
        let mut parser = Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new();
        parser.advance(&mut terminal, "A中B".as_bytes());
        let content = terminal.renderable_content();
        let cells: Vec<_> = content.display_iter.take(4).collect();
        assert_eq!(cells[1].cell.c, '中');
        assert!(cells[1].cell.flags.contains(Flags::WIDE_CHAR));
        assert!(cells[2].cell.flags.contains(Flags::WIDE_CHAR_SPACER));
        assert_eq!(cells[3].cell.c, 'B');
        assert_eq!(content.cursor.point.column, Column(4));
    }
}
