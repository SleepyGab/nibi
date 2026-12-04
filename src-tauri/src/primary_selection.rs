//! The Linux PRIMARY selection (the text last highlighted, pasted with
//! middle-click). Shift+Insert reads it instead of the clipboard in many
//! terminals (kitty, Ghostty, Alacritty, foot, xterm, VTE/GNOME Terminal),
//! while GUI apps read the clipboard. Writing the transcript to both lets one
//! Shift+Insert paste it everywhere.
//!
//! Wayland uses wl-clipboard when it is installed (the same tool Handy uses for
//! the clipboard there); everything else goes through arboard.

mod transfer;

use log::{debug, warn};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use crate::utils::is_wayland;
use arboard::{ClearExtLinux, Clipboard, GetExtLinux, LinuxClipboardKind, SetExtLinux};

/// A frozen selection owner must not hang the paste: wl-paste waits for it.
const READ_TIMEOUT: Duration = Duration::from_millis(500);

/// arboard serves X11 selections from a background context that lives as
/// long as a `Clipboard` does, so keep one for the life of the process.
static ARBOARD: Mutex<Option<Clipboard>> = Mutex::new(None);

fn with_arboard<T>(
    f: impl FnOnce(&mut Clipboard) -> Result<T, arboard::Error>,
) -> Result<T, String> {
    let mut guard = ARBOARD.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(Clipboard::new().map_err(|e| format!("Failed to open clipboard: {e}"))?);
    }
    f(guard.as_mut().expect("initialized above")).map_err(|e| e.to_string())
}

fn use_wl_clipboard() -> bool {
    is_wayland() && which("wl-copy") && which("wl-paste")
}

fn which(tool: &str) -> bool {
    Command::new("which")
        .arg(tool)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Snapshot PRIMARY before replacing it. A failed Wayland transfer leaves the
/// selection untouched. An empty or unavailable text selection has no snapshot.
pub fn read() -> Result<Option<String>, String> {
    if use_wl_clipboard() {
        let mut command = Command::new("wl-paste");
        command.args(["--primary", "--no-newline", "--type", "text"]);
        return transfer::read_text(command, READ_TIMEOUT)
            .map_err(|e| format!("Failed to save the primary selection: {e}"));
    }
    Ok(
        with_arboard(|c| c.get().clipboard(LinuxClipboardKind::Primary).text())
            .map_err(|e| debug!("No primary selection to save: {e}"))
            .ok()
            .filter(|text| !text.is_empty()),
    )
}

/// Puts `text` on PRIMARY.
pub fn write(text: &str) -> Result<(), String> {
    if use_wl_clipboard() {
        let mut command = Command::new("wl-copy");
        command.args(["--primary", "--type", "text/plain;charset=utf-8"]);
        return transfer::write_text(command, text)
            .map_err(|e| format!("Failed to write the primary selection: {e}"));
    }
    with_arboard(|c| c.set().clipboard(LinuxClipboardKind::Primary).text(text))
}

/// Puts back what [`read`] saved, or empties PRIMARY if there was nothing.
pub fn restore(saved: Option<String>) {
    let result = match saved {
        Some(text) => write(&text),
        None => clear(),
    };
    if let Err(e) = result {
        warn!("Failed to restore the primary selection: {e}");
    }
}

fn clear() -> Result<(), String> {
    if use_wl_clipboard() {
        let status = Command::new("wl-copy")
            .args(["--primary", "--clear"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| format!("Failed to execute wl-copy: {e}"))?;
        return if status.success() {
            Ok(())
        } else {
            Err("wl-copy --primary --clear failed".into())
        };
    }
    with_arboard(|c| c.clear_with().clipboard(LinuxClipboardKind::Primary))
}
