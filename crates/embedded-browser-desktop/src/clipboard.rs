//! Paste: the system clipboard's text. Windows through the Win32 clipboard; Linux through
//! `wl-paste`, `xclip` or `xsel` when one is installed, so no clipboard library is linked.

/// The clipboard's text, if it holds any.
#[cfg(windows)]
pub fn text() -> Option<String> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

    // SAFETY: the clipboard is opened for this thread and closed on every path; the handle
    // is locked while read, and the read stays within `GlobalSize` and the first NUL.
    unsafe {
        if OpenClipboard(0) == 0 {
            return None;
        }
        let text = (|| {
            // A HANDLE (isize) that is an HGLOBAL (a pointer) in windows-sys 0.52.
            let handle = GetClipboardData(u32::from(CF_UNICODETEXT)) as *mut std::ffi::c_void;
            if handle.is_null() {
                return None;
            }
            let ptr = GlobalLock(handle).cast::<u16>();
            if ptr.is_null() {
                return None;
            }
            let units = GlobalSize(handle) / 2;
            let wide = std::slice::from_raw_parts(ptr, units);
            let len = wide.iter().position(|&c| c == 0).unwrap_or(units);
            let text = String::from_utf16_lossy(&wide[..len]);
            GlobalUnlock(handle);
            Some(text)
        })();
        CloseClipboard();
        text
    }
}

#[cfg(not(windows))]
pub fn text() -> Option<String> {
    use std::process::{Command, Stdio};
    let tools: [&[&str]; 3] = [
        &["wl-paste", "--no-newline"],
        &["xclip", "-selection", "clipboard", "-o"],
        &["xsel", "--clipboard", "--output"],
    ];
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    tools
        .iter()
        .filter(|t| wayland || t[0] != "wl-paste")
        .find_map(|t| {
            let out = Command::new(t[0])
                .args(&t[1..])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output()
                .ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
        })
}
