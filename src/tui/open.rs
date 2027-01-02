//! Opening files, links and diffs: in the TUI, through a hook, or in an editor.

use super::*;

pub(super) const MAX_DOC_READ_BYTES: u64 = 1024 * 1024; // 1 MB cap for /doc & file viewer

pub(super) struct TempFileGuard(pub(super) PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(super) fn copy_text_everywhere(text: &str, proto: &TerminalProto) {
    proto.copy_clipboard(text);
    #[cfg(not(test))]
    {
        let owned = text.to_string();
        std::thread::spawn(move || {
            let spawned = std::process::Command::new("wl-copy")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .or_else(|_| {
                    std::process::Command::new("xclip")
                        .args(["-selection", "clipboard"])
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                });
            if let Ok(mut child) = spawned {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(owned.as_bytes());
                }
                let _ = child.wait();
            }
        });
    }
}

pub(super) fn read_doc_capped(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let meta = std::fs::metadata(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > MAX_DOC_READ_BYTES {
        return Err(format!(
            "{} is too large ({:.1} MB > 1.0 MB cap)",
            path.display(),
            meta.len() as f64 / (1024.0 * 1024.0)
        ));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_DOC_READ_BYTES as usize));
    file.take(MAX_DOC_READ_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_DOC_READ_BYTES {
        return Err(format!("{} exceeds 1.0 MB cap", path.display()));
    }
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

pub(super) fn open_doc_path_at_line(
    app: &mut AppState,
    path: &Path,
    display_title: &str,
    line: Option<usize>,
) {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    let is_md = lower.ends_with(".md") || lower.ends_with(".markdown") || lower.ends_with(".mdx");
    app.doc_title = match line {
        Some(l) => format!("{display_title}:L{l}"),
        None => display_title.to_string(),
    };
    app.doc_path = Some(path.to_string_lossy().to_string());
    app.doc_is_diff = false;
    app.doc_mode = if is_md {
        DocViewerMode::Markdown
    } else {
        DocViewerMode::Text
    };
    app.doc_target_line = line;
    app.doc_show_html_source = false;
    app.doc_scroll = line
        .map(|l| l.saturating_sub(3).min(u16::MAX as usize) as u16)
        .unwrap_or(0);
    app.doc_content = read_doc_capped(path).unwrap_or_else(|e| format!("Error: {e}"));
    app.overlay = Overlay::DocDiff;
}

/// Markdown that is in no file.
pub(super) fn open_doc_text(app: &mut AppState, title: &str, text: String) {
    app.doc_title = title.into();
    app.doc_path = None;
    app.doc_content = text;
    app.doc_is_diff = false;
    app.doc_mode = DocViewerMode::Markdown;
    app.doc_target_line = None;
    app.doc_show_html_source = false;
    app.doc_scroll = 0;
    app.overlay = Overlay::DocDiff;
}

/// `/doc`: shows any file here, also one that a click would open in another program.
pub(super) fn open_doc_path(app: &mut AppState, raw_path: &str, proto: &TerminalProto) {
    let path = resolve_link_path(raw_path, &app.cwd);
    match OpenRequest::from_local_path(&path, None, false) {
        Ok(req) => {
            open_in_tui_fallback_modal(app, &req, proto);
        }
        Err(e) => app.set_toast(e),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OpenOutcome {
    TuiModal,
    HostHook,
    LocalDefault,
    RemoteNotice,
}

pub(super) fn open_hook_values(
    req: &OpenRequest,
    is_remote: bool,
    app: &AppState,
) -> Vec<(&'static str, String)> {
    let (url, path) = match req.kind {
        OpenKind::Url => (req.target.clone(), String::new()),
        _ => (String::new(), req.target.clone()),
    };
    vec![
        ("target", req.target.clone()),
        ("kind", req.kind.as_str().to_string()),
        ("url", url),
        ("path", path),
        (
            "line",
            req.line.map(|line| line.to_string()).unwrap_or_default(),
        ),
        ("mime", req.mime.clone().unwrap_or_default()),
        ("title", req.title.clone().unwrap_or_default()),
        ("remote", is_remote.to_string()),
        ("cwd", app.cwd.clone()),
        ("session_id", app.session_id.clone()),
        ("before", req.before.clone().unwrap_or_default()),
        ("after", req.after.clone().unwrap_or_default()),
        ("compare_mode", req.compare_mode.clone().unwrap_or_default()),
    ]
}

/// Offers the request to the user's open hook, if there is one. `OpenHookDone` tells the outcome.
fn start_open_hook(
    req: &OpenRequest,
    app: &AppState,
    is_remote: bool,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) -> bool {
    let template = app.settings.open_hook.trim();
    if template.is_empty() {
        return false;
    }
    let values = open_hook_values(req, is_remote, app);
    let mut hook = Hook::new(template, "EIXO_OPEN_", &values, &app.cwd);
    hook.env("EIXO_OPEN_REMOTE", if is_remote { "1" } else { "0" });
    let patience = Duration::from_millis(crate::state::settings::clamp_open_hook_timeout_ms(
        app.settings.open_hook_timeout_ms,
    ));
    let req = req.clone();
    let tx = tx.clone();
    std::thread::spawn(move || {
        let opened = hook.run(patience).is_ok();
        let _ = tx.send(InternalMsg::OpenHookDone {
            req,
            is_remote,
            opened,
        });
    });
    true
}

pub(super) fn open_in_tui_fallback_modal(
    app: &mut AppState,
    req: &OpenRequest,
    proto: &TerminalProto,
) -> OpenOutcome {
    match req.kind {
        OpenKind::Text | OpenKind::Markdown => {
            let p = Path::new(&req.target);
            let display = p
                .strip_prefix(&app.cwd)
                .ok()
                .map(|rel| rel.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| req.target.clone());
            open_doc_path_at_line(app, p, &display, req.line);
            OpenOutcome::TuiModal
        }
        OpenKind::Url => {
            copy_text_everywhere(&req.target, proto);
            let qr_lines = generate_qr_lines(&req.target).unwrap_or_default();
            app.doc_title = "Open URL".into();
            app.doc_path = None;
            app.doc_is_diff = false;
            app.doc_target_line = None;
            app.doc_show_html_source = false;
            app.doc_scroll = 0;
            app.doc_content = req.target.clone();
            app.doc_mode = DocViewerMode::Url {
                url: req.target.clone(),
                qr_lines,
            };
            app.overlay = Overlay::DocDiff;
            app.set_toast("Remote session — copied URL to clipboard (OSC 52)");
            OpenOutcome::TuiModal
        }
        OpenKind::Image | OpenKind::Pdf | OpenKind::Video | OpenKind::Audio | OpenKind::Html => {
            let kind = req.kind.media_preview_kind().unwrap_or("image").to_string();
            let path_p = Path::new(&req.target);
            let display = path_p
                .strip_prefix(&app.cwd)
                .ok()
                .map(|rel| rel.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| req.title.clone().unwrap_or_else(|| req.target.clone()));
            app.doc_title = display;
            app.doc_path = Some(req.target.clone());
            app.doc_is_diff = false;
            app.doc_target_line = None;
            app.doc_show_html_source = false;
            app.doc_scroll = 0;
            app.doc_content = if req.kind == OpenKind::Html {
                read_doc_capped(path_p).unwrap_or_else(|e| format!("Error: {e}"))
            } else {
                req.target.clone()
            };
            app.doc_mode = DocViewerMode::Media {
                kind,
                path: req.target.clone(),
                mime: req
                    .mime
                    .clone()
                    .unwrap_or_else(|| "application/octet-stream".into()),
                size_bytes: req.size_bytes.unwrap_or(0),
            };
            app.overlay = Overlay::DocDiff;
            OpenOutcome::TuiModal
        }
        OpenKind::Dir => {
            let path_p = Path::new(&req.target);
            let mut entries: Vec<(String, bool)> = std::fs::read_dir(path_p)
                .ok()
                .map(|rd| {
                    rd.flatten()
                        .take(500)
                        .filter_map(|e| {
                            let name = e.file_name().to_str()?.to_string();
                            let is_dir = e.file_type().ok().is_some_and(|ft| ft.is_dir());
                            Some((name, is_dir))
                        })
                        .collect()
                })
                .unwrap_or_default();
            entries.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
            });
            let display = path_p
                .strip_prefix(&app.cwd)
                .ok()
                .map(|rel| rel.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| req.target.clone());
            app.doc_title = format!("{display}/");
            app.doc_path = Some(req.target.clone());
            app.doc_is_diff = false;
            app.doc_target_line = None;
            app.doc_show_html_source = false;
            app.doc_scroll = 0;
            app.doc_content = req.target.clone();
            app.doc_mode = DocViewerMode::Directory {
                path: req.target.clone(),
                entries,
            };
            app.overlay = Overlay::DocDiff;
            OpenOutcome::TuiModal
        }
        OpenKind::Binary => {
            let path_p = Path::new(&req.target);
            let display = path_p
                .file_name()
                .and_then(|n| n.to_str())
                .map(String::from)
                .unwrap_or_else(|| req.target.clone());
            app.doc_title = display;
            app.doc_path = Some(req.target.clone());
            app.doc_is_diff = false;
            app.doc_target_line = None;
            app.doc_show_html_source = false;
            app.doc_scroll = 0;
            app.doc_content = req.target.clone();
            app.doc_mode = DocViewerMode::BinaryFile {
                path: req.target.clone(),
                mime: req
                    .mime
                    .clone()
                    .unwrap_or_else(|| "application/octet-stream".into()),
                size_bytes: req.size_bytes.unwrap_or(0),
            };
            app.overlay = Overlay::DocDiff;
            OpenOutcome::TuiModal
        }
    }
}

pub(super) fn dispatch_open_request_with_remote(
    req: OpenRequest,
    app: &mut AppState,
    proto: &TerminalProto,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    is_remote: bool,
) -> OpenOutcome {
    if start_open_hook(&req, app, is_remote, tx) {
        return OpenOutcome::HostHook;
    }
    open_without_hook(req, app, proto, is_remote)
}

/// Opens a request when there is no hook, or the hook is missing or declined it.
pub(super) fn open_without_hook(
    req: OpenRequest,
    app: &mut AppState,
    proto: &TerminalProto,
    is_remote: bool,
) -> OpenOutcome {
    // 1. Text / Markdown opens inside our built-in TUI modal before host OS default apps
    // (unless the user explicitly clicked [o Open] / [o Hook] or disabled open_text_in_modal).
    if req.kind.is_text_modal_default() && app.settings.open_text_in_modal && !req.force_external {
        return open_in_tui_fallback_modal(app, &req, proto);
    }

    // 2. Direct local desktop session: launch OS default viewer/browser.
    if !is_remote {
        let res = match req.kind {
            OpenKind::Url => open_external_url(&req.target),
            OpenKind::Dir => open_path_in_default_app(&req.target),
            _ => open_in_default_viewer(&req.target),
        };
        match res {
            Ok(()) => {
                let label = req.title.as_deref().unwrap_or(&req.target);
                app.set_toast(format!("Opened {}", truncate_display(label, 60)));
                return OpenOutcome::LocalDefault;
            }
            Err(e) => {
                app.set_toast(e);
                return open_in_tui_fallback_modal(app, &req, proto);
            }
        }
    }

    // 3. Remote SSH / multiplexer / headless fallback:
    // Never spawn xdg-open on the host! Fall back to the built-in TUI modal (or notice if already viewing).
    if req.force_external && matches!(app.overlay, Overlay::DocDiff) {
        if req.kind == OpenKind::Url {
            copy_text_everywhere(&req.target, proto);
            app.set_toast("No open hook matched — URL copied via OSC 52");
        } else {
            app.set_toast("No open hook matched — use [c Copy] or [s SCP]");
        }
        return OpenOutcome::RemoteNotice;
    }
    open_in_tui_fallback_modal(app, &req, proto)
}

pub(super) fn dispatch_open_request(
    req: OpenRequest,
    app: &mut AppState,
    proto: &TerminalProto,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) -> OpenOutcome {
    let is_remote = is_effective_remote_session(&app.settings.open_fallback);
    dispatch_open_request_with_remote(req, app, proto, tx, is_remote)
}

pub(super) fn open_timeline_link(
    app: &mut AppState,
    target: &str,
    proto: &TerminalProto,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    match OpenRequest::from_link(target, &app.cwd, false) {
        Ok(req) => {
            dispatch_open_request(req, app, proto, tx);
        }
        Err(e) => app.set_toast(e),
    }
}

pub(super) fn open_local_file_via_router(
    app: &mut AppState,
    path_str: &str,
    proto: &TerminalProto,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    force_external: bool,
) {
    let p = if let Some(rest) = path_str.strip_prefix("~/") {
        dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(rest)
    } else if path_str.starts_with('/') {
        PathBuf::from(path_str)
    } else {
        PathBuf::from(&app.cwd).join(path_str)
    };
    match OpenRequest::from_local_path(&p, None, force_external) {
        Ok(req) => {
            dispatch_open_request(req, app, proto, tx);
        }
        Err(e) => app.set_toast(e),
    }
}

pub(super) fn open_compare_via_router(
    app: &mut AppState,
    path_str: &str,
    before: Option<String>,
    after: Option<String>,
    mode: String,
    proto: &TerminalProto,
    tx: &mpsc::UnboundedSender<InternalMsg>,
    force_external: bool,
) {
    let resolve = |raw: &str| {
        if let Some(rest) = raw.strip_prefix("~/") {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(rest)
        } else if raw.starts_with('/') {
            PathBuf::from(raw)
        } else {
            PathBuf::from(&app.cwd).join(raw)
        }
    };
    let p = resolve(path_str);
    match OpenRequest::from_local_path(&p, None, force_external) {
        Ok(mut req) => {
            req.before = before.map(|b| {
                let bp = resolve(&b);
                std::fs::canonicalize(&bp)
                    .unwrap_or(bp)
                    .to_string_lossy()
                    .to_string()
            });
            req.after = after.map(|a| {
                let ap = resolve(&a);
                std::fs::canonicalize(&ap)
                    .unwrap_or(ap)
                    .to_string_lossy()
                    .to_string()
            });
            req.compare_mode = Some(mode);
            dispatch_open_request(req, app, proto, tx);
        }
        Err(e) => app.set_toast(e),
    }
}

pub(super) fn doc_modal_copy_action(app: &mut AppState, proto: &TerminalProto) {
    let (payload, msg) = match &app.doc_mode {
        DocViewerMode::Url { url, .. } => (url.clone(), "Copied URL via OSC 52 / wl-copy"),
        DocViewerMode::Media { path, .. }
        | DocViewerMode::BinaryFile { path, .. }
        | DocViewerMode::Directory { path, .. } => {
            if matches!(&app.doc_mode, DocViewerMode::Media { kind, .. } if kind == "html")
                && app.doc_show_html_source
            {
                (
                    app.doc_content.clone(),
                    "Copied HTML source via OSC 52 / wl-copy",
                )
            } else {
                (path.clone(), "Copied path via OSC 52 / wl-copy")
            }
        }
        _ => (app.doc_content.clone(), "Copied via OSC 52 / wl-copy"),
    };
    copy_text_everywhere(&payload, proto);
    app.set_toast(msg);
}

pub(super) fn doc_modal_open_external_action(
    app: &mut AppState,
    proto: &TerminalProto,
    tx: &mpsc::UnboundedSender<InternalMsg>,
) {
    match &app.doc_mode {
        DocViewerMode::Url { url, .. } => {
            let req = OpenRequest {
                kind: OpenKind::Url,
                target: url.clone(),
                line: None,
                title: Some(url.clone()),
                mime: Some("text/uri-list".into()),
                size_bytes: None,
                force_external: true,
                before: None,
                after: None,
                compare_mode: None,
            };
            dispatch_open_request(req, app, proto, tx);
        }
        _ => {
            if let Some(path_str) = app.doc_path.clone() {
                let line = app.doc_target_line;
                match OpenRequest::from_local_path(Path::new(&path_str), line, true) {
                    Ok(req) => {
                        dispatch_open_request(req, app, proto, tx);
                    }
                    Err(e) => app.set_toast(e),
                }
            }
        }
    }
}

pub(super) fn doc_modal_copy_scp_action(app: &mut AppState, proto: &TerminalProto) {
    let Some(path_str) = app.doc_path.clone() else {
        app.set_toast("No file path available");
        return;
    };
    let cmd = build_scp_command(Path::new(&path_str));
    copy_text_everywhere(&cmd, proto);
    app.set_toast("Copied scp command via OSC 52 / wl-copy");
}

pub(super) fn doc_modal_share_media_action(app: &mut AppState, proto: &TerminalProto) {
    let (kind, path, mime) = match &app.doc_mode {
        DocViewerMode::Media {
            kind, path, mime, ..
        } if kind == "audio" || kind == "video" => (kind.clone(), path.clone(), mime.clone()),
        _ => return,
    };
    match media_share::share_media_file(Path::new(&path), &kind, &app.doc_title, &mime) {
        Ok(link) => {
            copy_text_everywhere(&link.url, proto);
            let qr_lines = generate_qr_lines(&link.url).unwrap_or_default();
            let action = if kind == "video" { "Watch" } else { "Listen" };
            app.doc_title = format!("{action} · {}", app.doc_title);
            app.doc_path = None;
            app.doc_is_diff = false;
            app.doc_target_line = None;
            app.doc_show_html_source = false;
            app.doc_scroll = 0;
            app.doc_content = link.url.clone();
            app.doc_mode = DocViewerMode::Url {
                url: link.url,
                qr_lines,
            };
            app.overlay = Overlay::DocDiff;
            if link.is_tailscale {
                app.set_toast("Tailscale stream URL copied (OSC 52) — open on phone");
            } else {
                app.set_toast("Stream URL copied (OSC 52)");
            }
        }
        Err(e) => app.set_toast(format!("Could not start media stream: {e}")),
    }
}

/// What git sees as changed in `cwd`: the diff, and the names of new files.
fn working_tree_diff(cwd: &str) -> String {
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(["--no-optional-locks", "-C", cwd])
            .args(args)
            .output();
        output
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };
    let mut text = git(&["diff"]);
    let new_files = git(&[
        "ls-files",
        "--others",
        "--exclude-standard",
        "--full-name",
        ":/",
    ]);
    if !new_files.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("--- New files that git does not track ---\n");
        text.push_str(&new_files);
    }
    if text.trim().is_empty() {
        text = "No unstaged changes or tool diffs in this thread.".into();
    }
    text
}

pub(super) fn open_diff_viewer(app: &mut AppState, tx: &mpsc::UnboundedSender<InternalMsg>) {
    let mut combined = String::new();
    for t in &app.turns {
        for tool in &t.tools {
            if let Some(ref d) = tool.expanded_diff {
                if !d.trim().is_empty() {
                    combined.push_str(&format!("--- {} ---\n{d}\n\n", tool.label));
                }
            }
        }
    }
    if combined.trim().is_empty() {
        combined = "Reading the changes…".into();
        let (cwd, tx) = (app.cwd.clone(), tx.clone());
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(InternalMsg::DiffReady(working_tree_diff(&cwd)));
        });
    }
    app.doc_title = "Diff".into();
    app.doc_path = None;
    app.doc_is_diff = true;
    app.doc_mode = DocViewerMode::Diff;
    app.doc_target_line = None;
    app.doc_show_html_source = false;
    app.doc_scroll = 0;
    app.doc_content = combined;
    app.overlay = Overlay::DocDiff;
}

pub(super) async fn open_external_editor(
    initial: &str,
    guard: &mut TerminalGuard,
    kitty: &mut KittyMediaManager,
) -> Result<String, String> {
    let editor_raw = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    let mut parts = editor_raw.split_whitespace();
    let Some(program) = parts.next() else {
        return Err("EDITOR is empty".into());
    };
    let extra_args: Vec<&str> = parts.collect();

    let dir = default_data_dir().join("tmp");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    let tmp = dir.join(format!("draft-{}-{}.md", std::process::id(), now_ms()));
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        f.write_all(initial.as_bytes()).map_err(|e| e.to_string())?;
    }
    let _cleanup = TempFileGuard(tmp.clone());

    kitty.clear_all();
    if guard.kitty_enabled {
        let mut out = io::stdout();
        let _ = out.write_all(encode_kitty_delete_all().as_bytes());
        let _ = out.flush();
    }
    if guard.kitty_kbd_pushed {
        let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
    }
    disable_mouse_tracking(&mut io::stdout());
    let _ = execute!(
        io::stdout(),
        DisableBracketedPaste,
        DisableFocusChange,
        crossterm::cursor::Show,
        LeaveAlternateScreen
    );
    let _ = disable_raw_mode();

    let status = tokio::process::Command::new(program)
        .args(&extra_args)
        .arg(&tmp)
        .status()
        .await;

    let _ = enable_raw_mode();
    let _ = execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableFocusChange
    );
    enable_mouse_tracking(&mut io::stdout());
    if guard.kitty_kbd_pushed {
        let _ = execute!(
            io::stdout(),
            PushKeyboardEnhancementFlags(
                KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                    | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
            )
        );
    }

    let exit_status = status.map_err(|e| format!("run editor '{program}': {e}"))?;
    if !exit_status.success() {
        return Err(format!(
            "editor exited with status {exit_status}; draft preserved"
        ));
    }
    let content = std::fs::read_to_string(&tmp).map_err(|e| format!("{e}; draft preserved"))?;
    Ok(content.trim_end_matches('\n').to_string())
}
