use alacritty_terminal::term::TermMode;
use alumnus_sync_protocol::BackspaceMode;
use gpui::{Keystroke, Modifiers};

pub(super) fn modifier_number(mods: Modifiers) -> u8 {
    1 + u8::from(mods.shift)
        + 2 * u8::from(mods.alt)
        + 4 * u8::from(mods.control)
        + 8 * u8::from(mods.platform)
}

pub(super) fn functional_key(symbol: &str) -> Option<(u32, char)> {
    Some(match symbol {
        "up" => (1, 'A'),
        "down" => (1, 'B'),
        "right" => (1, 'C'),
        "left" => (1, 'D'),
        "home" => (1, 'H'),
        "end" => (1, 'F'),
        "f1" => (1, 'P'),
        "f2" => (1, 'Q'),
        "f3" => (1, 'R'),
        "f4" => (1, 'S'),
        "insert" => (2, '~'),
        "delete" => (3, '~'),
        "pageup" => (5, '~'),
        "pagedown" => (6, '~'),
        "f5" => (15, '~'),
        "f6" => (17, '~'),
        "f7" => (18, '~'),
        "f8" => (19, '~'),
        "f9" => (20, '~'),
        "f10" => (21, '~'),
        "f11" => (23, '~'),
        "f12" => (24, '~'),
        _ => return None,
    })
}

pub(super) fn encode_key(
    key: &Keystroke,
    mode: TermMode,
    backspace: BackspaceMode,
) -> Option<String> {
    let mods = key.modifiers;
    if mods.platform || (mods.alt && mods.control && key.key_char.is_some()) {
        return None;
    }
    let symbol = key.key.as_str();
    let number = modifier_number(mods);
    if mode.contains(TermMode::APP_KEYPAD) && symbol.starts_with("kp_") {
        return super::keypad::application_sequence(symbol, number);
    }
    if let Some((value, code)) = functional_key(symbol) {
        let ss3 = symbol.starts_with('f') || mode.contains(TermMode::APP_CURSOR);
        return Some(if number > 1 {
            format!("\x1b[{value};{number}{code}")
        } else if code == '~' {
            format!("\x1b[{value}~")
        } else {
            format!("\x1b{}{code}", if ss3 { 'O' } else { '[' })
        });
    }
    if symbol == "tab" && mods.shift {
        return Some("\x1b[Z".into());
    }
    let control = match symbol {
        "enter" => Some(b'\r'),
        "backspace" => Some(backspace.byte()),
        "tab" => Some(b'\t'),
        "escape" => Some(0x1b),
        "[" | "3" if mods.control => Some(0x1b),
        "\\" | "4" if mods.control => Some(0x1c),
        "]" | "5" if mods.control => Some(0x1d),
        "^" | "6" if mods.control => Some(0x1e),
        "_" | "7" | "/" if mods.control => Some(0x1f),
        "@" | "2" | "space" if mods.control => Some(0),
        "8" if mods.control => Some(0x7f),
        _ if mods.control && symbol.len() == 1 && symbol.as_bytes()[0].is_ascii_alphabetic() => {
            Some(symbol.as_bytes()[0].to_ascii_uppercase() & 0x1f)
        }
        _ => None,
    };
    let mut text = if let Some(byte) = control {
        char::from(byte).to_string()
    } else if mods.alt && !mods.control && symbol.chars().count() == 1 {
        key.key_char.as_deref().unwrap_or(symbol).to_owned()
    } else {
        return None;
    };
    if mods.alt {
        text.insert(0, '\x1b');
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_terminal_control_and_function_keys() {
        for (key, bytes) in [
            ("ctrl-c", "\x03"),
            ("ctrl-[", "\x1b"),
            ("alt-a", "\x1ba"),
            ("f5", "\x1b[15~"),
            ("ctrl-left", "\x1b[1;5D"),
        ] {
            assert_eq!(
                encode_key(
                    &Keystroke::parse(key).unwrap(),
                    TermMode::empty(),
                    BackspaceMode::Default
                )
                .as_deref(),
                Some(bytes)
            );
        }
        assert_eq!(
            encode_key(
                &Keystroke::parse("up").unwrap(),
                TermMode::APP_CURSOR,
                BackspaceMode::Default
            )
            .as_deref(),
            Some("\x1bOA")
        );
    }

    #[test]
    fn application_keypad_switches_without_reinterpreting_the_number_row() {
        use crate::terminal::emulator::{GridSize, Replies};
        use alacritty_terminal::{Term, vte::ansi::Processor};

        let grid = GridSize {
            columns: 10,
            rows: 4,
            width: 0,
            height: 0,
        };
        let mut term = Term::new(Default::default(), &grid, Replies::default());
        let mut parser: Processor = Processor::new();
        let encode = |symbol: &str, mode| {
            let key = Keystroke {
                key: symbol.into(),
                ..Default::default()
            };
            encode_key(&key, mode, BackspaceMode::Default)
        };
        parser.advance(&mut term, b"\x1b=");
        assert!(encode("1", *term.mode()).is_none());
        assert_eq!(encode("enter", *term.mode()).as_deref(), Some("\r"));
        for (key, expected) in [
            ("kp_0", "\x1bOp"),
            ("kp_9", "\x1bOy"),
            ("kp_enter", "\x1bOM"),
            ("kp_decimal", "\x1bOn"),
            ("kp_divide", "\x1bOo"),
            ("kp_add", "\x1bOk"),
            ("kp_multiply", "\x1bOj"),
            ("kp_subtract", "\x1bOm"),
        ] {
            assert_eq!(encode(key, *term.mode()).as_deref(), Some(expected));
        }
        parser.advance(&mut term, b"\x1b>");
        assert!(encode("kp_1", *term.mode()).is_none());
    }

    #[test]
    fn backspace_uses_the_host_preference() {
        let key = Keystroke::parse("backspace").unwrap();
        assert_eq!(
            encode_key(&key, TermMode::empty(), BackspaceMode::Default),
            Some("\x7f".into())
        );
        assert_eq!(
            encode_key(&key, TermMode::empty(), BackspaceMode::ControlH),
            Some("\x08".into())
        );
    }
}
