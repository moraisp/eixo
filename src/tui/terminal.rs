//! Terminal setup and the guard that restores it.

use std::sync::Arc;

use super::*;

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
