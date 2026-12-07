use alacritty_terminal::term::TermMode;
use alumnus_sync_protocol::BackspaceMode;
use gpui::Keystroke;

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
    let number = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.control);
    let navigation = match symbol {
        "up" => Some('A'),
        "down" => Some('B'),
        "right" => Some('C'),
        "left" => Some('D'),
        "home" => Some('H'),
        "end" => Some('F'),
        "f1" => Some('P'),
        "f2" => Some('Q'),
        "f3" => Some('R'),
        "f4" => Some('S'),
        _ => None,
    };
    if let Some(code) = navigation {
        let ss3 = symbol.starts_with('f') || mode.contains(TermMode::APP_CURSOR);
        return Some(if number > 1 {
            format!("\x1b[1;{number}{code}")
        } else {
            format!("\x1b{}{code}", if ss3 { 'O' } else { '[' })
        });
    }
    let escape = match symbol {
        "insert" => 2,
        "delete" => 3,
        "pageup" => 5,
        "pagedown" => 6,
        "f5" => 15,
        "f6" => 17,
        "f7" => 18,
        "f8" => 19,
        "f9" => 20,
        "f10" => 21,
        "f11" => 23,
        "f12" => 24,
        _ => 0,
    };
    if escape != 0 {
        let suffix = if number == 1 {
            String::new()
        } else {
            format!(";{number}")
        };
        return Some(format!("\x1b[{escape}{suffix}~"));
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
