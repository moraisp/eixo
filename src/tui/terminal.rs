//! Terminal setup and the guard that restores it.

use std::sync::Arc;

use super::*;

#[cfg(unix)]
fn has_da1_response(buf: &[u8]) -> bool {
    let mut i = 0usize;
    while i + 3 < buf.len() {
        if buf[i] == 0x1b && buf[i + 1] == b'[' && buf[i + 2] == b'?' {
            let mut j = i + 3;
            while j < buf.len() && (buf[j].is_ascii_digit() || buf[j] == b';') {
                j += 1;
            }
            if j > i + 3 && j < buf.len() && buf[j] == b'c' {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Queries the terminal's live foreground (OSC 10), background (OSC 11), and
/// ANSI 1..6 colors while stdin has no active reader. Terminates as soon as
/// DA1 (`\x1b[?...c`) returns or `timeout` elapses.
/// When `skip_if_pending_input` is true (e.g. on `FocusGained`), bails out if
/// unread bytes are already queued on `/dev/tty` so focus clicks or type-ahead
/// keystrokes are not swallowed.
#[cfg(unix)]
pub(super) fn probe_terminal_colors(
    timeout: Duration,
    skip_if_pending_input: bool,
) -> Option<crate::ui::theme::TerminalColors> {
    use std::io::Read;
    use std::os::unix::io::AsRawFd;

    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    let fd = tty.as_raw_fd();
    if skip_if_pending_input {
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, 0) };
        if ready > 0 && (pfd.revents & libc::POLLIN) != 0 {
            return None;
        }
    }
    let query = concat!(
        "\x1b]10;?\x1b\\",
        "\x1b]11;?\x1b\\",
        "\x1b]4;1;?\x1b\\",
        "\x1b]4;2;?\x1b\\",
        "\x1b]4;3;?\x1b\\",
        "\x1b]4;4;?\x1b\\",
        "\x1b]4;5;?\x1b\\",
        "\x1b]4;6;?\x1b\\",
        "\x1b[c"
    );
    tty.write_all(query.as_bytes()).ok()?;
    tty.flush().ok()?;

    let deadline = Instant::now() + timeout;
    let mut buf = Vec::with_capacity(512);
    let mut tmp = [0u8; 256];

    while Instant::now() < deadline && buf.len() < 4096 {
        let rem_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(i32::MAX as u128) as i32;
        if rem_ms <= 0 {
            break;
        }
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, rem_ms) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if ready == 0 || (pfd.revents & libc::POLLIN) == 0 {
            break;
        }
        match tty.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if has_da1_response(&buf) {
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let parsed = crate::ui::theme::parse_terminal_color_responses(&buf);
    parsed.bg.is_some().then_some(parsed)
}

#[cfg(not(unix))]
pub(super) fn probe_terminal_colors(
    _timeout: Duration,
    _skip_if_pending_input: bool,
) -> Option<crate::ui::theme::TerminalColors> {
    None
}

pub(super) fn should_probe_terminal_colors(theme_setting: &str) -> bool {
    let env_set = std::env::var_os("EIXO_THEME")
        .and_then(|v| v.into_string().ok())
        .is_some_and(|s| !s.trim().is_empty());
    !env_set && matches!(theme_setting.trim(), "" | "auto")
}

pub(super) fn enable_mouse_tracking(out: &mut impl Write) {
    // ?1000h normal clicks, ?1002h button-event drags, ?1006h SGR coordinates.
    // Omits ?1003h (hover flood) and obsolete ?1015h.
    let _ = out.write_all(b"\x1b[?1000h\x1b[?1002h\x1b[?1006h");
    let _ = out.flush();
}

pub(super) fn disable_mouse_tracking(out: &mut impl Write) {
    let _ = out.write_all(b"\x1b[?1006l\x1b[?1002l\x1b[?1000l");
    let _ = out.flush();
}

pub(super) struct TerminalGuard {
    pub(super) kitty_kbd_pushed: bool,
    pub(super) kitty_enabled: bool,
    restored: Arc<std::sync::atomic::AtomicBool>,
}

impl TerminalGuard {
    pub(super) fn new(kitty_kbd_pushed: bool, kitty_enabled: bool) -> Self {
        Self {
            kitty_kbd_pushed,
            kitty_enabled,
            restored: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Lets a panic of this thread be read: its message would vanish with the alternate screen.
    pub(super) fn restore_before_panic(&self) {
        let (kitty_kbd_pushed, kitty_enabled) = (self.kitty_kbd_pushed, self.kitty_enabled);
        let restored = Arc::clone(&self.restored);
        let ui_thread = std::thread::current().id();
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().id() == ui_thread
                && !restored.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                restore_terminal(kitty_kbd_pushed, kitty_enabled);
            }
            default_hook(info);
        }));
    }
}

fn restore_terminal(kitty_kbd_pushed: bool, kitty_enabled: bool) {
    let mut out = io::stdout();
    // Clear terminal status / progress / title (keep OSC 7577 intact for crash recovery).
    let _ = out.write_all(b"\x1b]7501;state=clear\x1b\\\x1b]9;4;0\x07\x1b]0;\x07");
    if kitty_enabled {
        let _ = out.write_all(encode_kitty_delete_all_and_free().as_bytes());
        let _ = out.flush();
    }
    if kitty_kbd_pushed {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    disable_mouse_tracking(&mut out);
    let _ = execute!(
        out,
        DisableBracketedPaste,
        DisableFocusChange,
        crossterm::cursor::Show,
        LeaveAlternateScreen
    );
    let _ = disable_raw_mode();
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if !self
            .restored
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            restore_terminal(self.kitty_kbd_pushed, self.kitty_enabled);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::has_da1_response;

    #[test]
    fn has_da1_response_recognizes_complete_sequences_only() {
        assert!(has_da1_response(b"\x1b[?62;22c"));
        assert!(has_da1_response(b"\x1b]11;rgb:00/00/00\x1b\\\x1b[?1;2c"));
        assert!(!has_da1_response(b"\x1b[?62;22"));
        assert!(!has_da1_response(b"\x1b[?c"));
        assert!(!has_da1_response(b"\x1b[?62;22m"));
        assert!(!has_da1_response(b"plain text"));
    }
}
