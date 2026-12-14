use std::{cell::Cell, ptr::null_mut};

use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

thread_local! {
    static KEYPAD: Cell<Option<&'static str>> = const { Cell::new(None) };
}

pub(super) fn current() -> Option<&'static str> {
    KEYPAD.get()
}

fn name(vk: VIRTUAL_KEY, flags: isize) -> Option<&'static str> {
    let extended = flags & (1 << 24) != 0;
    Some(match vk {
        VK_NUMPAD0..=VK_NUMPAD9 => super::KEYS[usize::from(vk - VK_NUMPAD0)].0,
        VK_OEM_NEC_EQUAL => "kp_equal",
        VK_MULTIPLY => "kp_multiply",
        VK_ADD => "kp_add",
        VK_SEPARATOR => "kp_separator",
        VK_SUBTRACT => "kp_subtract",
        VK_DECIMAL => "kp_decimal",
        VK_DIVIDE => "kp_divide",
        VK_RETURN if extended => "kp_enter",
        // Num Lock off. Dedicated navigation keys have the extended bit set.
        VK_INSERT if !extended => "kp_0",
        VK_END if !extended => "kp_1",
        VK_DOWN if !extended => "kp_2",
        VK_NEXT if !extended => "kp_3",
        VK_LEFT if !extended => "kp_4",
        VK_CLEAR if !extended && (flags >> 16) & 0xff == 0x4c => "kp_5",
        VK_RIGHT if !extended => "kp_6",
        VK_HOME if !extended => "kp_7",
        VK_UP if !extended => "kp_8",
        VK_PRIOR if !extended => "kp_9",
        VK_DELETE if !extended => "kp_decimal",
        _ => return None,
    })
}

// GPUI translates key-down before DispatchMessage, so a window procedure is too late.
// Only the current application's UI thread is observed while its terminal has focus.
unsafe extern "system" fn classify(code: i32, wparam: usize, lparam: isize) -> isize {
    if code >= 0 && wparam & PM_REMOVE as usize != 0 {
        // WH_GETMESSAGE provides a valid MSG for the duration of this callback.
        let msg = unsafe { &mut *(lparam as *mut MSG) };
        if matches!(
            msg.message,
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP
        ) {
            let vk = msg.wParam as VIRTUAL_KEY;
            let keypad = name(vk, msg.lParam);
            KEYPAD.set(keypad);
            // GPUI drops VK_CLEAR before dispatch. Give the center key a printable
            // identity while the focused terminal is requesting keypad events.
            if vk == VK_CLEAR && keypad.is_some() {
                msg.wParam = usize::from(VK_NUMPAD5);
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

pub(in crate::terminal) struct Tracker(HHOOK);

impl Tracker {
    pub(in crate::terminal) fn new() -> Self {
        let hook = unsafe {
            SetWindowsHookExW(
                WH_GETMESSAGE,
                Some(classify),
                null_mut(),
                GetCurrentThreadId(),
            )
        };
        if hook.is_null() {
            tracing::warn!(error = %std::io::Error::last_os_error(), "Could not distinguish keypad input");
        }
        Self(hook)
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { UnhookWindowsHookEx(self.0) };
        }
        KEYPAD.set(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_dedicated_keys_and_both_num_lock_states() {
        assert_eq!(name(VK_1, 0), None);
        assert_eq!(name(VK_NUMPAD1, 0), Some("kp_1"));
        assert_eq!(name(VK_END, 0), Some("kp_1"));
        assert_eq!(name(VK_END, 1 << 24), None);
        assert_eq!(name(VK_CLEAR, 0x004c0000), Some("kp_5"));
        assert_eq!(name(VK_CLEAR, 0), None);
        assert_eq!(name(VK_RETURN, 0), None);
        assert_eq!(name(VK_RETURN, 1 << 24), Some("kp_enter"));
    }
}
