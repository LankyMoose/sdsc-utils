//! External focus memory and auto-paste for universal data input.
//!
//! Universal sessions have no in-app field: committed text is buffered,
//! the previously focused app is restored, and the text is pasted there. The
//! clipboard always carries the text too, so a failed restore still allows a
//! manual Ctrl+V.
//!
//! Immediate input sends each key as a real keystroke instead (see
//! [`send_text`]/[`send_virtual_key`]).

/// Virtual-key codes for [`send_virtual_key`] (platform-independent aliases;
/// the Win32 values are the wire format for `SendInput`).
pub const VK_BACK: u8 = 0x08;
pub const VK_RETURN: u8 = 0x0D;
pub const VK_LEFT: u8 = 0x25;
pub const VK_RIGHT: u8 = 0x27;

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

/// Inject `text` as Unicode keystrokes into whatever holds focus: real
/// keyboard emulation for immediate universal input (one down/up pair per
/// UTF-16 unit, surrogate pairs split naturally). Best effort — returns how
/// many down/up pairs the system accepted. No-op in quiet/automated runs
/// (which must never inject OS input) and off Windows.
pub fn send_text(text: &str) -> u32 {
    #[cfg(windows)]
    {
        use crate::platform::win32;
        if crate::platform::debug_quiet::enabled() || text.is_empty() {
            return 0;
        }
        // SAFETY: plain integer keystroke injection into the system queue;
        // no memory is dereferenced. The whole string goes in one call so a
        // multi-char commit cannot interleave with physical typing.
        unsafe {
            let mut inputs: Vec<win32::SendInputEntry> = Vec::new();
            for unit in text.encode_utf16() {
                inputs.extend(win32::SendInputEntry::unicode_pair(unit));
            }
            let accepted = win32::SendInput(
                inputs.len() as u32,
                inputs.as_mut_ptr(),
                std::mem::size_of::<win32::SendInputEntry>() as i32,
            );
            accepted / 2
        }
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        0
    }
}

/// Press and release a virtual key (Backspace/Enter/arrows) in whatever holds
/// focus. Same best-effort and quiet guard as [`send_text`].
pub fn send_virtual_key(vk: u8) {
    #[cfg(windows)]
    {
        use crate::platform::win32;
        if crate::platform::debug_quiet::enabled() {
            return;
        }
        // SAFETY: same contract as [`send_text`].
        unsafe {
            let mut inputs = win32::SendInputEntry::vk_pair(vk);
            let _ = win32::SendInput(
                inputs.len() as u32,
                inputs.as_mut_ptr(),
                std::mem::size_of::<win32::SendInputEntry>() as i32,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = vk;
    }
}

/// Lowercase exe basename owning `hwnd` (e.g. `"eldenring.exe"`), for the
/// per-app OSK delivery map. `None` when the owner cannot be resolved
/// (unknown handle, denied query, non-Windows): callers fall back to the
/// global default delivery.
pub fn exe_basename_for_hwnd(hwnd: isize) -> Option<String> {
    #[cfg(windows)]
    {
        use crate::platform::win32;
        // SAFETY: opaque HWND from `GetForegroundWindow`; the pid/handle are
        // closed or fail cleanly, never dereferenced.
        unsafe {
            let mut pid = 0u32;
            if win32::GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid == 0 {
                return None;
            }
            let process = win32::OpenProcess(win32::PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process == 0 {
                return None;
            }
            let mut name = vec![0u16; 1024];
            let mut size = name.len() as u32;
            let ok = win32::QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut size);
            win32::CloseHandle(process);
            if ok == 0 {
                return None;
            }
            let path = String::from_utf16_lossy(&name[..size as usize]);
            let base = path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            (!base.is_empty()).then_some(base)
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        None
    }
}
