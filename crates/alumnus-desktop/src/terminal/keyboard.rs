use alacritty_terminal::vte::{Params, Parser, Perform};
use gpui::{KeyDownEvent, Keystroke, Modifiers};

use super::keys::{functional_key, modifier_number};
use super::shell::Control;

const DISAMBIGUATE: u16 = 1;
const EVENTS: u16 = 2;
const ALTERNATES: u16 = 4;
const ALL_KEYS: u16 = 8;
const TEXT: u16 = 16;
const SERIAL: u16 = 32;
const SUPPORTED: u16 = DISAMBIGUATE | EVENTS | ALTERNATES | ALL_KEYS | TEXT | SERIAL;

#[derive(Default)]
struct Modes {
    stacks: [Vec<u16>; 2],
    alternate: bool,
    modify_other_keys: u16,
    reply: Option<String>,
    control: Option<Control>,
}

impl Modes {
    fn flags(&self) -> u16 {
        self.stacks[self.alternate as usize]
            .last()
            .copied()
            .unwrap_or_default()
    }
}

// Stop at each shell marker and keyboard query so it sees the cursor and
// keyboard mode from that point in the stream, even across split reads.
impl Perform for Modes {
    fn osc_dispatch(&mut self, params: &[&[u8]], _: bool) {
        self.control = Control::parse(params);
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        if !ignore
            && intermediates.is_empty()
            && action == 'J'
            && params.iter().next() == Some(&[3][..])
        {
            self.control = Some(Control::Clear);
        }
        if ignore || !matches!(action, 'u' | 'm' | 'n' | 'h' | 'l') {
            return;
        }
        if intermediates == b"?" && matches!(action, 'h' | 'l') {
            if params.iter().any(|p| p == [1049]) {
                self.alternate = action == 'h';
                self.control = Some(Control::Screen);
            }
            if params.iter().any(|p| p == [66]) {
                self.control = Some(Control::Keypad(action == 'h'));
            }
            return;
        }
        let mut fields = params.iter();
        let Some(&[first]) = fields.next() else {
            return;
        };
        let second = match fields.next() {
            Some(&[value]) if fields.next().is_none() => value,
            None => 0,
            _ => return,
        };
        let flags = self.flags();
        let stack = &mut self.stacks[self.alternate as usize];
        match (intermediates, action) {
            (b">", 'm') if first == 4 && second <= 2 => self.modify_other_keys = second,
            (b">", 'n') if first == 4 => self.modify_other_keys = 0,
            (b"?", 'm') if first == 4 => {
                self.reply = Some(format!("\x1b[>4;{}m", self.modify_other_keys));
            }
            (b"?", 'u') => self.reply = Some(format!("\x1b[?{flags}u")),
            (b">", 'u') => {
                if stack.len() == 32 {
                    stack.remove(0);
                }
                stack.push(first & SUPPORTED);
            }
            (b"<", 'u') => stack.truncate(stack.len().saturating_sub(first.max(1) as usize)),
            (b"=", 'u') => {
                let next = match second {
                    0 | 1 => first,
                    2 => flags | first,
                    3 => flags & !first,
                    _ => return,
                };
                stack.pop();
                stack.push(next & SUPPORTED);
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if !ignore && intermediates.is_empty() && byte == b'c' {
            *self = Self::default();
            self.control = Some(Control::Reset);
        }
    }

    fn terminated(&self) -> bool {
        self.reply.is_some() || self.control.is_some()
    }
}

#[derive(Default)]
pub(super) struct Keyboard {
    parser: Parser,
    modes: Modes,
    serial: u32,
    modifiers: Modifiers,
    pressed: Vec<Keystroke>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Press,
    Repeat,
    Release,
}

impl Keyboard {
    pub(super) fn advance(
        &mut self,
        mut bytes: &[u8],
        mut process: impl FnMut(&[u8], Option<String>, Option<Control>),
    ) {
        // Interleave replies with terminal queries in the same network packet.
        while !bytes.is_empty() {
            let n = self.parser.advance_until_terminated(&mut self.modes, bytes);
            process(
                &bytes[..n],
                self.modes.reply.take(),
                self.modes.control.take(),
            );
            bytes = &bytes[n..];
        }
    }

    pub(super) fn reset_modifiers(&mut self, modifiers: Modifiers) {
        self.modifiers = modifiers;
    }

    pub(super) fn committed_text(&mut self, text: &str) -> Option<String> {
        // IME commits have no physical key associated with them.
        if self.modes.flags() & (ALL_KEYS | TEXT) != (ALL_KEYS | TEXT)
            || text.is_empty()
            || text.chars().any(char::is_control)
        {
            return None;
        }
        Some(self.sequence(
            "0".into(),
            'u',
            Modifiers::default(),
            false,
            Action::Press,
            Some(text),
        ))
    }

    pub(super) fn remember_press(&mut self, key: &Keystroke) {
        if self.modes.flags() & EVENTS != 0
            && !self.pressed.iter().any(|pressed| pressed.key == key.key)
            && self.pressed.len() < 128
        {
            self.pressed.push(key.clone());
        }
    }

    pub(super) fn release(&mut self, key: &Keystroke, caps: bool) -> Option<String> {
        // Shortcuts and composition can consume a key-down before it reaches the terminal.
        let index = self
            .pressed
            .iter()
            .position(|pressed| pressed.key == key.key)?;
        let mut pressed = self.pressed.swap_remove(index);
        pressed.modifiers = key.modifiers;
        self.encode(&pressed, Action::Release, caps)
    }

    pub(super) fn release_all(&mut self) -> String {
        let mut result = String::new();
        while let Some(key) = self.pressed.pop() {
            if let Some(bytes) = self.encode(&key, Action::Release, false) {
                result.push_str(&bytes);
            }
        }
        result.push_str(&self.modifiers_changed(Modifiers::default(), false));
        result
    }

    pub(super) fn modifiers_changed(&mut self, mods: Modifiers, caps: bool) -> String {
        let previous = std::mem::replace(&mut self.modifiers, mods);
        if self.modes.flags() & ALL_KEYS == 0 {
            return String::new();
        }
        let mut result = String::new();
        for (before, after, code) in [
            (previous.shift, mods.shift, 57441),
            (previous.control, mods.control, 57442),
            (previous.alt, mods.alt, 57443),
            (previous.platform, mods.platform, 57444),
        ] {
            if before != after && (after || self.modes.flags() & EVENTS != 0) {
                let action = if after {
                    Action::Press
                } else {
                    Action::Release
                };
                result.push_str(&self.sequence(code.to_string(), 'u', mods, caps, action, None));
            }
        }
        result
    }

    pub(super) fn distinguishes_keypad(&self) -> bool {
        self.modes.flags() & (DISAMBIGUATE | ALL_KEYS) != 0
    }

    pub(super) fn encode_down(&mut self, event: &KeyDownEvent, caps: bool) -> Option<String> {
        // Only a negotiated Kitty sequence can take precedence over platform text input.
        if event.prefer_character_input && self.modes.flags() == 0 {
            return None;
        }
        let action = if event.is_held {
            Action::Repeat
        } else {
            Action::Press
        };
        self.encode(&event.keystroke, action, caps)
    }

    fn encode(&mut self, key: &Keystroke, action: Action, caps: bool) -> Option<String> {
        let flags = self.modes.flags();
        let symbol = key.key.as_str();
        let mods = key.modifiers;
        let all = flags & ALL_KEYS != 0;
        let events = flags & EVENTS != 0;
        let enhanced = all || flags & DISAMBIGUATE != 0;
        if action == Action::Release && !events {
            return None;
        }
        let (mut code, suffix) = if let Some((number, final_byte)) = functional_key(symbol) {
            if !enhanced && !events && !(flags & SERIAL != 0 && modifier_number(mods) > 1) {
                return None;
            }
            if symbol == "f3" {
                (13, '~')
            } else {
                (number, final_byte)
            }
        } else {
            let special = matches!(symbol, "tab" | "enter" | "backspace");
            let modified = mods.control || mods.alt || mods.platform;
            let character = match symbol {
                "enter" => '\r',
                "tab" => '\t',
                "escape" => '\x1b',
                "backspace" => '\x7f',
                "space" => ' ',
                _ => {
                    let mut chars = symbol.chars();
                    match (chars.next(), chars.next()) {
                        (Some(ch), None) => ch.to_ascii_lowercase(),
                        _ if enhanced => return self.extra_key(key, action, caps),
                        _ => return None,
                    }
                }
            };
            if flags == 0 {
                return xterm_key(key, character, self.modes.modify_other_keys);
            }
            if !all && special && (!modified && !mods.shift || action == Action::Release) {
                return None;
            }
            if !enhanced
                || (!all
                    && !modified
                    && !special
                    && character != '\x1b'
                    && action != Action::Release)
            {
                return None;
            }
            (u32::from(character), 'u')
        };
        let text = key
            .key_char
            .as_deref()
            .or_else(|| (symbol == "space").then_some(" "))
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control));
        let mut alternate = String::new();
        if suffix == 'u' && flags & ALTERNATES != 0 && code >= 32 {
            let base = code;
            if let Some(ch) = text.and_then(|s| s.chars().next()) {
                let unshifted = ch.to_lowercase().next().unwrap_or(ch);
                if !ch.is_ascii() && !mods.alt {
                    code = u32::from(unshifted);
                }
                if mods.shift && u32::from(ch) != code {
                    alternate = format!(":{}", u32::from(ch));
                }
                if code != base {
                    if alternate.is_empty() {
                        alternate.push(':');
                    }
                    alternate.push_str(&format!(":{base}"));
                }
            }
        }
        Some(self.sequence(
            format!("{code}{alternate}"),
            suffix,
            mods,
            caps,
            action,
            text,
        ))
    }

    fn extra_key(&mut self, key: &Keystroke, action: Action, caps: bool) -> Option<String> {
        let code = match key.key.as_str() {
            name if name.starts_with("kp_") => super::keypad::kitty_code(name)?,
            "capslock" => 57358,
            "scrolllock" => 57359,
            "numlock" => 57360,
            "printscreen" => 57361,
            "pause" => 57362,
            "menu" => 57363,
            name => match name.strip_prefix('f')?.parse::<u32>().ok()? {
                n @ 13..=35 => 57363 + n,
                _ => return None,
            },
        };
        Some(self.sequence(code.to_string(), 'u', key.modifiers, caps, action, None))
    }

    fn sequence(
        &mut self,
        code: String,
        suffix: char,
        mods: Modifiers,
        caps: bool,
        action: Action,
        text: Option<&str>,
    ) -> String {
        let flags = self.modes.flags();
        let number = modifier_number(mods) + u8::from(caps) * 64;
        let event = match action {
            Action::Repeat if flags & EVENTS != 0 => ":2",
            Action::Release => ":3",
            _ => "",
        };
        let text = text.filter(|_| {
            flags & (ALL_KEYS | TEXT) == (ALL_KEYS | TEXT) && action != Action::Release
        });
        let mut result = String::from("\x1b[");
        let serial = flags & SERIAL != 0;
        let fields = number != 1 || !event.is_empty() || text.is_some() || serial;
        if code != "1" || fields || matches!(suffix, 'u' | '~') {
            result.push_str(&code);
        }
        if fields {
            result.push_str(&format!(";{number}{event}"));
        }
        if text.is_some() || serial {
            result.push(';');
            if let Some(text) = text {
                for (index, ch) in text.chars().enumerate() {
                    if index != 0 {
                        result.push(':');
                    }
                    result.push_str(&u32::from(ch).to_string());
                }
            }
        }
        if serial {
            self.serial = self.serial % i32::MAX as u32 + 1;
            result.push_str(&format!(";{}", self.serial));
        }
        result.push(suffix);
        result
    }
}

fn xterm_key(key: &Keystroke, ch: char, level: u16) -> Option<String> {
    let mods = key.modifiers;
    if level == 0 || mods.platform || !ch.is_ascii() || !(mods.shift || mods.alt || mods.control) {
        return None;
    }
    if !mods.control
        && !mods.alt
        && ch.is_ascii_graphic()
        && (level == 1 || !ch.is_ascii_alphabetic())
    {
        return None;
    }
    if ch == '\x7f' && (level == 1 || (mods.control && !mods.alt && !mods.shift)) {
        return None;
    }
    if level == 1 && !mods.alt && matches!(ch, ' ' | '2'..='8' | '/' | '@'..='\x7f' | '\x1b') {
        return None;
    }
    let ch = if ch == '\x7f' {
        '\x08'
    } else if mods.shift {
        key.key_char
            .as_deref()
            .and_then(|text| text.chars().next())
            .filter(char::is_ascii_graphic)
            .unwrap_or_else(|| ch.to_ascii_uppercase())
    } else {
        ch
    };
    Some(format!(
        "\x1b[27;{};{}~",
        modifier_number(mods),
        u32::from(ch)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(keyboard: &mut Keyboard, bytes: &[u8]) -> String {
        let mut replies = String::new();
        keyboard.advance(bytes, |_, reply, _| {
            if let Some(reply) = reply {
                replies.push_str(&reply);
            }
        });
        replies
    }

    #[test]
    fn keyboard_modes_survive_split_input_and_restore_per_screen() {
        let mut kb = Keyboard::default();
        output(&mut kb, b"\x1b[>");
        assert_eq!(
            output(&mut kb, b"1u\x1b[?u\x1b[?1049h\x1b[?u"),
            "\x1b[?1u\x1b[?0u"
        );
        assert_eq!(
            output(&mut kb, b"\x1b[=8u\x1b[=3;2u\x1b[=1;3u\x1b[?u"),
            "\x1b[?10u"
        );
        assert_eq!(
            output(&mut kb, b"\x1b[>31u\x1b[<u\x1b[?u\x1b[?1049l\x1b[?u"),
            "\x1b[?10u\x1b[?1u"
        );
        assert_eq!(output(&mut kb, b"\x1b[<10u\x1b[?u"), "\x1b[?0u");
    }

    #[test]
    fn disambiguation_keeps_plain_text_and_unmodified_enter_on_the_legacy_path() {
        let mut kb = Keyboard::default();
        output(&mut kb, b"\x1b[>1u");
        for (key, bytes) in [
            ("escape", Some("\x1b[27u")),
            ("ctrl-c", Some("\x1b[99;5u")),
            ("shift-enter", Some("\x1b[13;2u")),
            ("ctrl-enter", Some("\x1b[13;5u")),
            ("ctrl-left", Some("\x1b[1;5D")),
            ("f3", Some("\x1b[13~")),
            ("enter", None),
            ("a", None),
        ] {
            let key = Keystroke::parse(key).unwrap();
            assert_eq!(kb.encode(&key, Action::Press, false).as_deref(), bytes);
            assert!(kb.encode(&key, Action::Release, false).is_none());
        }
    }

    #[test]
    fn kitty_keeps_keypad_presses_separate_from_regular_digits() {
        let mut kb = Keyboard::default();
        output(&mut kb, b"\x1b[>11u");
        let regular = Keystroke::parse("1").unwrap();
        let keypad = Keystroke {
            key: "kp_1".into(),
            ..regular.clone()
        };
        assert_eq!(
            kb.encode(&keypad, Action::Press, false).unwrap(),
            "\x1b[57400u"
        );
        kb.remember_press(&keypad);
        kb.remember_press(&regular);
        assert_eq!(kb.release(&regular, false).unwrap(), "\x1b[49;1:3u");
        assert_eq!(kb.release(&keypad, false).unwrap(), "\x1b[57400;1:3u");
    }

    #[test]
    fn preferred_character_input_yields_to_kitty_only_for_encoded_keys() {
        let mut kb = Keyboard::default();
        let mut event = KeyDownEvent {
            keystroke: Keystroke::parse("shift-a").unwrap(),
            is_held: false,
            prefer_character_input: true,
        };
        event.keystroke.key_char = Some("A".into());
        assert!(kb.encode_down(&event, false).is_none());
        output(&mut kb, b"\x1b[>4;2m\x1b[>3u");
        assert!(kb.encode_down(&event, false).is_none());
        output(&mut kb, b"\x1b[>31u");
        assert_eq!(kb.encode_down(&event, false).unwrap(), "\x1b[97:65;2;65u");
        kb.remember_press(&event.keystroke);
        event.is_held = true;
        assert_eq!(kb.encode_down(&event, false).unwrap(), "\x1b[97:65;2:2;65u");
        kb.remember_press(&event.keystroke);
        assert_eq!(
            kb.release(&event.keystroke, false).unwrap(),
            "\x1b[97:65;2:3u"
        );
        assert!(kb.release(&event.keystroke, false).is_none());
        output(&mut kb, b"\x1b[<2u");
        event.is_held = false;
        assert!(kb.encode_down(&event, false).is_none());
    }

    #[test]
    fn kitty_reports_modifiers_text_repeat_and_release_with_distinct_serials() {
        let mut kb = Keyboard::default();
        output(&mut kb, b"\x1b[>63u");
        let mut key = Keystroke::parse("shift-a").unwrap();
        key.key_char = Some("A".into());
        assert_eq!(
            kb.modifiers_changed(key.modifiers, false),
            "\x1b[57441;2;;1u"
        );
        assert_eq!(
            kb.encode(&key, Action::Press, false).unwrap(),
            "\x1b[97:65;2;65;2u"
        );
        assert_eq!(
            kb.encode(&key, Action::Repeat, false).unwrap(),
            "\x1b[97:65;2:2;65;3u"
        );
        assert_eq!(
            kb.encode(&key, Action::Release, false).unwrap(),
            "\x1b[97:65;2:3;;4u"
        );
        assert_eq!(
            kb.modifiers_changed(Modifiers::default(), false),
            "\x1b[57441;1:3;;5u"
        );
    }

    #[test]
    fn ime_commits_and_release_events_follow_the_requested_modes() {
        let mut kb = Keyboard::default();
        let key = Keystroke::parse("a").unwrap();
        assert!(kb.committed_text("日本").is_none());
        output(&mut kb, b"\x1b[>27u");
        assert_eq!(kb.committed_text("日本").unwrap(), "\x1b[0;1;26085:26412u");
        assert!(kb.release(&key, false).is_none());
        kb.remember_press(&key);
        assert_eq!(kb.release_all(), "\x1b[97;1:3u");
        assert!(kb.release(&key, false).is_none());
    }

    #[test]
    fn xterm_levels_preserve_control_aliases_and_yield_to_kitty() {
        let mut kb = Keyboard::default();
        let ctrl = Keystroke::parse("ctrl-c").unwrap();
        let enter = Keystroke::parse("shift-enter").unwrap();
        assert_eq!(output(&mut kb, b"\x1b[>4;1m\x1b[?4m"), "\x1b[>4;1m");
        assert!(kb.encode(&ctrl, Action::Press, false).is_none());
        assert_eq!(
            kb.encode(&enter, Action::Press, false).unwrap(),
            "\x1b[27;2;13~"
        );
        output(&mut kb, b"\x1b[>4;2m");
        assert_eq!(
            kb.encode(&ctrl, Action::Press, false).unwrap(),
            "\x1b[27;5;99~"
        );
        output(&mut kb, b"\x1b[>1u");
        assert_eq!(
            kb.encode(&ctrl, Action::Press, false).unwrap(),
            "\x1b[99;5u"
        );
        output(&mut kb, b"\x1b[<u\x1b[>4m");
        assert!(kb.encode(&enter, Action::Press, false).is_none());
        assert_eq!(output(&mut kb, b"\x1b[>4;2m\x1bc\x1b[?4m"), "\x1b[>4;0m");
    }
}
