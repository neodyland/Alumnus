use std::collections::VecDeque;

use alacritty_terminal::{
    Term,
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::{TermMode, cell::Flags},
    vte::ansi::Processor,
};
use gpui::{Window, div, prelude::*, px};
use gpui_component::{Disableable as _, button::ButtonVariants as _, tooltip::Tooltip};
use gpui_kit_assets::IconName;
use mf2::native::NativeI18n;
use percent_encoding::percent_decode_str;

use super::{
    Terminal,
    emulator::{GridSize, Replies},
};
use crate::{tr, ui};

const MAX_COMMANDS: usize = 1024;

pub(super) fn clean_title(value: &str) -> Option<String> {
    let title: String = value
        .trim()
        .chars()
        .filter(|&c| !ui::unsafe_display_char(c))
        .take(160)
        .collect();
    (!title.trim().is_empty()).then_some(title)
}

fn directory(value: &[u8]) -> Option<String> {
    let value = str::from_utf8(value).ok()?;
    if !value.starts_with("file://") || value.chars().any(ui::unsafe_display_char) {
        return None;
    }
    let url = url::Url::parse(value).ok()?;
    if url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let path = percent_decode_str(url.path()).decode_utf8().ok()?;
    (path.starts_with('/') && !path.chars().any(ui::unsafe_display_char)).then(|| path.into_owned())
}

pub(super) enum Control {
    Directory(Option<String>),
    Prompt,
    Input,
    Output,
    Done(Option<i32>),
    Screen,
    Keypad(bool),
    Clear,
    Reset,
}

impl Control {
    pub(super) fn parse(params: &[&[u8]]) -> Option<Self> {
        match params {
            [b"7", parts @ ..] if parts.iter().map(|s| s.len()).sum::<usize>() <= 4096 => {
                Some(Self::Directory(directory(&parts.join(&b';'))))
            }
            [b"133", b"A", ..] => Some(Self::Prompt),
            [b"133", b"B", ..] => Some(Self::Input),
            [b"133", b"C", ..] => Some(Self::Output),
            [b"133", b"D", rest @ ..] => Some(Self::Done(
                rest.first()
                    .and_then(|s| str::from_utf8(s).ok()?.parse().ok()),
            )),
            _ => None,
        }
    }
}

struct Command {
    start: Point,
    output: Point,
    end: Option<Point>,
    status: Option<i32>,
}

impl Command {
    fn output_selection(&self) -> Option<Selection> {
        let end = self.end.filter(|&end| end > self.output)?;
        let mut selection = Selection::new(SelectionType::Simple, self.output, Side::Left);
        selection.update(end, Side::Left);
        Some(selection)
    }
}

#[derive(Default)]
pub(super) struct Shell {
    title: Option<String>,
    directory: Option<String>,
    prompt: Option<Point>,
    commands: VecDeque<Command>,
    current: Option<usize>,
}

impl Shell {
    pub(super) fn update_title(&mut self, title: Option<Option<String>>) -> bool {
        if let Some(title) = title
            && self.title != title
        {
            self.title = title;
            return true;
        }
        false
    }

    pub(super) fn follow_latest(&mut self) {
        self.current = None;
    }

    fn shift(&mut self, lines: i32) {
        if lines == 0 {
            return;
        }
        if let Some(prompt) = &mut self.prompt {
            prompt.line += lines;
        }
        for command in &mut self.commands {
            command.start.line += lines;
            command.output.line += lines;
            if let Some(end) = &mut command.end {
                end.line += lines;
            }
        }
    }

    pub(super) fn trim(&mut self, history: usize) {
        let top = Point::new(Line(-(history as i32)), Column(0));
        while self.commands.len() > MAX_COMMANDS
            || self
                .commands
                .front()
                .is_some_and(|c| c.end.is_some_and(|p| p < top))
        {
            self.commands.pop_front();
            self.current = self.current.and_then(|i| i.checked_sub(1));
        }
        if let Some(first) = self.commands.front_mut() {
            first.start = first.start.max(top);
            first.output = first.output.max(top);
        }
        self.prompt = self.prompt.filter(|p| *p >= top);
    }

    fn finish(&mut self, cursor: Point, status: Option<i32>) {
        if let Some(command) = self.commands.back_mut()
            && command.end.is_none()
        {
            command.end = Some(cursor);
            command.status = status;
        }
    }

    fn mark(&mut self, control: Control, cursor: Point) {
        match control {
            Control::Directory(directory) => self.directory = directory,
            Control::Prompt => {
                self.finish(cursor, None);
                self.prompt = Some(cursor);
            }
            Control::Input => {
                self.prompt.get_or_insert(cursor);
            }
            Control::Output => {
                self.finish(cursor, None);
                let start = self.prompt.take().unwrap_or(cursor).min(cursor);
                self.commands.push_back(Command {
                    start,
                    output: cursor,
                    end: None,
                    status: None,
                });
            }
            Control::Done(status) => self.finish(cursor, status),
            Control::Clear | Control::Screen | Control::Reset | Control::Keypad(_) => {}
        }
    }

    pub(super) fn advance(
        &mut self,
        term: &mut Term<Replies>,
        parser: &mut Processor,
        chunk: &[u8],
        control: Option<Control>,
        limit: usize,
    ) {
        // VTE recognizes DECKPAM/DECKPNM but not their DEC private mode 66 equivalents.
        let keypad = match &control {
            Some(Control::Keypad(enabled)) => Some(*enabled),
            _ => None,
        };
        self.track_output(term, control, limit, |term| {
            parser.advance(term, chunk);
            if let Some(enabled) = keypad {
                parser.advance(term, if enabled { b"\x1b=" } else { b"\x1b>" });
            }
        });
    }

    pub(super) fn expire_sync(
        &mut self,
        term: &mut Term<Replies>,
        parser: &mut Processor,
        now: std::time::Instant,
        limit: usize,
    ) {
        if parser
            .sync_timeout()
            .sync_timeout()
            .is_some_and(|deadline| deadline <= now)
        {
            self.track_output(term, None, limit, |term| parser.stop_sync(term));
        }
    }

    fn track_output(
        &mut self,
        term: &mut Term<Replies>,
        control: Option<Control>,
        limit: usize,
        update: impl FnOnce(&mut Term<Replies>),
    ) {
        let alternate = term.mode().contains(TermMode::ALT_SCREEN);
        let history = term.history_size();
        let track = !alternate && (self.prompt.is_some() || !self.commands.is_empty());
        // The grid rotates row storage even after scrollback fills. Compare the first
        // visible row's allocation before and after parsing, without reading through it.
        let anchor = track.then(|| term.grid()[Line(0)][..].as_ptr());
        update(term);
        if matches!(control, Some(Control::Reset)) {
            self.directory = None;
            self.clear_marks();
            return;
        }
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return;
        }
        if let Some(anchor) = anchor {
            let after = term.history_size();
            if after < history || matches!(control, Some(Control::Clear)) {
                self.clear_marks();
            } else if after < limit {
                self.shift(history as i32 - after as i32);
            } else if let Some(rows) =
                (0..=after).find(|&n| term.grid()[Line(-(n as i32))][..].as_ptr() == anchor)
            {
                self.shift(-(rows as i32));
            } else {
                // A single burst may replace every retained row while a command runs.
                let running = self
                    .commands
                    .back()
                    .is_some_and(|command| command.end.is_none());
                self.clear_marks();
                if running {
                    self.mark(Control::Output, Point::new(term.topmost_line(), Column(0)));
                }
            }
        }
        if let Some(control) = control {
            let mut cursor = term.grid().cursor.point;
            if term.grid().cursor.input_needs_wrap {
                cursor.line += 1;
                cursor.column = Column(0);
            }
            self.mark(control, cursor);
        }
        self.trim(term.history_size());
    }

    fn clear_marks(&mut self) {
        self.commands.clear();
        self.current = None;
        self.prompt = None;
    }

    pub(super) fn resize(&mut self, term: &mut Term<Replies>, grid: GridSize) {
        if grid.columns == term.columns() && grid.rows == term.screen_lines() {
            return;
        }
        let old = term.grid().cursor.point;
        let columns = term.columns();
        let track = self.prompt.is_some() || !self.commands.is_empty();
        let reflow = (track && columns != grid.columns).then(|| Rows::capture(term));
        term.resize(grid);
        if !track
            || columns == term.columns()
                && old == term.grid().cursor.point
                && !term.mode().contains(TermMode::ALT_SCREEN)
        {
            return;
        }
        if term.mode().contains(TermMode::ALT_SCREEN) {
            self.clear_marks();
        } else if let Some(before) = reflow {
            let after = Rows::capture(term);
            let convert = |p| after.resolve(before.position(p));
            self.prompt = self.prompt.and_then(convert);
            self.commands.retain_mut(|c| {
                let Some(output) = convert(c.output) else {
                    return false;
                };
                c.output = output;
                c.start = convert(c.start).unwrap_or(output);
                if let Some(end) = c.end {
                    c.end = convert(end);
                    return c.end.is_some();
                }
                true
            });
            self.follow_latest();
        } else {
            self.shift(term.grid().cursor.point.line.0 - old.line.0);
        }
        self.trim(term.history_size());
    }

    fn selected(&self) -> Option<&Command> {
        match self.current {
            Some(index) => self.commands.get(index),
            None => self.commands.back(),
        }
    }
}

// Reflow changes physical row numbers. Anchor logical lines relative to the
// cursor so adding blank rows below it does not move a command.
struct Rows {
    first: i32,
    starts: Vec<i32>,
    cursor: usize,
    columns: usize,
}

impl Rows {
    fn capture(term: &Term<Replies>) -> Self {
        let first = term.topmost_line().0;
        let mut starts = vec![first];
        for line in first..=term.bottommost_line().0 {
            if !term.grid()[Line(line)][term.last_column()]
                .flags
                .contains(Flags::WRAPLINE)
            {
                starts.push(line + 1);
            }
        }
        let cursor = starts.partition_point(|&line| line <= term.grid().cursor.point.line.0) - 1;
        Self {
            first,
            starts,
            cursor,
            columns: term.columns(),
        }
    }

    fn position(&self, point: Point) -> (i32, usize) {
        let row = self
            .starts
            .partition_point(|&line| line <= point.line.0)
            .saturating_sub(1);
        let offset =
            (point.line.0 - self.starts[row]).max(0) as usize * self.columns + point.column.0;
        (row as i32 - self.cursor as i32, offset)
    }

    fn resolve(&self, (delta, offset): (i32, usize)) -> Option<Point> {
        let row = self.cursor.checked_add_signed(delta as isize)?;
        let line = *self.starts.get(row)? + (offset / self.columns) as i32;
        let end = *self.starts.get(row + 1)?;
        (line >= self.first && line < end)
            .then(|| Point::new(Line(line), Column(offset % self.columns)))
    }
}

pub(super) struct Labels {
    previous: String,
    next: String,
    output: String,
    running: String,
    finished: String,
    exit: String,
}

impl Labels {
    pub(super) fn new(messages: &NativeI18n) -> Self {
        Self {
            previous: messages.format(&tr!("shell_previous")),
            next: messages.format(&tr!("shell_next")),
            output: messages.format(&tr!("shell_output")),
            running: messages.format(&tr!("shell_running")),
            finished: messages.format(&tr!("shell_finished")),
            exit: messages.format(&tr!("shell_command_exit")),
        }
    }
}

impl Terminal {
    pub(crate) fn shell_title(&self) -> Option<&str> {
        self.shell.title.as_deref()
    }

    fn step_command(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.shell.commands.len();
        let index = self.shell.current.unwrap_or(len);
        let index = if back {
            index.saturating_sub(1)
        } else {
            index + 1
        };
        self.shell.current = (index < len).then_some(index);
        self.term.selection = None;
        let top = self
            .shell
            .current
            .map_or(0, |i| self.shell.commands[i].start.line.0);
        self.term.scroll_display(Scroll::Delta(
            -top - self.term.grid().display_offset() as i32,
        ));
        self.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn shell_bar(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let shell = &self.shell;
        let labels = &self.shell_labels;
        let command = shell.selected();
        if shell.directory.is_none() && command.is_none() {
            return None;
        }
        let alternate = self.term.mode().contains(TermMode::ALT_SCREEN);
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .min_w_0()
                .gap_1()
                .px_2()
                .h(px(30.))
                .border_t_1()
                .border_color(ui::DIVIDER.rgb())
                .bg(ui::SURFACE.rgb())
                .cursor_default()
                .text_size(px(ui::TEXT_XS))
                .text_color(ui::MUTED.rgb())
                .when_some(shell.directory.as_ref(), |bar, path| {
                    let full = path.clone();
                    bar.child(ui::icon(IconName::FolderOpen, 14.)).child(
                        div()
                            .id("shell-directory")
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(path.clone())
                            .tooltip(move |window, cx| {
                                Tooltip::new(full.clone()).build(window, cx)
                            }),
                    )
                })
                .when(shell.directory.is_none(), |bar| bar.child(div().flex_1()))
                .when_some(command, |bar, command| {
                    let status = match (command.end, command.status) {
                        (None, _) => labels.running.clone(),
                        (_, Some(code)) => format!("{} {code}", labels.exit),
                        _ => labels.finished.clone(),
                    };
                    bar.when_some(shell.current, |bar, i| {
                        bar.child(format!("{} / {}", i + 1, shell.commands.len()))
                    })
                    .child(
                        div()
                            .px_1()
                            .when_some(command.status, |label, code| {
                                label.text_color(if code == 0 {
                                    ui::SUCCESS.rgb()
                                } else {
                                    ui::ERROR.rgb()
                                })
                            })
                            .child(status),
                    )
                    .child(
                        ui::icon_button("shell-prev", IconName::ChevronUp, labels.previous.clone())
                            .ghost()
                            .size(px(24.))
                            .disabled(alternate || shell.current == Some(0))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.step_command(true, window, cx)
                            })),
                    )
                    .child(
                        ui::icon_button("shell-next", IconName::ChevronDown, labels.next.clone())
                            .ghost()
                            .size(px(24.))
                            .disabled(alternate || shell.current.is_none())
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.step_command(false, window, cx)
                            })),
                    )
                    .child(
                        ui::icon_button(
                            "shell-select",
                            IconName::SquareTerminal,
                            labels.output.clone(),
                        )
                        .ghost()
                        .size(px(24.))
                        .disabled(alternate || command.output_selection().is_none())
                        .on_click(cx.listener(|view, _, window, cx| {
                            if let Some(command) = view.shell.selected()
                                && let Some(selection) = command.output_selection()
                            {
                                view.term.selection = Some(selection);
                                view.term.scroll_to_point(command.output);
                                view.focus.focus(window, cx);
                                cx.notify();
                            }
                        })),
                    )
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::keyboard::Keyboard;
    use super::*;
    use alacritty_terminal::term::Config;

    fn grid(columns: usize, rows: usize) -> GridSize {
        GridSize {
            columns,
            rows,
            width: 0,
            height: 0,
        }
    }

    fn parse(data: &[u8], chunk: usize, limit: usize) -> (Shell, Term<Replies>) {
        let mut shell = Shell::default();
        let mut term = Term::new(
            Config {
                scrolling_history: limit,
                ..Config::default()
            },
            &grid(16, 4),
            Replies::default(),
        );
        let mut parser = Processor::new();
        let mut keyboard = Keyboard::default();
        for bytes in data.chunks(chunk) {
            keyboard.advance(bytes, |bytes, _, control| {
                shell.advance(&mut term, &mut parser, bytes, control, limit);
            });
        }
        (shell, term)
    }

    #[test]
    fn keypad_modes_accept_both_dec_forms_across_reads() {
        for (data, enabled) in [
            (&b"\x1b[?66h"[..], true),
            (b"\x1b[?66h\x1b>", false),
            (b"\x1b=\x1b[?66l", false),
            (b"\x1b[?1;66h", true),
        ] {
            let (_, term) = parse(data, 1, 16);
            assert_eq!(term.mode().contains(TermMode::APP_KEYPAD), enabled);
        }
    }

    #[test]
    fn missing_sync_end_flushes_at_the_parser_deadline_and_keeps_command_positions() {
        let (mut shell, mut term) = parse(b"\x1b]133;A\x07$ \x1b]133;C\x07", 1, 16);
        let mut parser = Processor::new();
        shell.advance(
            &mut term,
            &mut parser,
            b"\x1b[?2026hfirst\r\n2\r\n3\r\n4\r\n5",
            None,
            16,
        );
        let deadline = parser.sync_timeout().sync_timeout().unwrap();
        shell.expire_sync(
            &mut term,
            &mut parser,
            deadline - std::time::Duration::from_millis(1),
            16,
        );
        assert_eq!(term.history_size(), 0);
        shell.expire_sync(&mut term, &mut parser, deadline, 16);
        assert_eq!(term.history_size(), 1);
        assert_eq!(shell.commands[0].output.line, Line(-1));
        assert_eq!(term.grid()[Line(-1)][Column(2)].c, 'f');
        assert_eq!(parser.sync_timeout().sync_timeout(), None);
        shell.advance(
            &mut term,
            &mut parser,
            b"\x1b[?2026h6\x1b[?2026l7",
            None,
            16,
        );
        assert_eq!(term.grid()[Line(3)][Column(2)].c, '7');
    }

    #[test]
    fn file_uri_is_decoded_only_for_display() {
        assert_eq!(
            directory(b"file://dev/home/A%20B/%E6%9D%B1%E4%BA%AC").as_deref(),
            Some("/home/A B/東京")
        );
        for path in [
            "file:///bad%00",
            "file:///bad%0A",
            "file:///bad%E2%80%AE",
            "https://host/a",
            "file:///bad%FF",
        ] {
            assert_eq!(directory(path.as_bytes()), None);
        }
        assert_eq!(clean_title("   hi\u{202e}\n!  ").as_deref(), Some("hi!"));
        assert_eq!(clean_title(&"a".repeat(400)).unwrap().len(), 160);
    }

    #[test]
    fn command_output_excludes_prompts_and_survives_reflow_and_split_osc() {
        let data = b"\x1b]7;file://box/home/A%20B\x1b\\\x1b]133;A\x07$ \x1b]133;B\x07test\r\n\x1b]133;C\x07abcdefghij\r\n\x1b]133;D;7\x1b\\\x1b]133;A\x07$ ";
        for chunk in [1, 9, data.len()] {
            let (mut shell, mut term) = parse(data, chunk, 20);
            assert_eq!(shell.directory.as_deref(), Some("/home/A B"));
            for columns in [16, 8, 20] {
                shell.resize(&mut term, grid(columns, 4));
                let command = shell.selected().unwrap();
                assert_eq!(command.status, Some(7));
                term.selection = command.output_selection();
                assert_eq!(term.selection_to_string().unwrap().trim_end(), "abcdefghij");
            }
        }
    }

    #[test]
    fn full_scrollback_discards_old_commands_but_keeps_latest_output() {
        let mut data = String::new();
        for i in 0..16 {
            data.push_str(&format!(
                "\x1b]133;A\x07$ x\r\n\x1b]133;C\x07out{i}\r\n\x1b]133;D;{i}\x07"
            ));
        }
        let (shell, mut term) = parse(data.as_bytes(), data.len(), 4);
        assert!(shell.commands.len() < 6);
        for command in &shell.commands {
            if let Some(selection) = command.output_selection() {
                term.selection = Some(selection);
                assert_eq!(
                    term.selection_to_string().unwrap().trim_end(),
                    format!("out{}", command.status.unwrap())
                );
            }
        }
        assert_eq!(shell.selected().unwrap().status, Some(15));
    }

    #[test]
    fn output_larger_than_history_retains_the_exit_code_and_visible_tail() {
        let data = format!(
            "\x1b]133;C\x07{}last\r\n\x1b]133;D;9\x07",
            "line\r\n".repeat(50)
        );
        let (shell, mut term) = parse(data.as_bytes(), data.len(), 3);
        let command = shell.selected().unwrap();
        assert_eq!(command.status, Some(9));
        term.selection = command.output_selection();
        assert!(
            term.selection_to_string()
                .unwrap()
                .trim_end()
                .ends_with("last")
        );
    }

    #[test]
    fn alternate_screen_and_reset_do_not_leak_commands() {
        let mut data = b"\x1b]133;A\x07$ a\r\n\x1b]133;C\x07\x1b[?1049h\x1b]133;C\x07other\x1b]133;D;3\x07\x1b[?1049lresult\x1b]133;D;0\x07".to_vec();
        let (shell, mut term) = parse(&data, 3, 8);
        assert_eq!(shell.commands.len(), 1);
        term.selection = shell.selected().unwrap().output_selection();
        assert_eq!(term.selection_to_string().as_deref(), Some("result"));
        data.extend_from_slice(b"\x1bc");
        assert!(parse(&data, 4, 8).0.commands.is_empty());
    }
}
