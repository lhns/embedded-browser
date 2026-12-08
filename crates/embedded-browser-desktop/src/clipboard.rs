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

/// A helper that does not answer within this is given up (and killed): paste must not hang
/// the window.
#[cfg(not(windows))]
const HELPER_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);

#[cfg(not(windows))]
pub fn text() -> Option<String> {
    let tools: [&[&str]; 3] = [
        &["wl-paste", "--no-newline"],
        &["xclip", "-selection", "clipboard", "-o"],
        &["xsel", "--clipboard", "--output"],
    ];
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    tools
        .iter()
        .filter(|t| wayland || t[0] != "wl-paste")
        .find_map(|t| run(t))
}

/// Run `cmd` with a timeout; its standard output if it succeeded.
#[cfg(not(windows))]
fn run(cmd: &[&str]) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new(cmd[0])
        .args(&cmd[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Read on a thread: a large clipboard fills the pipe before the helper exits.
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        buf
    });
    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < HELPER_TIMEOUT => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    let bytes = reader.join().ok()?;
    status
        .success()
        .then(|| String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(all(test, not(windows)))]
mod tests {
    #[test]
    fn a_helper_that_hangs_is_given_up() {
        let start = std::time::Instant::now();
        assert_eq!(super::run(&["sleep", "5"]), None);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(super::run(&["echo", "hi"]).as_deref(), Some("hi\n"));
    }
}
