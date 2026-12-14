use alacritty_terminal::{index::Point, term::TermMode};
use alumnus_client_core::ssh::Command;
use gpui::{
    Context, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollDelta,
    ScrollEvent,
};

use tokio::sync::mpsc::{OwnedPermit, Sender};

use super::Terminal;

#[derive(Default)]
pub(super) struct Mouse {
    releases: [Option<OwnedPermit<Command>>; 3],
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

fn alternate_scroll(mode: TermMode) -> bool {
    mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
        && !mode.intersects(TermMode::MOUSE_MODE)
}

fn wheel_report(
    mode: TermMode,
    steps: i32,
    cell: Point<usize>,
    mods: Modifiers,
) -> Option<Vec<u8>> {
    if steps == 0 || mods.shift {
        return None;
    }
    let bytes = if alternate_scroll(mode) {
        let prefix = if mode.contains(TermMode::APP_CURSOR) {
            b'O'
        } else {
            b'['
        };
        vec![0x1b, prefix, if steps > 0 { b'A' } else { b'B' }]
    } else if tracking(mode, mods) {
        report(mode, if steps > 0 { 64 } else { 65 }, false, cell, mods)?
    } else {
        return None;
    };
    Some(bytes.repeat(steps.unsigned_abs() as usize))
}

impl Mouse {
    pub(super) fn pressed(&self, button: MouseButton) -> bool {
        button_code(button).is_some_and(|code| self.releases[usize::from(code)].is_some())
    }

    fn reserve_release(&self, code: u8, sender: &Sender<Command>) -> Option<OwnedPermit<Command>> {
        if self.releases[usize::from(code)].is_some() {
            return None;
        }
        // A burst of motion or keyboard input must not consume the release's queue slot.
        sender.clone().try_reserve_owned().ok()
    }

    fn release(&mut self, code: u8, bytes: Vec<u8>) {
        if let Some(permit) = self.releases[usize::from(code)].take() {
            permit.send(Command::Input(bytes));
        }
    }

    fn release_all(&mut self, mode: TermMode) {
        // The hidden tab won't receive mouse-up events. Finish drags at the last reported cell.
        let mut previous = std::mem::take(self);
        if let Some(cell) = previous.last_cell {
            for code in 0..3 {
                if previous.releases[usize::from(code)].is_some()
                    && let Some(bytes) = report(mode, code, true, cell, Modifiers::default())
                {
                    previous.release(code, bytes);
                }
            }
        }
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
        // A drag may end beyond the last encodable cell. Still release the button.
        let limit = if mode.contains(TermMode::UTF8_MOUSE) {
            2015
        } else {
            223
        };
        let coordinate = if release {
            coordinate.min(limit)
        } else {
            coordinate
        };
        if mode.contains(TermMode::UTF8_MOUSE) {
            if coordinate > limit {
                return None;
            }
            let value = char::from_u32(32 + coordinate as u32)?;
            bytes.extend_from_slice(value.encode_utf8(&mut [0; 2]).as_bytes());
        } else {
            bytes.push(u8::try_from(32 + coordinate).ok()?);
        }
    }
    Some(bytes)
}

impl Terminal {
    pub(crate) fn deactivate(&mut self) {
        self.reset_blink();
        self.selection_scroll.stop();
        self.mouse.release_all(*self.term.mode());
        let releases = self.keyboard.release_all();
        if self.connected && !releases.is_empty() {
            let _ = self.sender.try_send(Command::Input(releases.into_bytes()));
        }
    }

    pub(super) fn tracks_mouse(&self, modifiers: Modifiers) -> bool {
        self.connected
            && self.term.grid().display_offset() == 0
            && tracking(*self.term.mode(), modifiers)
    }

    pub(super) fn forwards_wheel(&self, modifiers: Modifiers) -> bool {
        self.tracks_mouse(modifiers)
            || (self.connected && !modifiers.shift && alternate_scroll(*self.term.mode()))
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
            && let Some(release) = self.mouse.reserve_release(code, &self.sender)
            && self.queue_input(Command::Input(bytes), cx)
        {
            self.mouse.releases[usize::from(code)] = Some(release);
            self.mouse.last_cell = Some(cell);
        }
        cx.notify();
    }

    pub(super) fn mouse_release(&mut self, event: &MouseUpEvent) {
        let Some(code) = button_code(event.button) else {
            return;
        };
        // Finish a forwarded press even if Shift was pressed or the pointer left the terminal.
        let cell = self.viewport_cell(event.position).0;
        if self.connected
            && self.term.mode().intersects(TermMode::MOUSE_MODE)
            && let Some(bytes) = report(*self.term.mode(), code, true, cell, event.modifiers)
        {
            self.mouse.release(code, bytes);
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
        let cell = self.viewport_cell(event.position).0;
        if let Some(bytes) = wheel_report(*self.term.mode(), steps, cell, event.modifiers) {
            self.queue_input(Command::Input(bytes), cx);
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
        let (sender, _receiver) = tokio::sync::mpsc::channel(2);
        mouse.releases[0] = mouse.reserve_release(0, &sender);
        assert_eq!(mouse.motion(TermMode::MOUSE_REPORT_CLICK, left, cell), None);
        assert_eq!(mouse.motion(TermMode::MOUSE_DRAG, left, cell), Some(32));
        assert_eq!(mouse.motion(TermMode::MOUSE_DRAG, None, cell), None);
        assert_eq!(mouse.motion(TermMode::MOUSE_MOTION, None, cell), Some(35));
        mouse.last_cell = Some(cell);
        assert_eq!(mouse.motion(TermMode::MOUSE_MOTION, left, cell), None);
    }

    #[test]
    fn release_follows_a_press_even_when_drag_events_fill_the_queue() {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(3);
        let mut mouse = Mouse::default();
        mouse.releases[0] = mouse.reserve_release(0, &sender);
        assert!(mouse.pressed(MouseButton::Left));
        for event in [0, 32] {
            sender.try_send(Command::Input(vec![event])).unwrap();
        }
        assert!(sender.try_send(Command::Input(vec![32])).is_err());
        mouse.release(0, vec![3]);
        assert!(!mouse.pressed(MouseButton::Left));
        for expected in [0, 32, 3] {
            assert!(matches!(receiver.try_recv(), Ok(Command::Input(data)) if data == [expected]));
        }
    }

    #[test]
    fn leaving_a_tab_releases_each_held_button_once_and_allows_new_presses() {
        let mode = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
        let (sender, mut receiver) = tokio::sync::mpsc::channel(2);
        let mut mouse = Mouse {
            last_cell: Some(Point::new(3, Column(4))),
            wheel: 0.5,
            ..Default::default()
        };
        mouse.releases[0] = mouse.reserve_release(0, &sender);
        mouse.releases[2] = mouse.reserve_release(2, &sender);
        assert_eq!(sender.capacity(), 0);
        mouse.release_all(mode);
        mouse.release_all(mode);
        for expected in [b"\x1b[<0;5;4m", b"\x1b[<2;5;4m"] {
            assert!(matches!(receiver.try_recv(), Ok(Command::Input(data)) if data == expected));
        }
        assert!(receiver.try_recv().is_err());
        assert!(mouse.last_cell.is_none());
        assert_eq!(mouse.wheel, 0.);
        assert!(mouse.reserve_release(0, &sender).is_some());
        assert!(mouse.reserve_release(2, &sender).is_some());
    }

    #[test]
    fn alternate_scroll_respects_cursor_mode_mouse_tracking_and_shift() {
        let cell = Point::new(0, Column(0));
        let mods = Modifiers::default();
        let mode = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(wheel_report(mode, 2, cell, mods).unwrap(), b"\x1b[A\x1b[A");
        assert_eq!(
            wheel_report(mode | TermMode::APP_CURSOR, -1, cell, mods).unwrap(),
            b"\x1bOB"
        );
        assert_eq!(
            wheel_report(
                mode | TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE,
                1,
                cell,
                mods
            )
            .unwrap(),
            b"\x1b[<64;1;1M"
        );
        assert!(
            wheel_report(
                mode,
                1,
                cell,
                Modifiers {
                    shift: true,
                    ..mods
                }
            )
            .is_none()
        );
        assert!(wheel_report(TermMode::ALT_SCREEN, 1, cell, mods).is_none());
        assert!(wheel_report(TermMode::ALTERNATE_SCROLL, 1, cell, mods).is_none());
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
