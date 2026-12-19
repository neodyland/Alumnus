use std::collections::VecDeque;

use alacritty_terminal::{
    Term,
    grid::Dimensions,
    index::{Column, Line},
    term::TermMode,
};
use gpui::Context;
use serde_json::{Value, json};

use super::emulator::{GridSize, Terminal, append_cell_text};
use crate::agents::{
    Reply,
    pty::{COLUMNS, MAX_INPUT, MAX_OUTPUT, Pty, ROWS},
};

const CAPACITY: usize = 512 * 1024;

#[derive(Default)]
pub(super) struct Shared {
    output: VecDeque<u8>,
    end: u64,
    pub(super) size: Option<GridSize>,
}

impl Shared {
    pub(super) fn append(&mut self, data: &[u8]) {
        self.end += data.len() as u64;
        let data = &data[data.len().saturating_sub(CAPACITY)..];
        self.output
            .drain(..(self.output.len() + data.len()).saturating_sub(CAPACITY));
        self.output.extend(data);
    }

    fn read(&mut self, offset: u64, connected: bool) -> Reply {
        if offset > self.end {
            return Err("Offset is past the end of the output".into());
        }
        let first = self.end - self.output.len() as u64;
        let start = offset.max(first);
        let from = (start - first) as usize;
        let count = (self.output.len() - from).min(MAX_OUTPUT);
        let mut bytes = &self.output.make_contiguous()[from..from + count];
        // A network packet or a page boundary can split a UTF-8 scalar.
        if (connected || start + (count as u64) < self.end)
            && let Err(error) = std::str::from_utf8(bytes)
            && error.error_len().is_none()
        {
            bytes = &bytes[..error.valid_up_to()];
        }
        Ok(
            json!({"output":String::from_utf8_lossy(bytes), "next_offset":start+bytes.len() as u64,
            "end_offset":self.end,"truncated":offset < first, "connected":connected}),
        )
    }
}

fn snapshot<T>(term: &Term<T>) -> Value {
    // The agent needs the live screen even when the user has scrolled into history.
    let mut lines = Vec::with_capacity(term.screen_lines());
    let mut total = 0;
    let mut truncated = false;
    'screen: for row in 0..term.screen_lines() {
        let mut line = String::new();
        for col in 0..term.columns() {
            append_cell_text(&mut line, &term.grid()[Line(row as i32)][Column(col)]);
            if total + line.len() > CAPACITY {
                truncated = true;
                break 'screen;
            }
        }
        line.truncate(line.trim_end_matches(' ').len());
        total += line.len();
        lines.push(line);
    }
    let cursor = term.grid().cursor.point;
    json!({
        "lines":lines, "rows":term.screen_lines(), "columns":term.columns(),
        "alternate":term.mode().contains(TermMode::ALT_SCREEN),
        "cursor":{"row":cursor.line.0,"column":cursor.column.0,"visible":term.mode().contains(TermMode::SHOW_CURSOR)},
        "truncated":truncated
    })
}

impl Terminal {
    pub(crate) fn share_pty(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if enabled {
            self.shared.get_or_insert_default();
        } else if self.shared.take().is_some_and(|state| state.size.is_some()) {
            let grid = if self.viewport.size.width > gpui::px(0.) {
                GridSize::from_viewport(
                    self.viewport.size,
                    self.column_width,
                    self.appearance.row_height(),
                )
            } else {
                GridSize::INITIAL
            };
            self.resize_grid(grid, cx);
        }
        cx.notify();
    }

    pub(crate) fn agent_action(&mut self, action: Pty, cx: &mut Context<Self>) -> Reply {
        let shared = self.shared.as_mut().ok_or("Sharing ended")?;
        match action {
            Pty::Read { offset, .. } => shared.read(offset, self.connected),
            Pty::Screen { .. } => Ok(snapshot(&self.term)),
            _ if !self.connected => Err("SSH shell is not connected".into()),
            Pty::Resize { columns, rows, .. } => {
                if !COLUMNS.contains(&columns) || !ROWS.contains(&rows) {
                    return Err("Expected 2–500 columns and 1–250 rows".into());
                }
                let grid = GridSize {
                    columns,
                    rows,
                    width: 0,
                    height: 0,
                };
                shared.size = Some(grid);
                self.resize_grid(grid, cx);
                Ok(json!({"columns":columns,"rows":rows}))
            }
            Pty::Write {
                mut text, enter, ..
            } => {
                if enter {
                    text.push('\r')
                }
                self.agent_input(&text, cx)
            }
            Pty::Interrupt { .. } => self.agent_input("\x03", cx),
            _ => Err("Unsupported PTY operation".into()),
        }
    }

    fn agent_input(&mut self, text: &str, cx: &mut Context<Self>) -> Reply {
        if text.is_empty() || text.len() > MAX_INPUT {
            return Err("Send between 1 and 65536 UTF-8 bytes per write, including Return".into());
        }
        if !self.send_input(text, None, None, cx) {
            return Err("Input rejected. Check terminal encoding and send queue.".into());
        }
        Ok(json!({"queued":true}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::emulator::screen;
    use alacritty_terminal::{grid::Scroll, vte::ansi::Processor};

    #[test]
    fn output_is_bounded_and_split_characters_survive_polling() {
        let mut shared = Shared::default();
        shared.append(b"abc\xe7");
        let page = shared.read(0, true).unwrap();
        assert_eq!(page["output"], "abc");
        assert_eq!(page["next_offset"], 3);
        shared.append(b"\x8c\xab");
        assert_eq!(shared.read(3, true).unwrap()["output"], "猫");
        shared.append(&vec![b'a'; CAPACITY + 1]);
        let page = shared.read(0, true).unwrap();
        assert_eq!(page["truncated"], true);
        assert_eq!(page["next_offset"], 7 + MAX_OUTPUT);
        assert_eq!(shared.output.len(), CAPACITY);
        assert!(shared.read(u64::MAX, true).is_err());
    }

    #[test]
    fn screen_tracks_full_screen_redraws_and_ignores_local_scrollback() {
        let mut term = screen("old\r\none\r\ntwo", 12, 2);
        term.scroll_display(Scroll::Top);
        assert_eq!(snapshot(&term)["lines"], json!(["one", "two"]));
        let mut parser: Processor = Processor::new();
        parser.advance(
            &mut term,
            "\x1b[?1049h\x1b[H猫\x1b[8mhidden\x1b[0m\x1b[2;3H>".as_bytes(),
        );
        let screen = snapshot(&term);
        assert_eq!(screen["lines"], json!(["猫", "  >"]));
        assert_eq!(screen["cursor"]["column"], 3);
        assert_eq!(screen["alternate"], true);
    }
}
