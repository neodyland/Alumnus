//! Recover the keypad identity before GPUI's normalized keystroke reaches the encoder.

use gpui::Keystroke;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux::current;
#[cfg(target_os = "macos")]
use macos::current;
#[cfg(windows)]
pub(super) use windows::Tracker;
#[cfg(windows)]
use windows::current;

// Ordered by Kitty functional key code, starting at KP_0.
const KEYS: [(&str, char); 18] = [
    ("kp_0", 'p'),
    ("kp_1", 'q'),
    ("kp_2", 'r'),
    ("kp_3", 's'),
    ("kp_4", 't'),
    ("kp_5", 'u'),
    ("kp_6", 'v'),
    ("kp_7", 'w'),
    ("kp_8", 'x'),
    ("kp_9", 'y'),
    ("kp_decimal", 'n'),
    ("kp_divide", 'o'),
    ("kp_multiply", 'j'),
    ("kp_subtract", 'm'),
    ("kp_add", 'k'),
    ("kp_enter", 'M'),
    ("kp_equal", 'X'),
    ("kp_separator", 'l'),
];

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn current() -> Option<&'static str> {
    None
}

pub(super) fn normalize(key: &Keystroke) -> Option<Keystroke> {
    let name = current()?;
    Some(Keystroke {
        key: name.to_owned(),
        ..key.clone()
    })
}

pub(super) fn kitty_code(symbol: &str) -> Option<u32> {
    let index = KEYS.iter().position(|(name, _)| symbol == *name)?;
    Some(57399 + index as u32)
}

pub(super) fn application_sequence(symbol: &str, modifier: u8) -> Option<String> {
    let &(_, suffix) = KEYS.iter().find(|(name, _)| symbol == *name)?;
    Some(if modifier == 1 {
        format!("\x1bO{suffix}")
    } else {
        format!("\x1bO{modifier}{suffix}")
    })
}
