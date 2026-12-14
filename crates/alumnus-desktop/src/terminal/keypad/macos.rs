use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSEventType};

pub(super) fn current() -> Option<&'static str> {
    let event = NSApplication::sharedApplication(MainThreadMarker::new()?).currentEvent()?;
    if !matches!(event.r#type(), NSEventType::KeyDown | NSEventType::KeyUp) {
        return None;
    }
    // AppKit virtual key codes distinguish keypad Enter from Return.
    Some(match event.keyCode() {
        65 => "kp_decimal",
        67 => "kp_multiply",
        69 => "kp_add",
        75 => "kp_divide",
        76 => "kp_enter",
        78 => "kp_subtract",
        81 => "kp_equal",
        code @ 82..=89 => super::KEYS[usize::from(code - 82)].0,
        91 => "kp_8",
        92 => "kp_9",
        95 => "kp_separator",
        _ => return None,
    })
}
