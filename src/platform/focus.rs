//! External focus memory and auto-paste for universal data input.
//!
//! Universal sessions have no in-app field: the committed text is buffered,
//! the previously focused app is restored, and the text is pasted there. The
//! clipboard always carries the text too, so a failed restore still allows a
//! manual Ctrl+V.

/// Opaque foreground HWND (`isize`, 0/None when unknown) for later restore.
pub fn foreground_window() -> Option<isize> {
    #[cfg(windows)]
    {
        // SAFETY: returns an opaque window handle; no memory is dereferenced.
        let hwnd = unsafe { crate::platform::win32::GetForegroundWindow() };
        (hwnd != 0).then_some(hwnd)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Restore `hwnd` to the foreground (Alt-tap grants the foreground-change
/// permission, same trick as the shell's `force_foreground`). Returns whether
/// the window is foreground afterwards.
pub fn restore_foreground(hwnd: isize) -> bool {
    #[cfg(windows)]
    {
        use crate::platform::win32;
        // SAFETY: opaque handle captured from `GetForegroundWindow`; these
        // calls only reorder/activate an existing window.
        unsafe {
            if win32::GetForegroundWindow() == hwnd {
                return true;
            }
            win32::keybd_event(win32::VK_MENU, 0, 0, 0);
            win32::keybd_event(win32::VK_MENU, 0, win32::KEYEVENTF_KEYUP, 0);
            let _ = win32::SetForegroundWindow(hwnd);
            win32::GetForegroundWindow() == hwnd
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        false
    }
}

/// Send a Ctrl+V keystroke to whatever holds focus (pastes the clipboard).
pub fn send_paste() {
    #[cfg(windows)]
    {
        use crate::platform::win32;
        // SAFETY: synthetic keystrokes into the system input queue; no memory
        // is dereferenced.
        unsafe {
            const VK_V: u8 = 0x56;
            win32::keybd_event(win32::VK_CONTROL, 0, 0, 0);
            win32::keybd_event(VK_V, 0, 0, 0);
            win32::keybd_event(VK_V, 0, win32::KEYEVENTF_KEYUP, 0);
            win32::keybd_event(win32::VK_CONTROL, 0, win32::KEYEVENTF_KEYUP, 0);
        }
    }
}
