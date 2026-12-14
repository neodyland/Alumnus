use std::{cell::Cell, ffi::c_void};

use xkeysym::key;

thread_local! {
    static KEYPAD: Cell<Option<&'static str>> = const { Cell::new(None) };
}

pub(super) fn current() -> Option<&'static str> {
    KEYPAD.get()
}

fn name(symbol: u32) -> Option<&'static str> {
    Some(match symbol {
        key::KP_0..=key::KP_9 => super::KEYS[(symbol - key::KP_0) as usize].0,
        key::KP_Insert => "kp_0",
        key::KP_End => "kp_1",
        key::KP_Down => "kp_2",
        key::KP_Next => "kp_3",
        key::KP_Left => "kp_4",
        key::KP_Begin => "kp_5",
        key::KP_Right => "kp_6",
        key::KP_Home => "kp_7",
        key::KP_Up => "kp_8",
        key::KP_Prior => "kp_9",
        key::KP_Decimal | key::KP_Delete => "kp_decimal",
        key::KP_Divide => "kp_divide",
        key::KP_Multiply => "kp_multiply",
        key::KP_Subtract => "kp_subtract",
        key::KP_Add => "kp_add",
        key::KP_Enter => "kp_enter",
        key::KP_Equal => "kp_equal",
        key::KP_Separator => "kp_separator",
        _ => return None,
    })
}

unsafe extern "C" {
    fn __real_xkb_state_key_get_one_sym(state: *mut c_void, code: u32) -> u32;
}

// The linker routes GPUI's XKB lookup here before it strips the KP_ prefix.
// Preserve the original keysym for GPUI, including its compose and IME handling.
#[unsafe(no_mangle)]
unsafe extern "C" fn __wrap_xkb_state_key_get_one_sym(state: *mut c_void, code: u32) -> u32 {
    let symbol = unsafe { __real_xkb_state_key_get_one_sym(state, code) };
    KEYPAD.set(name(symbol));
    symbol
}
