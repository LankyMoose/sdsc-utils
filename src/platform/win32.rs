//! Minimal Win32 FFI used by the iced daemon (hotkeys, DPI, no-activate toasts).

#![cfg(windows)]

pub const MOD_NOREPEAT: u32 = 0x4000;
pub const VK_ESCAPE: u32 = 0x1B;
#[cfg(debug_assertions)]
pub const VK_F7: u32 = 0x76;
#[cfg(debug_assertions)]
pub const VK_F8: u32 = 0x77;
pub const HOTKEY_ID: i32 = 0x4454;
#[cfg(debug_assertions)]
pub const HOTKEY_ID_LIGHTBAR_HITCH: i32 = 0x4455;
#[cfg(debug_assertions)]
pub const HOTKEY_ID_INPUT_HITCH: i32 = 0x4456;
pub const WM_HOTKEY: u32 = 0x0312;
pub const WM_QUIT: u32 = 0x0012;
pub const MONITOR_DEFAULTTONULL: u32 = 0;
pub const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
pub const MDT_EFFECTIVE_DPI: u32 = 0;
/// `CURSORINFO.flags` value reporting a visible cursor.
pub const CURSOR_SHOWING: u32 = 0x0000_0001;

pub const GWL_STYLE: i32 = -16;
pub const GWL_EXSTYLE: i32 = -20;
pub const WS_CAPTION: isize = 0x00C0_0000;
pub const WS_THICKFRAME: isize = 0x0004_0000;
pub const WS_EX_NOACTIVATE: isize = 0x0800_0000;
pub const SW_HIDE: i32 = 0;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const SW_SHOW: i32 = 5;
pub const HWND_TOP: isize = 0;
pub const HWND_TOPMOST: isize = -1;
pub const HWND_NOTOPMOST: isize = -2;
pub const SWP_NOSIZE: u32 = 0x0001;
pub const SWP_NOMOVE: u32 = 0x0002;
pub const SWP_NOACTIVATE: u32 = 0x0010;
pub const SWP_SHOWWINDOW: u32 = 0x0040;
pub const VK_MENU: u8 = 0x12;
pub const VK_CONTROL: u8 = 0x11;
pub const KEYEVENTF_KEYUP: u32 = 0x0002;
/// `SendInput` keyboard type.
pub const INPUT_KEYBOARD: u32 = 1;
/// `KEYBDINPUT` flag: `w_scan` is a UTF-16 code unit, not a scancode.
pub const KEYEVENTF_UNICODE: u32 = 0x0004;
pub const KEYEVENTF_SCANCODE: u32 = 0x0008;
pub const VK_BACK: u8 = 0x08;
pub const VK_RETURN: u8 = 0x0D;
pub const VK_LEFT: u8 = 0x25;
pub const VK_RIGHT: u8 = 0x27;
/// `OpenProcess` access right for reading the image path only.
pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
/// Disable DWM open/close/minimize transitions for a window.
pub const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
pub const SWP_FRAMECHANGED: u32 = 0x0020;
pub const RDW_INVALIDATE: u32 = 0x0001;
pub const RDW_ERASE: u32 = 0x0004;
pub const RDW_FRAME: u32 = 0x0400;
pub const RDW_ALLCHILDREN: u32 = 0x0080;

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Default, Debug)]
#[repr(C)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct MonitorInfo {
    pub size: u32,
    pub monitor: Rect,
    pub work: Rect,
    pub flags: u32,
}

/// Mirrors Win32 `CURSORINFO` for [`GetCursorInfo`].
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct CursorInfo {
    pub size: u32,
    pub flags: u32,
    pub cursor: isize,
    pub pos: Point,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Message {
    pub hwnd: isize,
    pub message: u32,
    pub w_param: usize,
    pub l_param: isize,
    pub time: u32,
    pub pt: Point,
}

/// `KEYBDINPUT` for [`SendInput`]: a virtual-key or UTF-16 code-unit press.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct KeybdInput {
    pub w_vk: u16,
    pub w_scan: u16,
    pub dw_flags: u32,
    pub time: u32,
    pub dw_extra_info: usize,
}

/// `INPUT` union for [`SendInput`]. The pad rounds the union to the 32-byte
/// Win32 size so multi-entry strides (and `cbSize`) are exact on 64-bit.
#[derive(Clone, Copy)]
#[repr(C)]
pub union SendInputUnion {
    pub ki: KeybdInput,
    pub _pad: [u64; 4],
}

/// `INPUT` for [`SendInput`]: 40 bytes on 64-bit (type + align + 32 union).
#[derive(Clone, Copy)]
#[repr(C)]
pub struct SendInputEntry {
    pub type_: u32,
    pub _align: u32,
    pub u: SendInputUnion,
}

impl SendInputEntry {
    /// Down/up pair emitting one UTF-16 code unit as a Unicode keystroke.
    /// Union construction is a plain write (`ki` is the only member ever
    /// read back, by Win32 itself), so no `unsafe` is needed here.
    pub fn unicode_pair(unit: u16) -> [Self; 2] {
        [
            Self {
                type_: INPUT_KEYBOARD,
                _align: 0,
                u: SendInputUnion {
                    ki: KeybdInput {
                        w_vk: 0,
                        w_scan: unit,
                        dw_flags: KEYEVENTF_UNICODE,
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            },
            Self {
                type_: INPUT_KEYBOARD,
                _align: 0,
                u: SendInputUnion {
                    ki: KeybdInput {
                        w_vk: 0,
                        w_scan: unit,
                        dw_flags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            },
        ]
    }

    /// Down/up pair for a virtual key (Backspace/Enter/arrows).
    pub fn vk_pair(vk: u8) -> [Self; 2] {
        [
            Self {
                type_: INPUT_KEYBOARD,
                _align: 0,
                u: SendInputUnion {
                    ki: KeybdInput {
                        w_vk: vk as u16,
                        w_scan: 0,
                        dw_flags: 0,
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            },
            Self {
                type_: INPUT_KEYBOARD,
                _align: 0,
                u: SendInputUnion {
                    ki: KeybdInput {
                        w_vk: vk as u16,
                        w_scan: 0,
                        dw_flags: KEYEVENTF_KEYUP,
                        time: 0,
                        dw_extra_info: 0,
                    },
                },
            },
        ]
    }
}

/// Posts `WM_QUIT` to the hotkey worker when the awaiting future is dropped.
pub struct ThreadQuitGuard(pub u32);

impl Drop for ThreadQuitGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                PostThreadMessageW(self.0, WM_QUIT, 0, 0);
            }
        }
    }
}

/// Mark `hwnd` as non-activating and optionally pin it above other apps.
///
/// Toast stays topmost so it clears Cursor / games. When Settings / Launcher /
/// popup are open, raise those HWNDs into the same topmost band *after* the
/// toast (see [`raise_topmost`]) so they keep presents (iced#3108 / #3320).
///
/// # Safety
/// `hwnd` must be a valid Win32 window handle owned by this process.
pub unsafe fn apply_noactivate_exstyle(hwnd: isize, topmost: bool) {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, style | WS_EX_NOACTIVATE);
        let after = if topmost {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        let _ = SetWindowPos(
            hwnd,
            after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// Clear the non-activating style so the window can take focus (buffered
/// overlay presentation steals focus so the game pauses).
///
/// # Safety
/// `hwnd` must be a valid Win32 window handle owned by this process.
pub unsafe fn clear_noactivate_exstyle(hwnd: isize) {
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, style & !WS_EX_NOACTIVATE);
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// Pin `hwnd` to the top of the topmost band without activating it.
///
/// # Safety
/// `hwnd` must be a valid Win32 window handle owned by this process.
pub unsafe fn raise_topmost(hwnd: isize) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

/// Force Win32 to repaint `hwnd` (helps iced pick up a new toast view).
///
/// # Safety
/// `hwnd` must be a valid Win32 window handle owned by this process.
pub unsafe fn invalidate_hwnd(hwnd: isize) {
    unsafe {
        let _ = RedrawWindow(
            hwnd,
            std::ptr::null(),
            0,
            RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN,
        );
    }
}

#[link(name = "dwmapi")]
unsafe extern "system" {
    pub fn DwmSetWindowAttribute(
        hwnd: isize,
        attribute: u32,
        value: *const core::ffi::c_void,
        value_size: u32,
    ) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    pub fn RegisterHotKey(hwnd: isize, id: i32, modifiers: u32, key: u32) -> i32;
    pub fn UnregisterHotKey(hwnd: isize, id: i32) -> i32;
    pub fn GetMessageW(message: *mut Message, hwnd: isize, min: u32, max: u32) -> i32;
    pub fn PostThreadMessageW(thread: u32, message: u32, w_param: usize, l_param: isize) -> i32;
    pub fn GetCursorPos(point: *mut Point) -> i32;
    pub fn MonitorFromPoint(point: Point, flags: u32) -> isize;
    pub fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
    pub fn GetForegroundWindow() -> isize;
    pub fn SetForegroundWindow(hwnd: isize) -> i32;
    pub fn SetActiveWindow(hwnd: isize) -> isize;
    pub fn BringWindowToTop(hwnd: isize) -> i32;
    pub fn keybd_event(b_vk: u8, b_scan: u8, dw_flags: u32, dw_extra_info: usize);
    pub fn GetWindowRect(hwnd: isize, rect: *mut Rect) -> i32;
    pub fn ShowCursor(show: i32) -> i32;
    pub fn GetCursorInfo(info: *mut CursorInfo) -> i32;
    pub fn GetWindowLongW(hwnd: isize, index: i32) -> isize;
    pub fn SetWindowLongW(hwnd: isize, index: i32, value: isize) -> isize;
    pub fn ShowWindow(hwnd: isize, cmd: i32) -> i32;
    pub fn SetWindowPos(
        hwnd: isize,
        insert_after: isize,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
    pub fn RedrawWindow(hwnd: isize, rect: *const Rect, region: isize, flags: u32) -> i32;
    pub fn SendInput(c_inputs: u32, p_inputs: *mut SendInputEntry, cb_size: i32) -> u32;
    pub fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
    pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    pub fn QueryFullProcessImageNameW(
        process: isize,
        flags: u32,
        name: *mut u16,
        size: *mut u32,
    ) -> i32;
    pub fn CloseHandle(handle: isize) -> i32;
    pub fn EnumDisplayMonitors(
        hdc: isize,
        clip: *const Rect,
        callback: unsafe extern "system" fn(isize, isize, *mut Rect, isize) -> i32,
        data: isize,
    ) -> i32;
}

/// Whether the OS currently reports the cursor as visible (`None` when the
/// probe fails; callers treat failure as visible so a balanced `ShowCursor`
/// display counter is never disturbed).
pub fn cursor_visible() -> Option<bool> {
    let mut info = CursorInfo {
        size: std::mem::size_of::<CursorInfo>() as u32,
        ..CursorInfo::default()
    };
    // SAFETY: `info` is caller-owned with `size` initialized as required.
    if unsafe { GetCursorInfo(&mut info) } == 0 {
        return None;
    }
    Some(info.flags & CURSOR_SHOWING != 0)
}

/// One `ShowCursor` step toward visible; returns the new display count.
/// Call only when [`cursor_visible`] reports hidden — each call must pair
/// with a prior hide or the system-wide counter drifts.
///
/// # Safety
/// Safe to call on any thread: `ShowCursor` takes no handles and only
/// adjusts the calling thread's display counter by one step.
pub unsafe fn show_cursor(visible: bool) -> i32 {
    unsafe { ShowCursor(i32::from(visible)) }
}

pub const SWP_NOZORDER: u32 = 0x0004;
pub const MONITORINFOF_PRIMARY: u32 = 0x0001;

/// Full bounds of every monitor, primary flagged (physical pixels).
pub fn monitor_bounds() -> Vec<(Rect, bool)> {
    unsafe extern "system" fn collect(monitor: isize, _: isize, _: *mut Rect, data: isize) -> i32 {
        // SAFETY: `data` is the `&mut Vec` passed below, alive for the call.
        let out = unsafe { &mut *(data as *mut Vec<(Rect, bool)>) };
        let mut info = MonitorInfo {
            size: std::mem::size_of::<MonitorInfo>() as u32,
            ..MonitorInfo::default()
        };
        if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
            out.push((info.monitor, info.flags & MONITORINFOF_PRIMARY != 0));
        }
        1
    }
    let mut out: Vec<(Rect, bool)> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            0,
            std::ptr::null(),
            collect,
            &mut out as *mut Vec<(Rect, bool)> as isize,
        );
    }
    out
}

/// Target top-left for moving a window at `win` on `primary` to the same
/// relative spot on `secondary`, clamped so it stays fully on `secondary`
/// where it fits. `None` when the window is not on `primary`.
pub fn relocate_to_secondary(win: Rect, primary: Rect, secondary: Rect) -> Option<(i32, i32)> {
    let cx = (win.left + win.right) / 2;
    let cy = (win.top + win.bottom) / 2;
    let on_primary =
        cx >= primary.left && cx < primary.right && cy >= primary.top && cy < primary.bottom;
    if !on_primary {
        return None;
    }
    let w = win.right - win.left;
    let h = win.bottom - win.top;
    let clamp = |v: i32, lo: i32, hi: i32| if hi < lo { lo } else { v.clamp(lo, hi) };
    let x = clamp(
        secondary.left + (win.left - primary.left),
        secondary.left,
        secondary.right - w,
    );
    let y = clamp(
        secondary.top + (win.top - primary.top),
        secondary.top,
        secondary.bottom - h,
    );
    Some((x, y))
}

/// Move `hwnd` from the primary to the first secondary monitor (no activation,
/// no z-order change). No-op on single-monitor setups or when already off primary.
///
/// # Safety
/// `hwnd` must be a valid Win32 window handle owned by this process.
pub unsafe fn move_to_secondary_monitor(hwnd: isize) {
    let monitors = monitor_bounds();
    let Some(primary) = monitors.iter().find(|(_, p)| *p).map(|(r, _)| *r) else {
        return;
    };
    let Some(secondary) = monitors.iter().find(|(_, p)| !*p).map(|(r, _)| *r) else {
        return;
    };
    let mut win = Rect::default();
    if unsafe { GetWindowRect(hwnd, &mut win) } == 0 {
        return;
    }
    if let Some((x, y)) = relocate_to_secondary(win, primary, secondary) {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                0,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

/// True when `win` overlaps any monitor rectangle. QA uses this to prove a
/// debug window is fully outside the virtual desktop (not merely unfocused).
pub fn window_intersects_monitors(win: Rect, monitors: &[(Rect, bool)]) -> bool {
    monitors.iter().any(|(monitor, _)| {
        win.left < monitor.right
            && win.right > monitor.left
            && win.top < monitor.bottom
            && win.bottom > monitor.top
    })
}

/// Target top-left that places `win` fully outside every monitor, with a
/// small margin so DWM cannot keep a sliver on-screen. Uses the window's own
/// size so full-screen Launcher/Browser covers are included.
pub fn offscreen_target(win: Rect, monitors: &[(Rect, bool)]) -> (i32, i32) {
    const MARGIN: i32 = 64;
    let Some((min_left, min_top)) = monitors
        .iter()
        .map(|(r, _)| (r.left, r.top))
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1)))
    else {
        return (-10_000, -10_000);
    };
    let w = (win.right - win.left).max(0);
    let h = (win.bottom - win.top).max(0);
    (
        min_left.saturating_sub(w).saturating_sub(MARGIN),
        min_top.saturating_sub(h).saturating_sub(MARGIN),
    )
}

/// Move `hwnd` fully outside every monitor without resizing or activating it.
///
/// The window stays `WS_VISIBLE`: Win32 still delivers paints and iced's
/// offscreen screenshot path still works, but nothing intersects a display.
///
/// # Safety
/// `hwnd` must be a valid Win32 window handle owned by this process.
pub unsafe fn move_offscreen(hwnd: isize) {
    let mut win = Rect::default();
    if unsafe { GetWindowRect(hwnd, &mut win) } == 0 {
        return;
    }
    let monitors = monitor_bounds();
    let (x, y) = offscreen_target(win, &monitors);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            0,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

/// True when the live window rectangle overlaps no monitor.
///
/// # Safety
/// `hwnd` must be a valid Win32 window handle owned by this process.
pub unsafe fn window_is_offscreen(hwnd: isize) -> bool {
    let mut win = Rect::default();
    if unsafe { GetWindowRect(hwnd, &mut win) } == 0 {
        return true;
    }
    !window_intersects_monitors(win, &monitor_bounds())
}

#[cfg(test)]
mod relocate_tests {
    use super::*;

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn keeps_relative_position_on_secondary() {
        let primary = r(0, 0, 1920, 1080);
        let secondary = r(1920, 0, 3840, 1080);
        let win = r(100, 200, 500, 600);
        assert_eq!(
            relocate_to_secondary(win, primary, secondary),
            Some((2020, 200))
        );
    }

    #[test]
    fn clamps_onto_smaller_secondary_and_ignores_off_primary() {
        let primary = r(0, 0, 2560, 1440);
        let secondary = r(-1920, 0, 0, 1080);
        // Bottom-right of a big primary lands clamped inside the smaller one.
        let win = r(2160, 1240, 2560, 1440);
        assert_eq!(
            relocate_to_secondary(win, primary, secondary),
            Some((-400, 880))
        );
        // Already on the secondary: leave it alone.
        assert_eq!(
            relocate_to_secondary(r(-1000, 100, -600, 500), primary, secondary),
            None
        );
    }

    #[test]
    fn offscreen_target_clears_every_monitor() {
        let one = (r(0, 0, 1920, 1080), true);
        let two = (r(-1920, 0, 0, 1080), false);
        let monitors = [one, two];
        for win in [r(0, 0, 800, 600), r(0, 0, 1920, 1080), r(-1920, 0, 0, 1080)] {
            let (x, y) = offscreen_target(win, &monitors);
            let moved = r(x, y, x + (win.right - win.left), y + (win.bottom - win.top));
            assert!(
                !window_intersects_monitors(moved, &monitors),
                "moved={moved:?} monitors={monitors:?}"
            );
        }
    }

    #[test]
    fn intersects_detects_partial_overlap() {
        let monitors = [(r(0, 0, 1920, 1080), true)];
        assert!(window_intersects_monitors(
            r(-100, 100, 100, 200),
            &monitors
        ));
        assert!(window_intersects_monitors(
            r(1800, 900, 2000, 1000),
            &monitors
        ));
        assert!(!window_intersects_monitors(r(-500, -500, 0, 0), &monitors));
        assert!(!window_intersects_monitors(
            r(1920, 0, 2200, 500),
            &monitors
        ));
    }

    /// `SendInput` validates `cbSize` against the real `INPUT` layout, so a
    /// wrong struct size silently injects nothing. Pin the 64-bit layout
    /// (`KEYBDINPUT` is 24 with alignment padding; `INPUT` is 40).
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn send_input_entry_matches_win32_input_layout() {
        assert_eq!(std::mem::size_of::<KeybdInput>(), 24);
        assert_eq!(std::mem::size_of::<SendInputEntry>(), 40);
    }
}

#[link(name = "shcore")]
unsafe extern "system" {
    pub fn GetDpiForMonitor(monitor: isize, dpi_type: u32, dpi_x: *mut u32, dpi_y: *mut u32)
    -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn GetCurrentThreadId() -> u32;
}
