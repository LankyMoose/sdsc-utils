//! System clipboard write for universal data input.
//!
//! The universal keyboard/dictation sessions have no in-app text field to feed,
//! so a committed result is copied to the clipboard for pasting into whichever
//! app (usually a game) holds foreground focus. The overlay never activates,
//! so focus stays where the user left it.

/// Copy `text` to the system clipboard, replacing its current contents.
/// Empty/whitespace-only input is a no-op success.
pub fn copy_text(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Ok(());
    }
    #[cfg(windows)]
    return copy_text_windows(text);
    #[cfg(not(windows))]
    return Err("clipboard copy is not supported on this platform".to_string());
}

#[cfg(windows)]
fn copy_text_windows(text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

    /// Win32 clipboard format for UTF-16 text (no longer exported as a const).
    const CF_UNICODETEXT: u32 = 13;

    // UTF-16 with a nul terminator for CF_UNICODETEXT.
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len().saturating_mul(std::mem::size_of::<u16>());
    unsafe {
        OpenClipboard(Some(HWND::default())).map_err(|err| format!("OpenClipboard: {err}"))?;
        // From here every path must close the clipboard before returning.
        let result = (|| {
            EmptyClipboard().map_err(|err| format!("EmptyClipboard: {err}"))?;
            let mem =
                GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|err| format!("GlobalAlloc: {err}"))?;
            let locked = GlobalLock(HGLOBAL(mem.0));
            if locked.is_null() {
                let _ = GlobalFree(Some(mem));
                return Err("GlobalLock returned null".to_string());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), locked as *mut u16, wide.len());
            let _ = GlobalUnlock(mem);
            SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).map_err(|err| {
                let _ = GlobalFree(Some(mem));
                format!("SetClipboardData: {err}")
            })?;
            // Success: the clipboard owns the handle now; do not free it.
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}
