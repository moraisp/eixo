use crate::ui::text::has_control_chars;
use std::io::{self, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OscState {
    Idle,
    Working,
    Blocked,
    Done,
    Error,
    Clear,
}

impl OscState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Error => "error",
            Self::Clear => "clear",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockedKind {
    Permission,
    Question,
    Auth,
}

impl BlockedKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Auth => "auth",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyProtocol {
    Osc99,
    Osc777,
    Osc9,
}

fn sanitize_single_line(s: &str, max_chars: usize) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() > max_chars {
        trimmed.chars().take(max_chars).collect()
    } else {
        trimmed.to_string()
    }
}

fn detect_notify_protocol() -> NotifyProtocol {
    let term_program = std::env::var("TERM_PROGRAM")
        .unwrap_or_default()
        .to_lowercase();
    let term = std::env::var("TERM").unwrap_or_default().to_lowercase();
    if term_program.contains("kitty")
        || term_program.contains("ghostty")
        || std::env::var("KITTY_WINDOW_ID").is_ok()
        || term.contains("kitty")
        || term.contains("ghostty")
    {
        NotifyProtocol::Osc99
    } else if term_program.contains("wezterm")
        || term_program.contains("foot")
        || term_program.contains("rxvt")
    {
        NotifyProtocol::Osc777
    } else {
        NotifyProtocol::Osc9
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn format_osc7501(
    state: OscState,
    app: Option<&str>,
    kind: Option<BlockedKind>,
    progress: Option<u8>,
    title: Option<&str>,
    msg: Option<&str>,
    record_id: Option<&str>,
) -> String {
    let mut parts = Vec::with_capacity(7);
    if let Some(id) =
        record_id.filter(|s| !s.is_empty() && !has_control_chars(s) && !s.contains(':'))
    {
        parts.push(format!("id={id}"));
    }
    parts.push(format!("state={}", state.as_str()));
    if state != OscState::Clear {
        if let Some(app_name) =
            app.filter(|s| !s.is_empty() && !has_control_chars(s) && !s.contains(':'))
        {
            parts.push(format!("app={app_name}"));
        }
        if state == OscState::Blocked {
            if let Some(k) = kind {
                parts.push(format!("kind={}", k.as_str()));
            }
        }
        if matches!(state, OscState::Working | OscState::Blocked) {
            if let Some(pct) = progress {
                parts.push(format!("progress={}", pct.min(100)));
            }
        }
        if let Some(t) = title
            .map(|s| sanitize_single_line(s, 120))
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("title={}", B64.encode(t.as_bytes())));
        }
        if let Some(m) = msg
            .map(|s| sanitize_single_line(s, 200))
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("msg={}", B64.encode(m.as_bytes())));
        }
    }
    format!("\x1b]7501;{}\x1b\\", parts.join(":"))
}

pub fn format_osc7577_set(
    token: &str,
    pid: u32,
    unix_secs: u64,
    argv: &[String],
    cwd: Option<&str>,
) -> Option<String> {
    if token.is_empty() || argv.is_empty() || argv.len() > 64 {
        return None;
    }
    if argv.iter().any(|a| has_control_chars(a)) {
        return None;
    }
    let encoded_argv = argv
        .iter()
        .map(|a| B64.encode(a.as_bytes()))
        .collect::<Vec<_>>()
        .join(",");
    let mut body = format!("pid={pid}:time={unix_secs}:argv={encoded_argv}");
    if let Some(dir) = cwd.filter(|d| d.starts_with('/') && !has_control_chars(d)) {
        body.push_str(&format!(":cwd={}", B64.encode(dir.as_bytes())));
    }
    let mut hasher = Sha256::new();
    hasher.update(format!("{body}:{token}").as_bytes());
    let mac = hex::encode(hasher.finalize());
    Some(format!("\x1b]7577;{body}:mac={mac}\x1b\\"))
}

pub fn format_osc7577_clear(token: &str, pid: u32, unix_secs: u64) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    let body = format!("pid={pid}:time={unix_secs}:clear=1");
    let mut hasher = Sha256::new();
    hasher.update(format!("{body}:{token}").as_bytes());
    let mac = hex::encode(hasher.finalize());
    Some(format!("\x1b]7577;{body}:mac={mac}\x1b\\"))
}

pub fn format_osc_title(title: &str) -> String {
    let clean = sanitize_single_line(title, 120);
    format!("\x1b]0;{clean}\x07\x1b]2;{clean}\x07")
}

pub fn format_osc7_cwd(cwd: &str) -> String {
    let raw_host = std::env::var("HOSTNAME")
        .or_else(|_| std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()))
        .unwrap_or_else(|_| "localhost".into());
    let host: String = raw_host
        .chars()
        .filter(|c| c.is_ascii_graphic() && !matches!(c, '/' | '?' | '#'))
        .collect();
    let host = if host.is_empty() { "localhost" } else { &host };
    let encoded: String = cwd
        .bytes()
        .flat_map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                vec![b as char]
            }
            _ => format!("%{b:02X}").chars().collect(),
        })
        .collect();
    format!("\x1b]7;file://{host}{encoded}\x1b\\")
}

pub fn format_osc9_4_progress(state: OscState, progress: Option<u8>) -> String {
    match state {
        OscState::Idle | OscState::Done | OscState::Clear => "\x1b]9;4;0\x07".into(),
        OscState::Working => {
            if let Some(pct) = progress {
                format!("\x1b]9;4;1;{}\x07", pct.min(100))
            } else {
                "\x1b]9;4;3\x07".into()
            }
        }
        OscState::Blocked => "\x1b]9;4;4\x07".into(),
        OscState::Error => "\x1b]9;4;2\x07".into(),
    }
}

pub fn format_notification(title: &str, body: &str, proto: NotifyProtocol) -> String {
    let t = sanitize_single_line(title, 80);
    let b = sanitize_single_line(body, 200);
    match proto {
        NotifyProtocol::Osc99 => {
            format!("\x1b]99;i=eixo:d=0;{t}\x1b\\\x1b]99;i=eixo:d=1:p=body;{b}\x1b\\")
        }
        NotifyProtocol::Osc777 => {
            let safe_t = t.replace(';', " ");
            format!("\x1b]777;notify;{safe_t};{b}\x07")
        }
        NotifyProtocol::Osc9 => {
            let safe_t = t.replace(';', " ");
            format!("\x1b]9;{safe_t}: {b}\x07")
        }
    }
}

pub fn format_osc52_copy(text: &str) -> String {
    format!("\x1b]52;c;{}\x07", B64.encode(text.as_bytes()))
}

#[derive(Debug)]
pub struct TerminalProto {
    osc7577_token: Option<String>,
    /// None sends no notifications.
    notify_proto: Option<NotifyProtocol>,
    focused: bool,
    enabled: bool,
    pid: u32,
    exe_path: String,
    active_app: String,
    active_title: String,
    last_state: OscState,
    last_kind: Option<BlockedKind>,
    last_progress: Option<u8>,
    last_msg: Option<String>,
    /// All that would have gone to the terminal.
    #[cfg(test)]
    pub sent: std::cell::RefCell<String>,
}

impl TerminalProto {
    pub fn new(osc7577_token: Option<String>, enabled: bool) -> Self {
        let exe_path = crate::hot_reload::resolve_self_exe()
            .and_then(|p| p.to_str().map(String::from))
            .unwrap_or_else(|| "eixo".into());
        Self {
            osc7577_token,
            notify_proto: Some(detect_notify_protocol()),
            focused: true,
            enabled,
            pid: std::process::id(),
            exe_path,
            active_app: "antigravity".into(),
            active_title: "eixo".into(),
            last_state: OscState::Idle,
            last_kind: None,
            last_progress: None,
            last_msg: None,
            #[cfg(test)]
            sent: Default::default(),
        }
    }

    /// For a session that is not the one of this terminal.
    pub fn silent() -> Self {
        Self::new(None, false)
    }

    /// Reports the status, but never notifies. The orchestrator does that for its executors.
    pub fn for_viewer() -> Self {
        Self {
            notify_proto: None,
            ..Self::new(None, true)
        }
    }

    fn emit_raw(&self, seq: &str) {
        #[cfg(test)]
        self.sent.borrow_mut().push_str(seq);
        if !self.enabled || seq.is_empty() {
            return;
        }
        let mut out = io::stdout();
        let _ = out.write_all(seq.as_bytes());
        let _ = out.flush();
    }

    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    pub fn set_cwd(&self, cwd: &str) {
        self.emit_raw(&format_osc7_cwd(cwd));
    }

    pub fn set_title(&mut self, title: &str) {
        self.active_title = sanitize_single_line(title, 120);
        self.emit_raw(&format_osc_title(&self.active_title));
    }

    /// Update window/tab title (OSC 0/2) and refresh the current OSC 7501 status title
    /// without altering the reported state or triggering a notification.
    pub fn update_status_title(&mut self, title: &str) {
        self.set_title(title);
        if self.last_state != OscState::Clear {
            let seq = format_osc7501(
                self.last_state,
                Some(&self.active_app),
                self.last_kind,
                self.last_progress,
                Some(&self.active_title),
                self.last_msg.as_deref(),
                None,
            );
            self.emit_raw(&seq);
        }
    }

    pub fn report_status(
        &mut self,
        state: OscState,
        app: &str,
        kind: Option<BlockedKind>,
        progress: Option<u8>,
        title: Option<&str>,
        msg: Option<&str>,
    ) {
        self.active_app = app.to_string();
        if let Some(t) = title {
            self.active_title = sanitize_single_line(t, 120);
        }
        self.last_kind = kind;
        self.last_progress = progress;
        self.last_msg = msg.map(String::from);
        let seq = format_osc7501(
            state,
            Some(app),
            kind,
            progress,
            Some(&self.active_title),
            msg,
            None,
        );
        self.emit_raw(&seq);
        self.emit_raw(&format_osc9_4_progress(state, progress));

        // Fire focus-aware desktop notification when transitioning while unfocused.
        let should_notify = !self.focused
            && state != self.last_state
            && matches!(state, OscState::Done | OscState::Blocked | OscState::Error);
        if should_notify {
            let body = msg.unwrap_or(match state {
                OscState::Done => "Turn finished",
                OscState::Blocked => "Waiting for your input",
                OscState::Error => "Turn failed",
                _ => "",
            });
            if let Some(notify_proto) = self.notify_proto {
                self.emit_raw(&format_notification(&self.active_title, body, notify_proto));
            }
        }
        self.last_state = state;
    }

    pub fn is_blocked(&self) -> bool {
        self.last_state == OscState::Blocked
    }

    pub fn is_working(&self) -> bool {
        self.last_state == OscState::Working
    }

    /// Reports that something waits for the user. `notifies` also if something else did already.
    pub fn report_blocked(
        &mut self,
        app: &str,
        kind: BlockedKind,
        title: &str,
        text: &str,
        notifies: bool,
    ) {
        // A notification goes out when the state changes.
        self.last_state = match notifies {
            true => OscState::Working,
            false => OscState::Blocked,
        };
        self.report_status(
            OscState::Blocked,
            app,
            Some(kind),
            None,
            Some(title),
            Some(text),
        );
    }

    pub fn report_subagent(
        &self,
        subagent_id: &str,
        state: OscState,
        app: &str,
        title: Option<&str>,
        msg: Option<&str>,
    ) {
        let clean_id: String = sanitize_single_line(subagent_id, 64)
            .chars()
            .filter(|c| !matches!(c, ':' | ' '))
            .collect();
        let rec_id = format!("subagent/{clean_id}");
        let seq = format_osc7501(state, Some(app), None, None, title, msg, Some(&rec_id));
        self.emit_raw(&seq);
    }

    pub fn exe_path(&self) -> &str {
        &self.exe_path
    }

    pub fn register_resume_argv(&self, argv: &[String], cwd: &str) {
        let Some(ref token) = self.osc7577_token else {
            return;
        };
        if let Some(seq) = format_osc7577_set(token, self.pid, now_unix_secs(), argv, Some(cwd)) {
            self.emit_raw(&seq);
        }
    }

    pub fn clear_resume(&self) {
        let Some(ref token) = self.osc7577_token else {
            return;
        };
        if let Some(seq) = format_osc7577_clear(token, self.pid, now_unix_secs()) {
            self.emit_raw(&seq);
        }
    }

    pub fn clear_on_exit(&mut self, intentional_exit: bool) {
        self.emit_raw(&format_osc7501(
            OscState::Clear,
            Some(&self.active_app),
            None,
            None,
            None,
            None,
            None,
        ));
        self.emit_raw(&format_osc9_4_progress(OscState::Clear, None));
        self.emit_raw(&format_osc_title(""));
        if intentional_exit {
            self.clear_resume();
        }
    }

    pub fn copy_clipboard(&self, text: &str) {
        self.emit_raw(&format_osc52_copy(text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc7501_encodes_state_app_kind_progress_title_msg() {
        let seq = format_osc7501(
            OscState::Blocked,
            Some("antigravity"),
            Some(BlockedKind::Permission),
            Some(42),
            Some("Fix tests"),
            Some("Allow bash?"),
            None,
        );
        let t = B64.encode("Fix tests".as_bytes());
        let m = B64.encode("Allow bash?".as_bytes());
        assert_eq!(
            seq,
            format!("\x1b]7501;state=blocked:app=antigravity:kind=permission:progress=42:title={t}:msg={m}\x1b\\")
        );
    }

    #[test]
    fn osc7501_subagent_and_clear() {
        let sub = format_osc7501(
            OscState::Working,
            Some("codex"),
            None,
            None,
            None,
            Some("Running"),
            Some("subagent/abc"),
        );
        assert!(sub.starts_with("\x1b]7501;id=subagent/abc:state=working:app=codex:"));
        assert_eq!(
            format_osc7501(OscState::Clear, Some("codex"), None, None, None, None, None),
            "\x1b]7501;state=clear\x1b\\"
        );
    }

    #[test]
    fn osc7577_matches_python_sha256_mac_spec() {
        let argv = vec![
            "eixo".to_string(),
            "--resume".to_string(),
            "s-123".to_string(),
        ];
        let seq =
            format_osc7577_set("secret-tok", 4242, 1700000000, &argv, Some("/tmp/proj")).unwrap();
        let expected_body = format!(
            "pid=4242:time=1700000000:argv={},{},{}:cwd={}",
            B64.encode("eixo"),
            B64.encode("--resume"),
            B64.encode("s-123"),
            B64.encode("/tmp/proj"),
        );
        let mut h = Sha256::new();
        h.update(format!("{expected_body}:secret-tok").as_bytes());
        let expected_mac = hex::encode(h.finalize());
        assert_eq!(
            seq,
            format!("\x1b]7577;{expected_body}:mac={expected_mac}\x1b\\")
        );

        let clr = format_osc7577_clear("secret-tok", 4242, 1700000005).unwrap();
        let clr_body = "pid=4242:time=1700000005:clear=1";
        let mut h2 = Sha256::new();
        h2.update(format!("{clr_body}:secret-tok").as_bytes());
        assert_eq!(
            clr,
            format!(
                "\x1b]7577;{clr_body}:mac={}\x1b\\",
                hex::encode(h2.finalize())
            )
        );
    }

    #[test]
    fn osc9_4_and_notifications_format_correctly() {
        assert_eq!(
            format_osc9_4_progress(OscState::Working, None),
            "\x1b]9;4;3\x07"
        );
        assert_eq!(
            format_osc9_4_progress(OscState::Working, Some(75)),
            "\x1b]9;4;1;75\x07"
        );
        assert_eq!(
            format_osc9_4_progress(OscState::Blocked, None),
            "\x1b]9;4;4\x07"
        );
        assert_eq!(
            format_osc9_4_progress(OscState::Error, None),
            "\x1b]9;4;2\x07"
        );
        assert_eq!(
            format_osc9_4_progress(OscState::Done, None),
            "\x1b]9;4;0\x07"
        );
        assert!(
            format_notification("Done", "All tests passed", NotifyProtocol::Osc99).contains("]99;")
        );
        assert_eq!(
            format_notification("Done", "All tests passed", NotifyProtocol::Osc777),
            "\x1b]777;notify;Done;All tests passed\x07"
        );
        assert_eq!(
            format_notification("Done", "All tests passed", NotifyProtocol::Osc9),
            "\x1b]9;Done: All tests passed\x07"
        );
    }

    #[test]
    fn update_status_title_preserves_state_and_sanitizes_active_title() {
        let mut proto = TerminalProto::new(None, false);
        proto.report_status(
            OscState::Working,
            "antigravity",
            None,
            Some(50),
            Some("First message"),
            Some("Thinking..."),
        );
        proto.update_status_title("Eixo\nSession Naming");
        assert_eq!(proto.active_title, "Eixo Session Naming");
        assert_eq!(proto.last_state, OscState::Working);
        assert_eq!(proto.last_progress, Some(50));
        assert_eq!(proto.last_msg.as_deref(), Some("Thinking..."));
    }
}
