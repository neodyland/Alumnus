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
    term::{Config, Osc52, TermMode},
    vte::ansi::Processor,
};
use alumnus_client_core::ssh::{Command, TerminalSize};
use alumnus_sync_protocol::{BackspaceMode, TerminalEncoding};
use gpui::{
    App, Bounds, ClipboardItem, FocusHandle, Global, Keystroke, Pixels, PromptButton, PromptLevel,
    SharedString, Task, Window, prelude::*, px,
};
use gpui_base::AutoScroll;
use mf2::native::NativeI18n;
use tokio::sync::{mpsc, oneshot};

use super::{
    appearance::TerminalAppearance,
    encoding::TerminalCodec,
    keys::encode_key,
    mouse::Mouse,
    render::{index_color, rgb_channels},
};

pub struct TerminalFont(pub Option<SharedString>);

impl Global for TerminalFont {}

fn terminal_config(scrolling_history: usize) -> Config {
    Config {
        scrolling_history,
        osc52: Osc52::Disabled,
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
}
const BELL_INTERVAL: Duration = Duration::from_millis(250);

const MAX_REPLY_EVENTS: usize = 64;
const MAX_REPLY_BYTES: usize = 4096;

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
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
    pub(super) sender: mpsc::Sender<Command>,
    pub(super) pending_resize: Option<Task<()>>,
    pub(super) term: Term<Replies>,
    pub(super) replies: Replies,
    pub(super) parser: Processor,
    pub(super) codec: TerminalCodec,
    pub(super) grid: GridSize,
    pub(super) viewport: Bounds<Pixels>,
    pub(super) column_width: Pixels,
    pub(super) mouse: Mouse,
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
    pub(super) appearance: TerminalAppearance,
    pub(super) backspace: BackspaceMode,
    scrollback_limit: usize,
    last_bell: Option<Instant>,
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
        let grid = GridSize {
            columns: START_SIZE.columns as usize,
            rows: START_SIZE.rows as usize,
            width: 0,
            height: 0,
        };
        let replies = Replies::default();
        let scrollback_limit = crate::appearance::terminal_preferences(cx).scrollback_limit();
        Self {
            focus: cx.focus_handle(),
            sender,
            pending_resize: None,
            term: Term::new(terminal_config(scrollback_limit), &grid, replies.clone()),
            replies,
            parser: Processor::new(),
            codec: TerminalCodec::new(encoding),
            grid,
            viewport: Bounds::default(),
            column_width: px(8.),
            mouse: Mouse::default(),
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
            paste_prompt: [
                messages.format(&crate::tr!("terminal_paste_title")),
                messages.format(&crate::tr!("terminal_paste_confirmation")),
                messages.format(&crate::tr!("cancel")),
                messages.format(&crate::tr!("terminal_paste_confirm")),
            ],
            appearance,
            backspace,
            scrollback_limit,
            last_bell: None,
        }
    }

    pub fn set_appearance(&mut self, appearance: TerminalAppearance, cx: &mut Context<Self>) {
        self.appearance = appearance;
        cx.notify();
    }

    pub fn set_connected(&mut self, connected: bool, cx: &mut Context<Self>) {
        if connected {
            self.send_resize(cx);
        } else {
            if self.connected {
                self.parser.advance(&mut self.term, self.codec.finish());
            }
            self.pending_resize = None;
            self.mouse = Mouse::default();
            self.input_issue = None;
            self.editing_input = false;
            self.history_prompt = None;
            self.marked.clear();
            self.marked_selection = 0..0;
        }
        self.connected = connected;
        cx.notify();
    }

    pub fn receive(&mut self, bytes: &[u8], response: &mut Vec<u8>, window: &Window, cx: &App) {
        self.update_scrollback(cx);
        self.parser
            .advance(&mut self.term, self.codec.decode(bytes));
        if !self.term.mode().intersects(TermMode::MOUSE_MODE) {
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
    }

    pub(super) fn update_scrollback(&mut self, cx: &App) {
        let limit = crate::appearance::terminal_preferences(cx).scrollback_limit();
        if self.scrollback_limit != limit {
            self.scrollback_limit = limit;
            if limit < self.term.history_size() {
                self.term.selection = None;
                self.selection_scroll.stop();
            }
            self.term.set_options(terminal_config(limit));
        }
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
        self.send_text(text, Some(true), cx);
    }

    fn send_text(&mut self, text: &str, editing: Option<bool>, cx: &mut Context<Self>) -> bool {
        self.send_input(text, editing, None, cx)
    }

    fn send_input(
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

    pub(super) fn key(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        let modifiers = key.modifiers;
        if modifiers.shift && !modifiers.control && !modifiers.alt {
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
        if let Some(text) = encode_key(key, *self.term.mode(), self.backspace) {
            let symbol = key.key.as_str();
            let editing = if !modifiers.alt
                && (symbol == "enter" || modifiers.control && matches!(symbol, "c" | "j" | "m"))
            {
                Some(false)
            } else if matches!(symbol, "up" | "down" | "tab")
                || modifiers.control && matches!(symbol, "r" | "y")
            {
                // History and completion can fill an editable line without any typed text.
                Some(true)
            } else {
                None
            };
            self.send_text(&text, editing, cx);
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
mod tests {
    use super::*;
    use alacritty_terminal::{index::Column, term::cell::Flags};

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
