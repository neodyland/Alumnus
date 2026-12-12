use alacritty_terminal::{index::Point, term::TermMode};
use alumnus_client_core::ssh::Command;
use gpui::{
    Context, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta,
    ScrollEvent,
};

use super::Terminal;

#[derive(Default)]
pub(super) struct Mouse {
    pressed: u8,
    last_cell: Option<Point<usize>>,
    wheel: f32,
}

fn button_code(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Navigate(_) => None,
    }
}

fn tracking(mode: TermMode, modifiers: Modifiers) -> bool {
    mode.intersects(TermMode::MOUSE_MODE) && !modifiers.shift
}

impl Mouse {
    pub(super) fn pressed(&self, button: MouseButton) -> bool {
        button_code(button).is_some_and(|code| self.pressed & (1 << code) != 0)
    }

    fn motion(
        &self,
        mode: TermMode,
        button: Option<MouseButton>,
        cell: Point<usize>,
    ) -> Option<u8> {
        if self.last_cell == Some(cell) {
            return None;
        }
        match button {
            Some(button)
                if self.pressed(button)
                    && mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) =>
            {
                Some(32 + button_code(button)?)
            }
            None if mode.contains(TermMode::MOUSE_MOTION) => Some(35),
            _ => None,
        }
    }

    fn wheel_steps(&mut self, delta: ScrollDelta, row_height: f32) -> i32 {
        self.wheel += match delta {
            ScrollDelta::Pixels(delta) => f32::from(delta.y) / row_height,
            ScrollDelta::Lines(delta) => delta.y,
        };
        let steps = self.wheel.trunc();
        self.wheel -= steps;
        // Bound the number of reports sent for a single accelerated wheel event.
        (steps as i32).clamp(-64, 64)
    }
}

// Legacy mouse coordinates can be arbitrary bytes, independent of the host's text encoding.
fn report(
    mode: TermMode,
    code: u8,
    release: bool,
    cell: Point<usize>,
    mods: Modifiers,
) -> Option<Vec<u8>> {
    let modifiers = u8::from(mods.alt) * 8 + u8::from(mods.control) * 16;
    let x = cell.column.0 + 1;
    let y = cell.line + 1;
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{};{x};{y}{end}", code + modifiers).into_bytes());
    }
    let code = if release { 3 } else { code };
    let mut bytes = vec![0x1b, b'[', b'M', 32 + code + modifiers];
    for coordinate in [x, y] {
        if mode.contains(TermMode::UTF8_MOUSE) {
            if coordinate > 2015 {
                return None;
            }
            let value = char::from_u32(32 + coordinate as u32)?;
            bytes.extend_from_slice(value.encode_utf8(&mut [0; 2]).as_bytes());
        } else {
            // A drag may end beyond the last encodable cell. Still release the button.
            let coordinate = if release {
                coordinate.min(223)
            } else {
                coordinate
            };
            bytes.push(u8::try_from(32 + coordinate).ok()?);
        }
    }
    Some(bytes)
}

impl Terminal {
    pub(super) fn tracks_mouse(&self, modifiers: Modifiers) -> bool {
        self.connected
            && self.term.grid().display_offset() == 0
            && tracking(*self.term.mode(), modifiers)
    }

    pub(super) fn mouse_press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(code) = button_code(event.button) else {
            return;
        };
        self.selection_scroll.stop();
        self.term.selection = None;
        let cell = self.viewport_cell(event.position).0;
        if self.viewport.contains(&event.position)
            && let Some(bytes) = report(*self.term.mode(), code, false, cell, event.modifiers)
            && self.queue_input(Command::Input(bytes), cx)
        {
            self.mouse.pressed |= 1 << code;
            self.mouse.last_cell = Some(cell);
        }
        cx.notify();
    }

    pub(super) fn mouse_release(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let Some(code) = button_code(event.button) else {
            return;
        };
        self.mouse.pressed &= !(1 << code);
        // Finish a forwarded press even if Shift was pressed or the pointer left the terminal.
        let cell = self.viewport_cell(event.position).0;
        if self.connected
            && self.term.mode().intersects(TermMode::MOUSE_MODE)
            && let Some(bytes) = report(*self.term.mode(), code, true, cell, event.modifiers)
        {
            self.queue_input(Command::Input(bytes), cx);
            self.mouse.last_cell = Some(cell);
        }
    }

    pub(super) fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.tracks_mouse(event.modifiers)
            || !self.viewport.contains(&event.position)
            || self.selection_scroll.last_drag_position.is_some()
        {
            return;
        }
        let mode = *self.term.mode();
        let cell = self.viewport_cell(event.position).0;
        if let Some(code) = self.mouse.motion(mode, event.pressed_button, cell)
            && let Some(bytes) = report(mode, code, false, cell, event.modifiers)
            && self.queue_input(Command::Input(bytes), cx)
        {
            self.mouse.last_cell = Some(cell);
        }
    }

    pub(super) fn mouse_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let steps = self
            .mouse
            .wheel_steps(event.delta, self.appearance.row_height());
        let code = if steps > 0 { 64 } else { 65 };
        let cell = self.viewport_cell(event.position).0;
        if steps != 0
            && let Some(bytes) = report(*self.term.mode(), code, false, cell, event.modifiers)
        {
            self.queue_input(
                Command::Input(bytes.repeat(steps.unsigned_abs() as usize)),
                cx,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::{Term, index::Column, vte::ansi::Processor};
    use gpui::{point, px};

    use super::*;
    use crate::terminal::emulator::{GridSize, Replies};

    #[test]
    fn application_enables_and_disables_sgr_clicks() {
        let grid = GridSize {
            columns: 80,
            rows: 24,
            width: 0,
            height: 0,
        };
        let mut term = Term::new(Default::default(), &grid, Replies::default());
        let mut parser: Processor = Processor::new();
        let mods = Modifiers::default();
        parser.advance(&mut term, b"\x1b[?1006h");
        assert!(!tracking(*term.mode(), mods));
        parser.advance(&mut term, b"\x1b[?1000h");
        let mode = *term.mode();
        assert!(tracking(mode, mods));
        assert!(!tracking(
            mode,
            Modifiers {
                shift: true,
                ..mods
            }
        ));
        let cell = Point::new(23, Column(0));
        assert_eq!(
            report(mode, 0, false, cell, mods).unwrap(),
            b"\x1b[<0;1;24M"
        );
        assert_eq!(report(mode, 0, true, cell, mods).unwrap(), b"\x1b[<0;1;24m");
        let modified = Modifiers {
            alt: true,
            control: true,
            ..mods
        };
        assert_eq!(
            report(mode, 2, false, cell, modified).unwrap(),
            b"\x1b[<26;1;24M"
        );
        parser.advance(&mut term, b"\x1b[?1000l");
        assert!(!tracking(*term.mode(), mods));
    }

    #[test]
    fn legacy_reports_preserve_raw_bytes_and_do_not_wrap_large_coordinates() {
        let mode = TermMode::MOUSE_REPORT_CLICK;
        let mods = Modifiers::default();
        let edge = Point::new(0, Column(222));
        assert_eq!(report(mode, 1, false, edge, mods).unwrap(), b"\x1b[M!\xff!");
        let wide = Point::new(0, Column(223));
        assert!(report(mode, 1, false, wide, mods).is_none());
        assert_eq!(report(mode, 1, true, wide, mods).unwrap(), b"\x1b[M#\xff!");
        assert_eq!(
            report(mode | TermMode::UTF8_MOUSE, 1, false, wide, mods).unwrap(),
            b"\x1b[M!\xc4\x80!"
        );
    }

    #[test]
    fn drag_requires_a_forwarded_press_and_a_new_cell() {
        let mut mouse = Mouse::default();
        let left = Some(MouseButton::Left);
        let cell = Point::new(3, Column(4));
        assert_eq!(mouse.motion(TermMode::MOUSE_DRAG, left, cell), None);
        mouse.pressed = 1;
        assert_eq!(mouse.motion(TermMode::MOUSE_REPORT_CLICK, left, cell), None);
        assert_eq!(mouse.motion(TermMode::MOUSE_DRAG, left, cell), Some(32));
        assert_eq!(mouse.motion(TermMode::MOUSE_DRAG, None, cell), None);
        assert_eq!(mouse.motion(TermMode::MOUSE_MOTION, None, cell), Some(35));
        mouse.last_cell = Some(cell);
        assert_eq!(mouse.motion(TermMode::MOUSE_MOTION, left, cell), None);
    }

    #[test]
    fn wheel_accumulates_partial_rows_without_multiplying_line_events() {
        let mut mouse = Mouse::default();
        let half = ScrollDelta::Pixels(point(px(0.), px(8.)));
        assert_eq!(mouse.wheel_steps(half, 16.), 0);
        assert_eq!(mouse.wheel_steps(half, 16.), 1);
        assert_eq!(
            mouse.wheel_steps(ScrollDelta::Lines(point(0., -3.)), 16.),
            -3
        );
    }
}
