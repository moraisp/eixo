use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::ui::mermaid::{MermaidDiagram, MermaidSpan};
use crate::ui::timeline::{VisibleMediaKind, VisibleMediaSlot};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SywSlotMeta {
    pub slot_id: u32,
    pub kind: String, // "image" | "video" | "compare" | "audio" | "pdf" | "mermaid"
    #[serde(default = "default_cols")]
    pub cols: u16,
    #[serde(default = "default_rows")]
    pub rows: u16,
    #[serde(default)]
    pub png: Option<String>,
    #[serde(default)]
    pub frames_dir: Option<String>,
    #[serde(default)]
    pub fps: Option<f32>,
    #[serde(default)]
    pub duration: Option<f32>,
    #[serde(default)]
    pub views: Vec<String>,
    #[serde(default)]
    pub pages: Vec<String>,
    #[serde(default)]
    pub page_idx: Option<usize>,
    #[serde(default)]
    pub page_count: Option<usize>,
    #[serde(default)]
    pub text_lines: Vec<String>,
    #[serde(default)]
    pub styled_lines: Vec<Vec<MermaidSpan>>,
    #[serde(default)]
    pub diagram_kind: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub orig_width: Option<u32>,
    #[serde(default)]
    pub orig_height: Option<u32>,
    #[serde(default)]
    pub hq: bool,
}

fn default_cols() -> u16 {
    60
}

fn default_rows() -> u16 {
    16
}

#[cfg(unix)]
fn configure_audio_child_pgroup(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    // Own process group so pausing, seeking, or closing stops both the player and any
    // ffmpeg / hc pipeline spawned by a remote-audio hook.
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn configure_audio_child_pgroup(_cmd: &mut Command) {}

fn stop_child_proc(child: &mut Option<Child>) {
    if let Some(mut c) = child.take() {
        #[cfg(unix)]
        {
            let pgid = c.id() as libc::pid_t;
            if pgid > 0 {
                unsafe {
                    libc::kill(-pgid, libc::SIGTERM);
                }
                let deadline = Instant::now() + std::time::Duration::from_millis(120);
                let mut reaped = false;
                loop {
                    match c.try_wait() {
                        Ok(Some(_)) => {
                            reaped = true;
                            break;
                        }
                        Ok(None) if Instant::now() < deadline => {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                        _ => break,
                    }
                }
                if !reaped || unsafe { libc::kill(-pgid, 0) } == 0 {
                    unsafe {
                        libc::kill(-pgid, libc::SIGKILL);
                    }
                }
                if reaped {
                    return;
                }
            }
        }
        let _ = c.kill();
        let _ = c.wait();
    }
}

const MAX_IMAGE_DECODE_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_IMAGE_DECODE_PIXELS: u64 = 64_000_000;
const MEDIA_CMD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

fn ffmpeg_file_input(path: &str) -> String {
    let abs = fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    format!("file:{}", abs.to_string_lossy())
}

fn is_safe_magick_path(path_str: &str) -> bool {
    !path_str.is_empty()
        && !path_str.starts_with('-')
        && !path_str.starts_with('@')
        && !path_str.contains([':', '[', ']'])
}

fn run_command_with_timeout(
    mut cmd: Command,
    timeout: std::time::Duration,
) -> Result<std::process::Output, String> {
    use std::io::Read;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stdout_pipe {
            let _ = s.take(4 * 1024 * 1024).read_to_end(&mut buf);
        }
        buf
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stderr_pipe {
            let _ = s.take(256 * 1024).read_to_end(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_reader.join();
                    let _ = err_reader.join();
                    return Err("command timed out".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_reader.join();
                let _ = err_reader.join();
                return Err(e.to_string());
            }
        }
    };
    let stdout = out_reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

fn herdr_audio_hook_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    if !std::env::var("HC_TERMINAL_ID")
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
    {
        return None;
    }
    let path = crate::bridge::client::default_config_dir()
        .join("hooks")
        .join("herdr-hook.py");
    let meta = fs::metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    Some(path)
}

fn spawn_audio_player(source: &str, start_secs: f32) -> Option<Child> {
    let abs = fs::canonicalize(source).ok()?;
    let abs_str = abs.to_string_lossy();
    let file_uri = format!("file:{abs_str}");
    let ss = format!("{:.2}", start_secs.max(0.0));
    if let Some(hook) = herdr_audio_hook_path() {
        let mut cmd = Command::new(&hook);
        cmd.args(["play", abs_str.as_ref(), &ss])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_audio_child_pgroup(&mut cmd);
        if let Ok(c) = cmd.spawn() {
            return Some(c);
        }
    }
    let mut ffplay = Command::new("ffplay");
    ffplay
        .args([
            "-nodisp",
            "-vn",
            "-autoexit",
            "-loglevel",
            "quiet",
            "-protocol_whitelist",
            "file,pipe",
            "-ss",
            &ss,
            "-i",
            &file_uri,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    configure_audio_child_pgroup(&mut ffplay);
    if let Ok(c) = ffplay.spawn() {
        return Some(c);
    }
    if start_secs < 0.5 {
        for bin in ["pw-play", "paplay", "aplay"] {
            let mut cmd = Command::new(bin);
            cmd.arg("--")
                .arg(&abs)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            configure_audio_child_pgroup(&mut cmd);
            if let Ok(c) = cmd.spawn() {
                return Some(c);
            }
        }
    }
    None
}

#[derive(Debug)]
pub struct SywVideoState {
    pub playing: bool,
    pub muted: bool,
    pub repeat: bool,
    pub frame_idx: usize,
    pub frames: Vec<PathBuf>,
    pub fps: f32,
    pub full_res: bool,
    pub last_tick: Instant,
    pub source: Option<String>,
    audio_child: Option<Child>,
}

impl SywVideoState {
    pub fn current_frame_path(&self) -> Option<&Path> {
        self.frames.get(self.frame_idx).map(PathBuf::as_path)
    }

    pub fn seek_seconds(&mut self, delta: f32) {
        if self.frames.is_empty() {
            return;
        }
        let step = (delta * self.fps.max(1.0)).round() as isize;
        let max_idx = (self.frames.len() - 1) as isize;
        let next = (self.frame_idx as isize + step).clamp(0, max_idx) as usize;
        self.frame_idx = next;
    }

    pub fn current_secs(&self) -> f32 {
        self.frame_idx as f32 / self.fps.max(1.0)
    }

    pub fn stop_audio(&mut self) {
        stop_child_proc(&mut self.audio_child);
    }

    pub fn start_audio_if_available(&mut self) {
        self.stop_audio();
        if self.muted {
            return;
        }
        if let Some(ref src) = self.source {
            self.audio_child = spawn_audio_player(src, self.current_secs());
        }
    }
}

impl Drop for SywVideoState {
    fn drop(&mut self) {
        self.stop_audio();
    }
}

#[derive(Debug)]
pub struct SywAudioState {
    pub playing: bool,
    pub repeat: bool,
    pub position_secs: f32,
    pub duration: f32,
    pub source: String,
    started_at: Option<Instant>,
    start_offset: f32,
    child: Option<Child>,
}

impl SywAudioState {
    pub fn current_secs(&self) -> f32 {
        let raw = if self.playing {
            let elapsed = self
                .started_at
                .map(|t| t.elapsed().as_secs_f32())
                .unwrap_or(0.0);
            self.start_offset + elapsed
        } else {
            self.position_secs
        };
        if self.duration > 0.0 {
            raw.clamp(0.0, self.duration)
        } else {
            raw.max(0.0)
        }
    }

    pub fn stop_child(&mut self) {
        stop_child_proc(&mut self.child);
    }
}

impl Drop for SywAudioState {
    fn drop(&mut self) {
        self.stop_child();
    }
}

#[derive(Debug, Clone)]
pub enum DirectMediaStatus {
    Ready(u32),
    Loading,
    Failed(String),
}

#[derive(Debug, Clone)]
pub enum MermaidRenderStatus {
    Ready(MermaidDiagram),
    Loading,
    Unsupported,
}

pub fn kitty_supported_from_env(
    no_kitty: Option<&str>,
    force_kitty: Option<&str>,
    kitty_window_id: Option<&str>,
    term_program: Option<&str>,
    term: Option<&str>,
) -> bool {
    if matches!(no_kitty, Some("1" | "true" | "TRUE" | "yes")) {
        return false;
    }
    if matches!(force_kitty, Some("1" | "true" | "TRUE" | "yes")) {
        return true;
    }
    if kitty_window_id.is_some_and(|v| !v.is_empty()) {
        return true;
    }
    let tp = term_program.unwrap_or("").to_ascii_lowercase();
    let t = term.unwrap_or("").to_ascii_lowercase();
    tp.contains("ghostty")
        || tp.contains("kitty")
        || tp.contains("wezterm")
        || tp.contains("konsole")
        || tp.contains("herdr")
        || t.contains("kitty")
        || t.contains("ghostty")
}

pub fn detect_kitty_support() -> bool {
    let force_kitty = std::env::var("EIXO_FORCE_KITTY").ok();
    let forced = matches!(force_kitty.as_deref(), Some("1" | "true" | "TRUE" | "yes"));
    // Inside tmux/screen/zellij, raw Kitty graphics escape sequences without DCS passthrough
    // produce blank boxes; fall back to halfblock/glyphs unless the user forces Kitty.
    if !forced
        && ["TMUX", "STY", "ZELLIJ"]
            .iter()
            .any(|k| std::env::var(k).is_ok_and(|v| !v.is_empty()))
    {
        return false;
    }
    kitty_supported_from_env(
        std::env::var("EIXO_NO_KITTY").ok().as_deref(),
        force_kitty.as_deref(),
        std::env::var("KITTY_WINDOW_ID").ok().as_deref(),
        std::env::var("TERM_PROGRAM").ok().as_deref(),
        std::env::var("TERM").ok().as_deref(),
    )
}

fn ensure_private_media_dir(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
        let euid = unsafe { libc::geteuid() };
        if !meta.is_dir() || meta.uid() != euid {
            return Err(format!(
                "refusing unsafe media cache directory {}",
                dir.display()
            ));
        }
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

pub fn native_media_root() -> PathBuf {
    #[cfg(unix)]
    let uid = unsafe { libc::getuid() };
    #[cfg(not(unix))]
    let uid = 1000u32;
    if cfg!(test) {
        return crate::bridge::client::default_data_dir().join("media");
    }
    PathBuf::from(format!("/tmp/eixo-media-{uid}"))
}

pub fn native_media_slot_path(slot_id: u32) -> PathBuf {
    native_media_root()
        .join("slots")
        .join(format!("{slot_id}.json"))
}

pub fn syw_slot_path(slot_id: u32) -> PathBuf {
    #[cfg(unix)]
    let uid = unsafe { libc::getuid() };
    #[cfg(not(unix))]
    let uid = 1000u32;
    PathBuf::from(format!(
        "/tmp/agy-show-your-work-{uid}/run/slots/{slot_id}.json"
    ))
}

pub fn load_syw_slot(slot_id: u32) -> Option<SywSlotMeta> {
    let raw = read_own_file(&native_media_slot_path(slot_id))
        .or_else(|| read_own_file(&syw_slot_path(slot_id)))?;
    serde_json::from_str(&raw).ok()
}

/// These folders are in `/tmp`, where another user may have made them first.
fn read_own_file(path: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path).ok()?;
        if meta.file_type().is_symlink()
            || !meta.is_file()
            || meta.uid() != unsafe { libc::geteuid() }
        {
            return None;
        }
    }
    fs::read_to_string(path).ok()
}

pub fn list_video_frames(frames_dir: &str) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(frames_dir) else {
        return Vec::new();
    };
    let mut frames: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("frame_") && n.ends_with(".png"))
        })
        .collect();
    frames.sort();
    frames
}

pub fn cell_pixel_size() -> (f32, f32) {
    #[cfg(unix)]
    unsafe {
        let mut ws: libc::winsize = std::mem::zeroed();
        if libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) == 0
            && ws.ws_col > 0
            && ws.ws_row > 0
            && ws.ws_xpixel > 0
            && ws.ws_ypixel > 0
        {
            return (
                (ws.ws_xpixel as f32 / ws.ws_col as f32).max(4.0),
                (ws.ws_ypixel as f32 / ws.ws_row as f32).max(8.0),
            );
        }
    }
    (10.0, 20.0)
}

pub fn fit_image_cells(img_w: u32, img_h: u32, max_cols: u16, max_rows: u16) -> (u16, u16) {
    if img_w == 0 || img_h == 0 {
        return (max_cols.clamp(8, 40), 10);
    }
    let (cw, ch) = cell_pixel_size();
    let max_pw = max_cols.max(8) as f32 * cw;
    let max_ph = max_rows.max(4) as f32 * ch;
    let scale = (max_pw / img_w as f32).min(max_ph / img_h as f32).min(1.0);
    let cols = ((img_w as f32 * scale) / cw)
        .ceil()
        .clamp(4.0, max_cols.max(4) as f32) as u16;
    let rows = ((img_h as f32 * scale) / ch)
        .ceil()
        .clamp(2.0, max_rows.max(2) as f32) as u16;
    (cols, rows)
}

/// Aspect-preserving cell sizing for full-viewport modals: scales up or down to fill
/// the available modal box cleanly without capping small/Retina assets to inline sizes.
pub fn fit_modal_media_cells(img_w: u32, img_h: u32, max_cols: u16, max_rows: u16) -> (u16, u16) {
    if img_w == 0 || img_h == 0 {
        return (max_cols.max(8), max_rows.max(4));
    }
    let (cw, ch) = cell_pixel_size();
    let max_pw = max_cols.max(8) as f32 * cw;
    let max_ph = max_rows.max(4) as f32 * ch;
    let scale = (max_pw / img_w as f32).min(max_ph / img_h as f32);
    let cols = ((img_w as f32 * scale) / cw)
        .round()
        .clamp(4.0, max_cols.max(4) as f32) as u16;
    let rows = ((img_h as f32 * scale) / ch)
        .round()
        .clamp(2.0, max_rows.max(2) as f32) as u16;
    (cols, rows)
}

pub fn encode_kitty_transmit(image_id: u32, png_bytes: &[u8]) -> String {
    let encoded = B64.encode(png_bytes);
    let bytes = encoded.as_bytes();
    const CHUNK: usize = 4096;
    let mut out = String::with_capacity(bytes.len() + 128);
    let mut offset = 0;
    let mut first = true;
    while offset < bytes.len() {
        let end = (offset + CHUNK).min(bytes.len());
        let more = if end < bytes.len() { 1 } else { 0 };
        let chunk = std::str::from_utf8(&bytes[offset..end]).unwrap_or("");
        if first {
            out.push_str(&format!(
                "\x1b_Ga=t,f=100,i={image_id},q=2,m={more};{chunk}\x1b\\"
            ));
            first = false;
        } else {
            out.push_str(&format!("\x1b_Gm={more};{chunk}\x1b\\"));
        }
        offset = end;
    }
    out
}

pub fn inline_icon_cols() -> u16 {
    let (cw, ch) = cell_pixel_size();
    ((ch / cw).ceil() as u16).clamp(2, 3)
}

pub fn harness_icon_png(osc_app: &str, is_light: bool) -> Option<(&'static str, &'static [u8])> {
    match (osc_app, is_light) {
        ("antigravity" | "agy", _) => Some((
            "icon:antigravity",
            include_bytes!("../../assets/harness-icons/antigravity.png"),
        )),
        ("claude" | "claudeAgent", false) => Some((
            "icon:claude:dark",
            include_bytes!("../../assets/harness-icons/claudeAgent-dark.png"),
        )),
        ("claude" | "claudeAgent", true) => Some((
            "icon:claude:light",
            include_bytes!("../../assets/harness-icons/claudeAgent-light.png"),
        )),
        ("codex", false) => Some((
            "icon:codex:dark",
            include_bytes!("../../assets/harness-icons/codex-dark.png"),
        )),
        ("codex", true) => Some((
            "icon:codex:light",
            include_bytes!("../../assets/harness-icons/codex-light.png"),
        )),
        ("cursor", false) => Some((
            "icon:cursor:dark",
            include_bytes!("../../assets/harness-icons/cursor-dark.png"),
        )),
        ("cursor", true) => Some((
            "icon:cursor:light",
            include_bytes!("../../assets/harness-icons/cursor-light.png"),
        )),
        ("pi", false) => Some((
            "icon:pi:dark",
            include_bytes!("../../assets/harness-icons/pi-dark.png"),
        )),
        ("pi", true) => Some((
            "icon:pi:light",
            include_bytes!("../../assets/harness-icons/pi-light.png"),
        )),
        ("opencode", false) => Some((
            "icon:opencode:dark",
            include_bytes!("../../assets/harness-icons/opencode-dark.png"),
        )),
        ("opencode", true) => Some((
            "icon:opencode:light",
            include_bytes!("../../assets/harness-icons/opencode-light.png"),
        )),
        ("kiro", false) => Some((
            "icon:kiro:dark",
            include_bytes!("../../assets/harness-icons/kiro-dark.png"),
        )),
        ("kiro", true) => Some((
            "icon:kiro:light",
            include_bytes!("../../assets/harness-icons/kiro-light.png"),
        )),
        ("muse", false) => Some((
            "icon:muse:dark",
            include_bytes!("../../assets/harness-icons/muse-dark.png"),
        )),
        ("muse", true) => Some((
            "icon:muse:light",
            include_bytes!("../../assets/harness-icons/muse-light.png"),
        )),
        ("fx", false) => Some((
            "icon:fx:dark",
            include_bytes!("../../assets/harness-icons/fx-dark.png"),
        )),
        ("fx", true) => Some((
            "icon:fx:light",
            include_bytes!("../../assets/harness-icons/fx-light.png"),
        )),
        ("acp" | "acpRegistry", false) => Some((
            "icon:acp:dark",
            include_bytes!("../../assets/harness-icons/acpRegistry-dark.png"),
        )),
        ("acp" | "acpRegistry", true) => Some((
            "icon:acp:light",
            include_bytes!("../../assets/harness-icons/acpRegistry-light.png"),
        )),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KittyCrop {
    pub src_y: u32,
    pub src_h: u32,
    pub src_w: u32,
}

pub fn encode_kitty_place_cropped(
    image_id: u32,
    placement_id: u32,
    row_1b: u16,
    col_1b: u16,
    cols: Option<u16>,
    rows: u16,
    crop: KittyCrop,
) -> String {
    let mut extra = String::new();
    if crop.src_h > 0 {
        extra.push_str(&format!(",y={},h={}", crop.src_y, crop.src_h));
    }
    if crop.src_w > 0 {
        extra.push_str(&format!(",w={}", crop.src_w));
    }
    match cols.filter(|&c| c > 0) {
        Some(c) => format!(
            "\x1b[{row_1b};{col_1b}H\x1b_Ga=p,i={image_id},p={placement_id},c={c},r={rows},C=1,q=2{extra}\x1b\\"
        ),
        None => format!(
            "\x1b[{row_1b};{col_1b}H\x1b_Ga=p,i={image_id},p={placement_id},r={rows},C=1,q=2{extra}\x1b\\"
        ),
    }
}

pub fn encode_kitty_delete_placement(image_id: u32, placement_id: u32) -> String {
    format!("\x1b_Ga=d,d=i,i={image_id},p={placement_id},q=2\x1b\\")
}

/// Deletes all placements AND frees the uploaded image buffer in terminal memory (`d=I`).
pub fn encode_kitty_delete_image_and_free(image_id: u32) -> String {
    format!("\x1b_Ga=d,d=I,i={image_id},q=2\x1b\\")
}

pub fn encode_kitty_delete_all() -> &'static str {
    "\x1b_Ga=d,d=a,q=2\x1b\\"
}

pub fn encode_kitty_delete_all_and_free() -> &'static str {
    "\x1b_Ga=d,d=A,q=2\x1b\\"
}

const MAX_DIM_CACHE: usize = 256;
const MAX_HALFBLOCK_THUMBS: usize = 32;
const MAX_SYW_CACHE: usize = 64;
const MAX_VIDEOS: usize = 16;

pub fn png_dimensions_from_bytes(png_bytes: &[u8]) -> Option<(u32, u32)> {
    if png_bytes.len() >= 24
        && &png_bytes[..8] == b"\x89PNG\r\n\x1a\n"
        && &png_bytes[12..16] == b"IHDR"
    {
        let w = u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]);
        let h = u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]);
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    image::load_from_memory(png_bytes)
        .ok()
        .map(|img| (img.width(), img.height()))
}

/// Pads a square RGBA PNG into a `w × (2*h)` transparent canvas with the icon
/// vertically centered at `y = h / 2`. Placing the result with `r=2` renders
/// the icon at `1` row tall, dead-centered across a 2-line card.
pub fn pad_png_centered_2row(png_bytes: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(png_bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let mut canvas =
        image::RgbaImage::from_pixel(w, h.saturating_mul(2), image::Rgba([0, 0, 0, 0]));
    let y_off = h / 2;
    image::imageops::overlay(&mut canvas, &img, 0, i64::from(y_off));
    let mut out = Vec::new();
    canvas
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

/// Prepares an embedded square harness icon for explicit `c={cols},r={rows}` placement so
/// terminals and relays without PTY pixel metrics (e.g. `herdr-core` / Herdr Mobile over SSH)
/// always receive explicit cell dimensions without stretching the icon.
pub fn pad_png_for_icon_cells(png_bytes: &[u8], cols: u16, centered_2row: bool) -> Option<Vec<u8>> {
    if cols <= 2 && !centered_2row {
        return None;
    }
    if cols <= 2 && centered_2row {
        return pad_png_centered_2row(png_bytes);
    }
    let img = image::load_from_memory(png_bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let canvas_w = (w.saturating_mul(u32::from(cols))).div_ceil(2).max(w);
    let canvas_h = if centered_2row {
        h.saturating_mul(2)
    } else {
        h
    };
    let y_off = if centered_2row { h / 2 } else { 0 };
    let mut canvas = image::RgbaImage::from_pixel(canvas_w, canvas_h, image::Rgba([0, 0, 0, 0]));
    image::imageops::overlay(&mut canvas, &img, 0, i64::from(y_off));
    let mut out = Vec::new();
    canvas
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

/// Computes source-pixel sub-rectangle crop parameters (`y=`, `h=`, `w=`) against the
/// actual transmitted PNG dimensions so partially scrolled images clip cleanly at
/// viewport and sticky-header boundaries instead of disappearing prematurely.
pub fn compute_slot_crop(slot: &VisibleMediaSlot, png_w: u32, png_h: u32) -> KittyCrop {
    let mut crop = KittyCrop::default();
    let total_rows = slot.total_rows.max(slot.rows).max(1);
    let total_cols = slot.total_cols.max(slot.cols);
    if png_h > 0 && (slot.crop_top_rows > 0 || slot.rows < total_rows) {
        let sy = ((png_h as f64 * slot.crop_top_rows as f64) / total_rows as f64).round() as u32;
        let src_y = sy.min(png_h.saturating_sub(1));
        let sh = ((png_h as f64 * slot.rows.max(1) as f64) / total_rows as f64).round() as u32;
        let src_h = sh.max(1).min(png_h.saturating_sub(src_y));
        crop.src_y = src_y;
        crop.src_h = src_h;
    }
    if png_w > 0 && slot.cols > 0 && total_cols > 0 && slot.cols < total_cols {
        let sw = ((png_w as f64 * slot.cols as f64) / total_cols as f64).round() as u32;
        crop.src_w = sw.max(1).min(png_w);
    }
    crop
}

fn candidate_display_edges(max_edge: u32) -> Vec<u32> {
    let cap = max_edge.clamp(300, 2048);
    let mut out = vec![cap];
    for e in [1200, 1024, 864, 720, 600, 480, 384] {
        if e < cap {
            out.push(e);
        }
    }
    out
}

/// Crisp 256-color palette-quantized PNG8 compaction via ImageMagick or ffmpeg (Lanczos, no blur),
/// keeping 3x-4x higher pixel resolution than unquantized 24-bit RGB PNG within `max_bytes` so
/// high-DPI mobile/Retina screens render sharply (matching `agy` `syw_core.py`).
fn try_palette_png8_compact(path: &Path, max_bytes: usize, max_edge: u32) -> Option<Vec<u8>> {
    static PNG8_SEQ: AtomicU64 = AtomicU64::new(0);
    let edges = candidate_display_edges(max_edge);
    let pid = std::process::id();
    let seq = PNG8_SEQ.fetch_add(1, Ordering::Relaxed);
    let root = native_media_root();
    if ensure_private_media_dir(&root).is_err() {
        return None;
    }
    let tmp_dir = root.join("tmp");
    if ensure_private_media_dir(&tmp_dir).is_err() {
        return None;
    }
    let tmp_path = tmp_dir.join(format!("png8_{pid}_{seq}.png"));
    let path_str = path.to_string_lossy();
    let can_use_magick = is_safe_magick_path(&path_str);
    let src_frame0 = format!("{path_str}[0]");
    let png8_dst = format!("PNG8:{}", tmp_path.to_string_lossy());

    let mut best: Option<Vec<u8>> = None;
    let mut magick_ok = false;
    if can_use_magick {
        for &edge in &edges {
            let resize_arg = format!("{edge}x{edge}>");
            let mut cmd = Command::new("magick");
            cmd.args([
                &src_frame0,
                "-auto-orient",
                "+repage",
                "-strip",
                "-resize",
                &resize_arg,
                "-colors",
                "256",
                &png8_dst,
            ]);
            let Ok(out) = run_command_with_timeout(cmd, MEDIA_CMD_TIMEOUT) else {
                break;
            };
            if !out.status.success() {
                break;
            }
            magick_ok = true;
            if let Ok(buf) = fs::read(&tmp_path) {
                let fits = buf.len() <= max_bytes;
                best = Some(buf);
                if fits {
                    let _ = fs::remove_file(&tmp_path);
                    return best;
                }
            }
        }
    }
    if magick_ok && best.is_some() {
        let _ = fs::remove_file(&tmp_path);
        return best;
    }

    // Fallback to ffmpeg Lanczos + 256-color sierra2_4a palette (no hqdn3d spatial blur).
    let src_uri = ffmpeg_file_input(&path.to_string_lossy());
    let dst_str = tmp_path.to_string_lossy().to_string();
    for &edge in &edges {
        let fc = format!(
            "scale='min({edge},iw)':'min({edge},ih)':force_original_aspect_ratio=decrease:flags=lanczos,\
             split[s0][s1];[s0]palettegen=max_colors=256:stats_mode=single[p];[s1][p]paletteuse=dither=sierra2_4a"
        );
        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-y",
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            &src_uri,
            "-filter_complex",
            &fc,
            "-compression_level",
            "9",
            "-frames:v",
            "1",
            "-update",
            "1",
            &dst_str,
        ]);
        let Ok(out) = run_command_with_timeout(cmd, MEDIA_CMD_TIMEOUT) else {
            break;
        };
        if !out.status.success() {
            break;
        }
        if let Ok(buf) = fs::read(&tmp_path) {
            let fits = buf.len() <= max_bytes;
            best = Some(buf);
            if fits {
                let _ = fs::remove_file(&tmp_path);
                return best;
            }
        }
    }
    let _ = fs::remove_file(&tmp_path);
    best
}

/// The file as it is, if it is a PNG that is small enough.
/// Peeks the 24-byte PNG header first so non-PNGs never trigger a full read/decode on the UI thread.
fn read_small_png(path: &Path, max_bytes: usize, max_edge: u32) -> Option<Vec<u8>> {
    use std::io::Read;
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > max_bytes as u64 {
        return None;
    }
    let mut f = fs::File::open(path).ok()?;
    let mut hdr = [0u8; 24];
    f.read_exact(&mut hdr).ok()?;
    if !hdr.starts_with(b"\x89PNG\r\n\x1a\n") || &hdr[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);
    let h = u32::from_be_bytes([hdr[20], hdr[21], hdr[22], hdr[23]]);
    if w == 0 || h == 0 || w.max(h) > max_edge {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    bytes.extend_from_slice(&hdr);
    f.take((max_bytes as u64).saturating_sub(24))
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// Makes a PNG of any image, as large as the limits allow. Can take seconds.
fn convert_to_png(path: &Path, max_bytes: usize, max_edge: u32) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_IMAGE_DECODE_FILE_BYTES {
        return None;
    }
    if let Ok((w, h)) = image::image_dimensions(path) {
        if u64::from(w).saturating_mul(u64::from(h)) > MAX_IMAGE_DECODE_PIXELS {
            return None;
        }
    }
    if let Some(png8) = try_palette_png8_compact(path, max_bytes, max_edge) {
        return Some(png8);
    }
    // Pure-Rust fallback when neither ImageMagick nor ffmpeg is available.
    let img = image::load_from_memory(&fs::read(path).ok()?).ok()?;
    let mut best: Option<Vec<u8>> = None;
    for edge in candidate_display_edges(max_edge) {
        let display = if img.width() > edge || img.height() > edge {
            img.resize(edge, edge, image::imageops::FilterType::Lanczos3)
        } else {
            img.clone()
        };
        let mut buf = Vec::new();
        if display
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .is_ok()
        {
            let fits = buf.len() <= max_bytes;
            best = Some(buf);
            if fits {
                break;
            }
        }
    }
    best
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PlacementSpec {
    screen_row: u16,
    screen_col: u16,
    cols: u16,
    rows: u16,
    crop: KittyCrop,
    redraw_tag: u64,
}

#[derive(Clone)]
struct CachedPngPayload {
    bytes: Arc<Vec<u8>>,
    dims: (u32, u32),
    last_used: u64,
}

/// Changes when the file does (size, mtime, and inode on Unix).
fn file_stamp(path: &Path) -> String {
    let stamp = fs::metadata(path).map_or((0u64, 0u128, 0u64), |meta| {
        let modified = meta.modified().ok();
        let since = modified.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        #[cfg(unix)]
        let ino = {
            use std::os::unix::fs::MetadataExt;
            meta.ino()
        };
        #[cfg(not(unix))]
        let ino = 0u64;
        (meta.len(), since.unwrap_or_default().as_nanos(), ino)
    });
    format!("{}:{}:{}:{}", path.display(), stamp.0, stamp.1, stamp.2)
}

const MAX_BG_MEDIA_WORKERS: usize = 4;
const MAX_PNG_JOB_ENTRIES: usize = 64;
const MAX_MEDIA_JOB_ENTRIES: usize = 128;

enum PngJob {
    Running,
    /// `None` if the file is not an image we can read.
    Done(Option<Vec<u8>>),
}

pub struct KittyMediaManager {
    pub enabled: bool,
    pub max_cached_images: usize,
    pub max_image_bytes: usize,
    pub max_image_edge_px: u32,
    pub max_video_fps: u8,
    pub max_video_frame_bytes: usize,
    pub resync_delay_ms: u64,
    transmitted: HashMap<String, u32>,
    transmitted_dims: HashMap<u32, (u32, u32)>,
    png_ram_cache: HashMap<String, CachedPngPayload>,
    lru_tick: u64,
    next_id: u32,
    active_placements: HashMap<(u32, u32), PlacementSpec>,
    last_term_size: (u16, u16),
    force_place: bool,
    pending_upload_resync_at: Option<Instant>,
    video_buf_ids: HashMap<u32, (u32, u32, usize)>,
    pub dim_cache: HashMap<String, (u32, u32)>,
    pub halfblock_thumbs: HashMap<(String, u32, u32), Vec<Vec<([u8; 3], [u8; 3])>>>,
    pub syw_cache: HashMap<u32, SywSlotMeta>,
    pub compare_tabs: HashMap<u32, usize>, // 0=side, 1=before, 2=after
    pub pdf_pages: HashMap<u32, usize>,    // 0-based active PDF page
    pub videos: HashMap<u32, SywVideoState>,
    pub audios: HashMap<u32, SywAudioState>,
    direct_media_jobs: Arc<Mutex<HashMap<String, DirectMediaStatus>>>,
    mermaid_jobs: Arc<Mutex<HashMap<u64, MermaidRenderStatus>>>,
    png_jobs: Arc<Mutex<HashMap<String, PngJob>>>,
    /// Set when a job in the background has something new to show.
    job_done: Arc<AtomicBool>,
    bg_workers: Arc<AtomicUsize>,
    files_epoch: u64,
}

impl KittyMediaManager {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            max_cached_images: crate::state::settings::DEFAULT_MAX_CACHED_IMAGES,
            max_image_bytes: crate::state::settings::DEFAULT_MEDIA_MAX_PNG_KB * 1024,
            max_image_edge_px: crate::state::settings::DEFAULT_MEDIA_MAX_EDGE_PX,
            max_video_fps: crate::state::settings::DEFAULT_VIDEO_PREVIEW_FPS,
            max_video_frame_bytes: crate::state::settings::DEFAULT_VIDEO_MAX_FRAME_KB * 1024,
            resync_delay_ms: crate::state::settings::DEFAULT_MEDIA_RESYNC_DELAY_MS,
            transmitted: HashMap::new(),
            transmitted_dims: HashMap::new(),
            png_ram_cache: HashMap::new(),
            lru_tick: 0,
            next_id: 1,
            active_placements: HashMap::new(),
            last_term_size: (0, 0),
            force_place: false,
            pending_upload_resync_at: None,
            video_buf_ids: HashMap::new(),
            dim_cache: HashMap::new(),
            halfblock_thumbs: HashMap::new(),
            syw_cache: HashMap::new(),
            compare_tabs: HashMap::new(),
            pdf_pages: HashMap::new(),
            videos: HashMap::new(),
            audios: HashMap::new(),
            direct_media_jobs: Arc::new(Mutex::new(HashMap::new())),
            mermaid_jobs: Arc::new(Mutex::new(HashMap::new())),
            png_jobs: Arc::default(),
            job_done: Arc::default(),
            bg_workers: Arc::default(),
            files_epoch: 0,
        }
    }

    /// Finished turns are not drawn again unless something tells that a picture may be different.
    pub fn files_may_have_changed(&mut self) {
        self.files_epoch += 1;
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id.max(1);
        self.next_id = if id >= 0x00FF_FFFE { 1 } else { id + 1 };
        id
    }

    /// Marks active placements dirty immediately (so the next draw re-emits `a=p` after any
    /// terminal clear `\x1b[2J`) and schedules a debounced double-buffered texture re-upload
    /// so newly attached SSH / Herdr Mobile clients receive all visible textures cleanly.
    pub fn notify_terminal_resync(&mut self) {
        self.notify_terminal_resync_at(Instant::now());
    }

    pub fn notify_terminal_resync_at(&mut self, now: Instant) {
        if !self.enabled {
            return;
        }
        self.force_place = true;
        let delay = crate::state::settings::clamp_media_resync_delay_ms(self.resync_delay_ms);
        self.pending_upload_resync_at = Some(now + std::time::Duration::from_millis(delay));
    }

    pub fn has_pending_resync(&self) -> bool {
        self.enabled && self.pending_upload_resync_at.is_some()
    }

    pub fn cached_syw(&mut self, slot_id: u32) -> Option<SywSlotMeta> {
        if let Some(m) = self.syw_cache.get(&slot_id) {
            return Some(m.clone());
        }
        let loaded = load_syw_slot(slot_id)?;
        if self.syw_cache.len() >= MAX_SYW_CACHE {
            self.syw_cache.clear();
        }
        self.syw_cache.insert(slot_id, loaded.clone());
        Some(loaded)
    }

    pub fn cached_dimensions(&mut self, path: &str) -> Option<(u32, u32)> {
        let key = file_stamp(Path::new(path));
        if let Some(&d) = self.dim_cache.get(&key) {
            return Some(d);
        }
        let d = image::image_dimensions(path).ok()?;
        if self.dim_cache.len() >= MAX_DIM_CACHE {
            self.dim_cache.clear();
        }
        self.dim_cache.insert(key, d);
        Some(d)
    }

    pub fn cached_halfblock_thumb(
        &mut self,
        path: &str,
        cols: u32,
        rows: u32,
    ) -> Option<Vec<Vec<([u8; 3], [u8; 3])>>> {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let stamp = file_stamp(Path::new(path));
        let key = (stamp.clone(), cols, rows);
        if let Some(cached) = self.halfblock_thumbs.get(&key) {
            return Some(cached.clone());
        }
        let meta = fs::metadata(path).ok()?;
        if !meta.is_file() || meta.len() > MAX_IMAGE_DECODE_FILE_BYTES {
            return None;
        }
        if let Ok((w, h)) = image::image_dimensions(path) {
            if u64::from(w).saturating_mul(u64::from(h)) > MAX_IMAGE_DECODE_PIXELS {
                return None;
            }
        }
        let img = image::open(path).ok()?;
        self.dim_cache
            .entry(stamp)
            .or_insert((img.width(), img.height()));
        let resized = img
            .resize_exact(cols, rows * 2, image::imageops::FilterType::Triangle)
            .to_rgb8();
        let mut grid = Vec::with_capacity(rows as usize);
        for r in 0..rows {
            let mut row = Vec::with_capacity(cols as usize);
            for c in 0..cols {
                let top = resized.get_pixel(c, r * 2).0;
                let bot = resized.get_pixel(c, r * 2 + 1).0;
                row.push((top, bot));
            }
            grid.push(row);
        }
        if self.halfblock_thumbs.len() >= MAX_HALFBLOCK_THUMBS {
            self.halfblock_thumbs.clear();
        }
        self.halfblock_thumbs.insert(key, grid.clone());
        Some(grid)
    }

    pub fn has_playing_video(&self) -> bool {
        self.videos
            .values()
            .any(|v| v.playing && !v.frames.is_empty())
    }

    pub fn has_active_media(&self) -> bool {
        if self.has_playing_video() || self.audios.values().any(|a| a.playing) {
            return true;
        }
        let jobs = self.png_jobs.lock().unwrap_or_else(|e| e.into_inner());
        if jobs.values().any(|job| matches!(job, PngJob::Running)) {
            return true;
        }
        let dm_loading = self
            .direct_media_jobs
            .lock()
            .map(|g| g.values().any(|s| matches!(s, DirectMediaStatus::Loading)))
            .unwrap_or(false);
        if dm_loading {
            return true;
        }
        let mermaid_loading = self
            .mermaid_jobs
            .lock()
            .map(|g| {
                g.values()
                    .any(|s| matches!(s, MermaidRenderStatus::Loading))
            })
            .unwrap_or(false);
        // Last, so that a job that ends while we look is seen here.
        mermaid_loading || self.job_done.load(Ordering::Acquire)
    }

    pub fn has_playing_hq_video(&self) -> bool {
        self.videos.values().any(|v| v.playing && v.full_res)
    }

    /// Order-independent, zero-allocation fingerprint of all media state that affects
    /// timeline layout or control bars, allowing completed turns with media to hit `TURN_RENDER_CACHE`.
    pub fn media_render_fingerprint(&self) -> u64 {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut h = DefaultHasher::new();
        self.enabled.hash(&mut h);
        self.files_epoch.hash(&mut h);
        self.dim_cache.len().hash(&mut h);
        self.syw_cache.len().hash(&mut h);

        let mut tabs_acc = 0u64;
        for (&sid, &tab) in &self.compare_tabs {
            let mut sh = DefaultHasher::new();
            sid.hash(&mut sh);
            tab.hash(&mut sh);
            tabs_acc = tabs_acc.wrapping_add(sh.finish());
        }
        tabs_acc.hash(&mut h);

        let mut pdf_acc = 0u64;
        for (&sid, &page) in &self.pdf_pages {
            let mut sh = DefaultHasher::new();
            sid.hash(&mut sh);
            page.hash(&mut sh);
            pdf_acc = pdf_acc.wrapping_add(sh.finish());
        }
        pdf_acc.hash(&mut h);

        let mut vid_acc = 0u64;
        for (&sid, v) in &self.videos {
            let mut sh = DefaultHasher::new();
            sid.hash(&mut sh);
            v.playing.hash(&mut sh);
            v.muted.hash(&mut sh);
            v.repeat.hash(&mut sh);
            v.frame_idx.hash(&mut sh);
            v.frames.len().hash(&mut sh);
            v.full_res.hash(&mut sh);
            vid_acc = vid_acc.wrapping_add(sh.finish());
        }
        vid_acc.hash(&mut h);

        let mut aud_acc = 0u64;
        for (&sid, a) in &self.audios {
            let mut sh = DefaultHasher::new();
            sid.hash(&mut sh);
            a.playing.hash(&mut sh);
            a.repeat.hash(&mut sh);
            ((a.current_secs() * 4.0) as u32).hash(&mut sh);
            aud_acc = aud_acc.wrapping_add(sh.finish());
        }
        aud_acc.hash(&mut h);

        if let Ok(jobs) = self.direct_media_jobs.lock() {
            let mut dm_acc = 0u64;
            for (k, st) in jobs.iter() {
                let mut sh = DefaultHasher::new();
                k.hash(&mut sh);
                match st {
                    DirectMediaStatus::Loading => 1u8.hash(&mut sh),
                    DirectMediaStatus::Ready(sid) => {
                        2u8.hash(&mut sh);
                        sid.hash(&mut sh);
                    }
                    DirectMediaStatus::Failed(_) => 3u8.hash(&mut sh),
                }
                dm_acc = dm_acc.wrapping_add(sh.finish());
            }
            dm_acc.hash(&mut h);
        }

        if let Ok(jobs) = self.mermaid_jobs.lock() {
            let mut mm_acc = 0u64;
            for (&k, st) in jobs.iter() {
                let mut sh = DefaultHasher::new();
                k.hash(&mut sh);
                match st {
                    MermaidRenderStatus::Loading => 1u8.hash(&mut sh),
                    MermaidRenderStatus::Ready(diagram) => {
                        2u8.hash(&mut sh);
                        diagram.line_count().hash(&mut sh);
                    }
                    MermaidRenderStatus::Unsupported => 3u8.hash(&mut sh),
                }
                mm_acc = mm_acc.wrapping_add(sh.finish());
            }
            mm_acc.hash(&mut h);
        }

        h.finish()
    }

    /// Hash of Mermaid render job states only, for caching Markdown document modals.
    pub fn mermaid_state_hash(&self) -> u64 {
        let mut acc = 0u64;
        if let Ok(jobs) = self.mermaid_jobs.lock() {
            for (&k, st) in jobs.iter() {
                let mut sh = DefaultHasher::new();
                k.hash(&mut sh);
                match st {
                    MermaidRenderStatus::Loading => 1u8.hash(&mut sh),
                    MermaidRenderStatus::Ready(diagram) => {
                        2u8.hash(&mut sh);
                        diagram.line_count().hash(&mut sh);
                    }
                    MermaidRenderStatus::Unsupported => 3u8.hash(&mut sh),
                }
                acc = acc.wrapping_add(sh.finish());
            }
        }
        acc
    }

    pub fn tick_videos(&mut self) -> bool {
        let mut dirty = false;
        let now = Instant::now();
        let fps_cap = crate::state::settings::clamp_video_preview_fps(self.max_video_fps) as f32;
        for v in self.videos.values_mut() {
            if let Some(ref mut child) = v.audio_child {
                if let Ok(Some(_)) = child.try_wait() {
                    v.audio_child = None;
                }
            }
            if !v.playing || v.frames.is_empty() {
                continue;
            }
            // By the clock and not by ticks, or the picture falls behind the sound.
            let src_fps = v.fps.max(1.0);
            let elapsed = now.duration_since(v.last_tick).as_secs_f32();
            let advance = (elapsed * src_fps) as usize;
            if advance == 0 || (!v.full_res && elapsed * fps_cap < 1.0) {
                continue;
            }
            v.last_tick += std::time::Duration::from_secs_f32(advance as f32 / src_fps);
            if v.frame_idx + advance < v.frames.len() {
                v.frame_idx += advance;
            } else if v.repeat {
                v.frame_idx = 0;
                v.last_tick = now;
                v.start_audio_if_available();
            } else {
                v.frame_idx = v.frames.len() - 1;
                v.playing = false;
                v.stop_audio();
            }
            dirty = true;
        }
        dirty
    }

    pub fn tick_media(&mut self) -> bool {
        let mut dirty = self.job_done.swap(false, Ordering::AcqRel);
        dirty |= self.tick_videos();
        for a in self.audios.values_mut() {
            if !a.playing {
                continue;
            }
            let cur = a.current_secs();
            let mut finished = false;
            if let Some(ref mut child) = a.child {
                if let Ok(Some(_)) = child.try_wait() {
                    a.child = None;
                    finished = true;
                }
            }
            if finished || (a.duration > 0.0 && cur >= a.duration) {
                a.stop_child();
                if a.repeat {
                    a.position_secs = 0.0;
                    a.start_offset = 0.0;
                    a.child = spawn_audio_player(&a.source, 0.0);
                    a.started_at = Some(Instant::now());
                    a.playing = true;
                } else {
                    a.playing = false;
                    a.position_secs = 0.0;
                    a.start_offset = 0.0;
                    a.started_at = None;
                }
            }
            dirty = true;
        }
        dirty
    }

    fn ensure_video_state(&mut self, slot_id: u32) -> Option<&mut SywVideoState> {
        let meta = self.cached_syw(slot_id)?;
        let entry = self.videos.entry(slot_id).or_insert_with(|| {
            let frames = meta
                .frames_dir
                .as_deref()
                .map(list_video_frames)
                .unwrap_or_default();
            SywVideoState {
                playing: false,
                muted: true, // Muted by default
                repeat: false,
                frame_idx: 0,
                frames,
                fps: meta.fps.unwrap_or(10.0),
                full_res: meta.hq,
                last_tick: Instant::now(),
                source: meta.source.clone(),
                audio_child: None,
            }
        });
        if entry.frames.is_empty() {
            if let Some(dir) = meta.frames_dir.as_deref() {
                entry.frames = list_video_frames(dir);
            }
        }
        Some(entry)
    }

    pub fn toggle_video(&mut self, slot_id: u32) {
        if let Some(entry) = self.ensure_video_state(slot_id) {
            if entry.playing {
                entry.playing = false;
                entry.stop_audio();
            } else {
                if !entry.frames.is_empty() && entry.frame_idx + 1 >= entry.frames.len() {
                    entry.frame_idx = 0;
                }
                entry.playing = true;
                entry.last_tick = Instant::now();
                entry.start_audio_if_available();
            }
        }
    }

    pub fn toggle_video_mute(&mut self, slot_id: u32) {
        if let Some(entry) = self.ensure_video_state(slot_id) {
            entry.muted = !entry.muted;
            if entry.muted {
                entry.stop_audio();
            } else if entry.playing {
                entry.start_audio_if_available();
            }
        }
    }

    pub fn seek_video(&mut self, slot_id: u32, delta_secs: f32) {
        if let Some(v) = self.ensure_video_state(slot_id) {
            v.seek_seconds(delta_secs);
            if v.playing {
                v.start_audio_if_available();
            }
        }
    }

    fn ensure_audio_state(&mut self, slot_id: u32) -> Option<&mut SywAudioState> {
        let meta = self.cached_syw(slot_id)?;
        let source = meta.source.clone()?;
        let duration = meta.duration.unwrap_or(0.0);
        let entry = self.audios.entry(slot_id).or_insert_with(|| SywAudioState {
            playing: false,
            repeat: false,
            position_secs: 0.0,
            duration,
            source,
            started_at: None,
            start_offset: 0.0,
            child: None,
        });
        Some(entry)
    }

    pub fn toggle_audio(&mut self, slot_id: u32) {
        if let Some(a) = self.ensure_audio_state(slot_id) {
            if a.playing {
                a.position_secs = a.current_secs();
                a.stop_child();
                a.playing = false;
                a.started_at = None;
            } else {
                if a.duration > 0.0 && a.position_secs >= a.duration - 0.05 {
                    a.position_secs = 0.0;
                }
                a.start_offset = a.position_secs;
                a.child = spawn_audio_player(&a.source, a.position_secs);
                a.started_at = Some(Instant::now());
                a.playing = true;
            }
        }
    }

    pub fn seek_audio(&mut self, slot_id: u32, delta_secs: f32) {
        if let Some(a) = self.ensure_audio_state(slot_id) {
            let cur = a.current_secs();
            let next = if a.duration > 0.0 {
                (cur + delta_secs).clamp(0.0, a.duration)
            } else {
                (cur + delta_secs).max(0.0)
            };
            a.position_secs = next;
            if a.playing {
                a.stop_child();
                a.start_offset = next;
                a.child = spawn_audio_player(&a.source, next);
                a.started_at = Some(Instant::now());
            }
        }
    }

    pub fn toggle_media(&mut self, slot_id: u32) {
        if let Some(meta) = self.cached_syw(slot_id) {
            if meta.kind == "audio" {
                self.toggle_audio(slot_id);
            } else {
                self.toggle_video(slot_id);
            }
        }
    }

    pub fn seek_media(&mut self, slot_id: u32, delta_secs: f32) {
        if let Some(meta) = self.cached_syw(slot_id) {
            if meta.kind == "audio" {
                self.seek_audio(slot_id, delta_secs);
            } else {
                self.seek_video(slot_id, delta_secs);
            }
        }
    }

    pub fn toggle_repeat(&mut self, slot_id: u32) {
        if let Some(meta) = self.cached_syw(slot_id) {
            if meta.kind == "audio" {
                if let Some(a) = self.ensure_audio_state(slot_id) {
                    a.repeat = !a.repeat;
                }
            } else if let Some(v) = self.ensure_video_state(slot_id) {
                v.repeat = !v.repeat;
            }
        }
    }

    /// Resolve the active display PNG path for any media slot (compare tab, PDF page, video frame, audio waveform, image).
    pub fn active_slot_image_path(&mut self, slot_id: u32) -> Option<String> {
        let m = self.cached_syw(slot_id)?;
        if m.kind == "compare" && !m.views.is_empty() {
            let tab = self.compare_tabs.get(&slot_id).copied().unwrap_or(0);
            return m.views.get(tab).or(m.png.as_ref()).cloned();
        }
        if m.kind == "pdf" && !m.pages.is_empty() {
            let page_idx = self
                .pdf_pages
                .get(&slot_id)
                .copied()
                .or(m.page_idx)
                .unwrap_or(0)
                .min(m.pages.len().saturating_sub(1));
            return m.pages.get(page_idx).or(m.png.as_ref()).cloned();
        }
        if m.kind == "video" {
            if let Some(vs) = self.videos.get(&slot_id) {
                if let Some(p) = vs.current_frame_path() {
                    return Some(p.to_string_lossy().to_string());
                }
            }
        }
        m.png
    }

    /// Dynamically compute viewport-fitted `(cols, rows)` preserving exact pixel aspect ratio
    /// across desktop and narrow mobile viewports.
    pub fn dynamic_slot_cells(&mut self, slot_id: u32, max_cols: u16, max_rows: u16) -> (u16, u16) {
        let active_path = self.active_slot_image_path(slot_id);
        let dims = active_path
            .as_deref()
            .and_then(|p| self.cached_dimensions(p))
            .or_else(|| {
                self.cached_syw(slot_id)
                    .and_then(|m| match (m.orig_width, m.orig_height) {
                        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
                        _ => None,
                    })
            });
        if let Some((iw, ih)) = dims {
            return fit_image_cells(iw, ih, max_cols, max_rows);
        }
        if let Some(m) = self.cached_syw(slot_id) {
            let (cw, ch) = cell_pixel_size();
            let est_w = (m.cols.max(8) as f32 * cw).round() as u32;
            let est_h = (m.rows.max(4) as f32 * ch).round() as u32;
            return fit_image_cells(est_w, est_h, max_cols, max_rows);
        }
        (max_cols.clamp(8, 40), max_rows.clamp(4, 12))
    }

    pub fn dynamic_modal_slot_cells(
        &mut self,
        slot_id: u32,
        max_cols: u16,
        max_rows: u16,
    ) -> (u16, u16) {
        let active_path = self.active_slot_image_path(slot_id);
        let dims = active_path
            .as_deref()
            .and_then(|p| self.cached_dimensions(p))
            .or_else(|| {
                self.cached_syw(slot_id)
                    .and_then(|m| match (m.orig_width, m.orig_height) {
                        (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
                        _ => None,
                    })
            });
        if let Some((iw, ih)) = dims {
            return fit_modal_media_cells(iw, ih, max_cols, max_rows);
        }
        (max_cols.max(8), max_rows.max(4))
    }

    pub fn current_pdf_page(&mut self, slot_id: u32) -> (usize, usize) {
        let Some(meta) = self.cached_syw(slot_id) else {
            return (0, 0);
        };
        let total = meta.pages.len().max(meta.page_count.unwrap_or(0));
        if total == 0 {
            return (0, 0);
        }
        let default_idx = meta.page_idx.unwrap_or(0).min(total.saturating_sub(1));
        let cur = *self.pdf_pages.entry(slot_id).or_insert(default_idx);
        (cur.min(total.saturating_sub(1)), total)
    }

    pub fn pdf_step(&mut self, slot_id: u32, delta: isize) {
        let (cur, total) = self.current_pdf_page(slot_id);
        if total == 0 {
            return;
        }
        let next = (cur as isize + delta).clamp(0, (total - 1) as isize) as usize;
        self.pdf_pages.insert(slot_id, next);
    }

    pub fn set_compare_tab(&mut self, slot_id: u32, tab: usize) {
        self.compare_tabs.insert(slot_id, tab.min(2));
    }

    /// Lazily prepare a native media slot in a background thread for direct Markdown
    /// embeds like `![caption](/abs/path/video.mp4|.wav|.pdf)`.
    pub fn ensure_direct_media_slot(&mut self, path: &str, kind: &str) -> DirectMediaStatus {
        // Another version of the file (or a changed video FPS setting) gets its own preview.
        let fps = crate::state::settings::clamp_video_preview_fps(self.max_video_fps);
        let key = if matches!(kind, "video" | "video_hq") {
            format!("{kind}:{fps}:{}", file_stamp(Path::new(path)))
        } else {
            format!("{kind}:{}", file_stamp(Path::new(path)))
        };
        {
            let guard = self
                .direct_media_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(st) = guard.get(&key) {
                return st.clone();
            }
        }
        if !Path::new(path).is_file() {
            let st = DirectMediaStatus::Failed(format!("file not found: {path}"));
            let mut guard = self
                .direct_media_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.len() >= MAX_MEDIA_JOB_ENTRIES {
                guard.retain(|_, v| matches!(v, DirectMediaStatus::Loading));
            }
            guard.insert(key, st.clone());
            return st;
        }
        if self.bg_workers.load(Ordering::Acquire) >= MAX_BG_MEDIA_WORKERS {
            return DirectMediaStatus::Loading;
        }
        {
            let mut guard = self
                .direct_media_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.len() >= MAX_MEDIA_JOB_ENTRIES {
                guard.retain(|_, v| matches!(v, DirectMediaStatus::Loading));
            }
            guard.insert(key.clone(), DirectMediaStatus::Loading);
        }
        let jobs = Arc::clone(&self.direct_media_jobs);
        let path_owned = path.to_string();
        let kind_owned = kind.to_string();
        let job_done = Arc::clone(&self.job_done);
        let bg_workers = Arc::clone(&self.bg_workers);
        bg_workers.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || {
            let status = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                prepare_direct_media_blocking(&path_owned, &kind_owned, fps)
            })) {
                Ok(Ok(slot_id)) => DirectMediaStatus::Ready(slot_id),
                Ok(Err(e)) => DirectMediaStatus::Failed(e),
                Err(_) => DirectMediaStatus::Failed("preview worker panicked".into()),
            };
            bg_workers.fetch_sub(1, Ordering::AcqRel);
            let mut g = jobs.lock().unwrap_or_else(|e| e.into_inner());
            g.insert(key, status);
            // Still under the lock: `has_active_media` must see either the running job or this.
            job_done.store(true, Ordering::Release);
        });
        DirectMediaStatus::Loading
    }

    /// Lazily render a Markdown ```mermaid block to Unicode box-drawing lines using bundled lovely-mermaid.
    pub fn render_mermaid_lines(&mut self, source: &str) -> MermaidRenderStatus {
        let mut h = DefaultHasher::new();
        source.hash(&mut h);
        let key = h.finish();
        {
            let guard = self.mermaid_jobs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(st) = guard.get(&key) {
                return st.clone();
            }
        }
        if self.bg_workers.load(Ordering::Acquire) >= MAX_BG_MEDIA_WORKERS {
            return MermaidRenderStatus::Loading;
        }
        {
            let mut guard = self.mermaid_jobs.lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() >= MAX_MEDIA_JOB_ENTRIES {
                guard.retain(|_, v| matches!(v, MermaidRenderStatus::Loading));
            }
            guard.insert(key, MermaidRenderStatus::Loading);
        }
        let jobs = Arc::clone(&self.mermaid_jobs);
        let src_owned = source.to_string();
        let job_done = Arc::clone(&self.job_done);
        let bg_workers = Arc::clone(&self.bg_workers);
        bg_workers.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || {
            let status = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                render_mermaid_via_node(&src_owned)
            })) {
                Ok(Some(diagram)) if !diagram.is_empty() => MermaidRenderStatus::Ready(diagram),
                _ => MermaidRenderStatus::Unsupported,
            };
            bg_workers.fetch_sub(1, Ordering::AcqRel);
            let mut g = jobs.lock().unwrap_or_else(|e| e.into_inner());
            g.insert(key, status);
            // Still under the lock: `has_active_media` must see either the running job or this.
            job_done.store(true, Ordering::Release);
        });
        MermaidRenderStatus::Loading
    }

    /// Runs `convert_to_png` on another thread. Returns the PNG once it is done.
    fn convert_in_background(
        &self,
        key: &str,
        path: &Path,
        max_bytes: usize,
        max_edge: u32,
    ) -> Option<Vec<u8>> {
        let mut jobs = self.png_jobs.lock().unwrap_or_else(|e| e.into_inner());
        match jobs.remove(key) {
            Some(PngJob::Done(Some(png))) => return Some(png),
            // A file that cannot be converted stays here, so it is not tried on every frame.
            Some(job) => {
                jobs.insert(key.to_string(), job);
                return None;
            }
            None => {}
        }
        if self.bg_workers.load(Ordering::Acquire) >= MAX_BG_MEDIA_WORKERS {
            return None;
        }
        if jobs.len() >= MAX_PNG_JOB_ENTRIES {
            jobs.retain(|_, v| matches!(v, PngJob::Running));
        }
        jobs.insert(key.to_string(), PngJob::Running);
        let (key, path) = (key.to_string(), path.to_path_buf());
        let (jobs, job_done, bg_workers) = (
            Arc::clone(&self.png_jobs),
            Arc::clone(&self.job_done),
            Arc::clone(&self.bg_workers),
        );
        bg_workers.fetch_add(1, Ordering::AcqRel);
        std::thread::spawn(move || {
            let png = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                convert_to_png(&path, max_bytes, max_edge)
            }))
            .ok()
            .flatten();
            bg_workers.fetch_sub(1, Ordering::AcqRel);
            let mut jobs = jobs.lock().unwrap_or_else(|e| e.into_inner());
            if jobs.len() >= MAX_PNG_JOB_ENTRIES {
                jobs.retain(|_, v| matches!(v, PngJob::Running));
            }
            jobs.insert(key, PngJob::Done(png));
            // Still under the lock, as in the other jobs.
            job_done.store(true, Ordering::Release);
        });
        None
    }

    /// `None` if the image cannot be shown, or not yet.
    fn load_cached_png_payload(
        &mut self,
        cache_key: &str,
        path: &Path,
        max_bytes: usize,
        max_edge: u32,
    ) -> Option<(Arc<Vec<u8>>, (u32, u32))> {
        self.lru_tick = self.lru_tick.wrapping_add(1);
        let tick = self.lru_tick;
        if let Some(entry) = self.png_ram_cache.get_mut(cache_key) {
            entry.last_used = tick;
            return Some((Arc::clone(&entry.bytes), entry.dims));
        }
        let png = match read_small_png(path, max_bytes, max_edge) {
            Some(png) => png,
            None => self.convert_in_background(cache_key, path, max_bytes, max_edge)?,
        };
        let dims = png_dimensions_from_bytes(&png).unwrap_or((0, 0));
        let arc = Arc::new(png);
        let ram_cap = crate::state::settings::clamp_max_cached_images(self.max_cached_images)
            .saturating_add(8);
        if self.png_ram_cache.len() >= ram_cap {
            if let Some(oldest_key) = self
                .png_ram_cache
                .iter()
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            {
                self.png_ram_cache.remove(&oldest_key);
            }
        }
        self.png_ram_cache.insert(
            cache_key.to_string(),
            CachedPngPayload {
                bytes: Arc::clone(&arc),
                dims,
                last_used: tick,
            },
        );
        Some((arc, dims))
    }

    fn load_cached_icon_payload(
        &mut self,
        cache_key: &str,
        raw_png: &[u8],
        cols: u16,
        centered_2row: bool,
    ) -> (Arc<Vec<u8>>, (u32, u32)) {
        self.lru_tick = self.lru_tick.wrapping_add(1);
        let tick = self.lru_tick;
        if let Some(entry) = self.png_ram_cache.get_mut(cache_key) {
            entry.last_used = tick;
            return (Arc::clone(&entry.bytes), entry.dims);
        }
        let vec_bytes = pad_png_for_icon_cells(raw_png, cols, centered_2row)
            .unwrap_or_else(|| raw_png.to_vec());
        let dims = png_dimensions_from_bytes(&vec_bytes).unwrap_or((64, 64));
        let arc = Arc::new(vec_bytes);
        self.png_ram_cache.insert(
            cache_key.to_string(),
            CachedPngPayload {
                bytes: Arc::clone(&arc),
                dims,
                last_used: tick,
            },
        );
        (arc, dims)
    }

    fn collect_resident_image_ids(&self) -> Vec<u32> {
        let mut ids: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        for (k, &id) in &self.transmitted {
            if !k.starts_with("vid:") && id > 0 {
                ids.insert(id);
            }
        }
        for &(id_a, id_b, _) in self.video_buf_ids.values() {
            if id_a > 0 {
                ids.insert(id_a);
            }
            if id_b > 0 {
                ids.insert(id_b);
            }
        }
        for &(id, _) in self.active_placements.keys() {
            if id > 0 {
                ids.insert(id);
            }
        }
        ids.into_iter().collect()
    }

    pub fn clear_all(&mut self) {
        if !self.enabled {
            return;
        }
        let mut out = io::stdout();
        self.clear_all_with_writer(&mut out);
    }

    pub fn clear_all_with_writer(&mut self, out: &mut impl Write) {
        if !self.enabled {
            return;
        }
        let had_any = !self.active_placements.is_empty()
            || !self.transmitted.is_empty()
            || !self.video_buf_ids.is_empty();
        if !had_any {
            return;
        }
        let _ = out.write_all(b"\x1b[?2026h");
        let _ = out.write_all(encode_kitty_delete_all_and_free().as_bytes());
        let _ = out.write_all(b"\x1b[?2026l");
        let _ = out.flush();
        self.transmitted.clear();
        self.transmitted_dims.clear();
        self.video_buf_ids.clear();
        self.active_placements.clear();
        self.force_place = false;
    }

    /// Stops videos that are out of sight: they would redraw the screen for nothing, and the
    /// button to stop the one in a closed viewer is gone. Without pictures there is only the sound
    /// of the timeline's videos, so those go on.
    pub fn pause_hidden_videos(&mut self, slots: &[VisibleMediaSlot], overlay_open: bool) {
        let is_shown = |id: u32| {
            slots.iter().any(|slot| {
                matches!(slot.kind, VisibleMediaKind::Syw { slot_id } if slot_id == id)
                    && (!overlay_open || slot.allow_when_overlay)
            })
        };
        for (&id, video) in &mut self.videos {
            if video.playing
                && (self.enabled || video.full_res || id >= 0x8000_0000)
                && !is_shown(id)
            {
                video.playing = false;
                video.stop_audio();
            }
        }
        // Stop modal-owned audio players (slot_id >= 0x8000_0000) when their viewer closes.
        for (&id, audio) in &mut self.audios {
            if audio.playing && id >= 0x8000_0000 && !is_shown(id) {
                audio.playing = false;
                audio.stop_child();
            }
        }
        if self.videos.len() > MAX_VIDEOS {
            self.videos
                .retain(|&id, video| video.playing || is_shown(id));
        }
    }

    pub fn sync_visible_slots(
        &mut self,
        slots: &[VisibleMediaSlot],
        overlay_open: bool,
        term_size: (u16, u16),
    ) {
        if !self.enabled {
            return;
        }
        let mut out = io::stdout();
        self.sync_visible_slots_with_writer(
            &mut out,
            slots,
            overlay_open,
            term_size,
            Instant::now(),
        );
    }

    pub fn sync_visible_slots_with_writer(
        &mut self,
        out: &mut impl Write,
        slots: &[VisibleMediaSlot],
        overlay_open: bool,
        term_size: (u16, u16),
        now: Instant,
    ) {
        if !self.enabled {
            return;
        }
        if term_size != (0, 0) && self.last_term_size != (0, 0) && term_size != self.last_term_size
        {
            self.notify_terminal_resync_at(now);
        }
        if term_size != (0, 0) {
            self.last_term_size = term_size;
        }

        let mut delete_seq = String::new();
        if self
            .pending_upload_resync_at
            .is_some_and(|deadline| now >= deadline)
        {
            self.pending_upload_resync_at = None;
            // Double-buffered zero-flash resync: retire all old IDs AFTER placing fresh IDs
            // inside the synchronized `?2026h..l` block so desktop never blinks while newly
            // attached SSH / Herdr Mobile clients receive fresh `a=t` + `a=p`.
            for old_id in self.collect_resident_image_ids() {
                delete_seq.push_str(&encode_kitty_delete_image_and_free(old_id));
            }
            self.transmitted.clear();
            self.transmitted_dims.clear();
            self.video_buf_ids.clear();
            self.active_placements.clear();
            self.force_place = true;
        }

        let active_slots: Vec<&VisibleMediaSlot> = slots
            .iter()
            .filter(|s| (!overlay_open || s.allow_when_overlay) && s.rows > 0)
            .collect();
        if active_slots.is_empty() {
            for old_id in self.collect_resident_image_ids() {
                delete_seq.push_str(&encode_kitty_delete_image_and_free(old_id));
            }
            self.transmitted.clear();
            self.transmitted_dims.clear();
            self.video_buf_ids.clear();
            self.active_placements.clear();
            self.force_place = false;
            if !delete_seq.is_empty() {
                let _ = out.write_all(b"\x1b[?2026h");
                let _ = out.write_all(delete_seq.as_bytes());
                let _ = out.write_all(b"\x1b[?2026l");
                let _ = out.flush();
            }
            return;
        }

        let mut transmit_seq = String::new();
        let mut place_seq = String::new();
        let mut active_keys: std::collections::HashSet<String> =
            std::collections::HashSet::with_capacity(active_slots.len());
        let mut active_video_sids: std::collections::HashSet<u32> =
            std::collections::HashSet::new();
        let mut per_image_occ: HashMap<u32, u32> = HashMap::with_capacity(active_slots.len());
        let mut next_placements: HashMap<(u32, u32), PlacementSpec> =
            HashMap::with_capacity(active_slots.len());
        let mut next_active_ids: std::collections::HashSet<u32> =
            std::collections::HashSet::with_capacity(active_slots.len());

        for slot in &active_slots {
            let mut newly_transmitted = false;
            let mut slot_frame_swapped = false;
            let (image_id, (png_w, png_h)) = if let VisibleMediaKind::InlinePng {
                key,
                png,
                centered_2row,
            } = &slot.kind
            {
                let cache_key = format!("{key}:c{}:2r{}", slot.cols, u8::from(*centered_2row));
                active_keys.insert(cache_key.clone());
                if let Some(&id) = self.transmitted.get(&cache_key) {
                    let dims = self.transmitted_dims.get(&id).copied().unwrap_or((64, 64));
                    (id, dims)
                } else {
                    let (bytes, dims) =
                        self.load_cached_icon_payload(&cache_key, png, slot.cols, *centered_2row);
                    let id = self.alloc_id();
                    transmit_seq.push_str(&encode_kitty_transmit(id, &bytes));
                    self.transmitted.insert(cache_key, id);
                    self.transmitted_dims.insert(id, dims);
                    newly_transmitted = true;
                    (id, dims)
                }
            } else {
                let mut video_slot_id: Option<u32> = None;
                let resolved_path: Option<PathBuf> = match &slot.kind {
                    VisibleMediaKind::ImageFile { path } => Some(PathBuf::from(path)),
                    VisibleMediaKind::Syw { slot_id } => {
                        let meta = self.cached_syw(*slot_id);
                        if let Some(m) = meta {
                            if m.kind == "compare" && !m.views.is_empty() {
                                let tab = self.compare_tabs.get(slot_id).copied().unwrap_or(0);
                                m.views.get(tab).or(m.png.as_ref()).map(PathBuf::from)
                            } else if m.kind == "pdf" && !m.pages.is_empty() {
                                let page_idx = self
                                    .pdf_pages
                                    .get(slot_id)
                                    .copied()
                                    .or(m.page_idx)
                                    .unwrap_or(0)
                                    .min(m.pages.len().saturating_sub(1));
                                m.pages.get(page_idx).or(m.png.as_ref()).map(PathBuf::from)
                            } else if m.kind == "video" {
                                video_slot_id = Some(*slot_id);
                                if let Some(vs) = self.videos.get(slot_id) {
                                    vs.current_frame_path()
                                        .map(PathBuf::from)
                                        .or_else(|| m.png.as_ref().map(PathBuf::from))
                                } else {
                                    m.png.as_ref().map(PathBuf::from)
                                }
                            } else {
                                m.png.as_ref().map(PathBuf::from)
                            }
                        } else {
                            None
                        }
                    }
                    VisibleMediaKind::InlinePng { .. } => unreachable!(),
                };
                let Some(path) = resolved_path.filter(|p| p.is_file()) else {
                    continue;
                };
                if let Some(vsid) = video_slot_id {
                    active_video_sids.insert(vsid);
                    let vid_key = format!("vid:{vsid}");
                    active_keys.insert(vid_key.clone());
                    let is_hq_modal = slot.allow_when_overlay
                        || self.videos.get(&vsid).is_some_and(|v| v.full_res);
                    let (max_vbytes, v_edge) = if is_hq_modal {
                        (8 * 1024 * 1024, 4096)
                    } else {
                        (self.max_video_frame_bytes, self.max_image_edge_px.max(640))
                    };
                    let frame_key = format!("{}:{max_vbytes}:{v_edge}", file_stamp(&path));
                    let frame_hash = slot_frame_hash(&frame_key);
                    let had_buf = self.video_buf_ids.contains_key(&vsid);
                    let (id_a, id_b, active_idx) =
                        if let Some(&existing) = self.video_buf_ids.get(&vsid) {
                            existing
                        } else {
                            let a = self.alloc_id();
                            let b = self.alloc_id();
                            let init = (a, b, 0);
                            self.video_buf_ids.insert(vsid, init);
                            init
                        };
                    let cur_id = if active_idx == 0 { id_a } else { id_b };
                    if had_buf && self.transmitted.get(&vid_key) == Some(&frame_hash) {
                        let dims = self
                            .transmitted_dims
                            .get(&cur_id)
                            .copied()
                            .unwrap_or((0, 0));
                        (cur_id, dims)
                    } else {
                        let Some((png, dims)) =
                            self.load_cached_png_payload(&frame_key, &path, max_vbytes, v_edge)
                        else {
                            continue;
                        };
                        let (next_idx, next_id) = if !had_buf {
                            (active_idx, cur_id)
                        } else {
                            let ni = 1 - active_idx;
                            (ni, if ni == 0 { id_a } else { id_b })
                        };
                        transmit_seq.push_str(&encode_kitty_transmit(next_id, &png));
                        if had_buf && next_id != cur_id {
                            delete_seq.push_str(&encode_kitty_delete_image_and_free(cur_id));
                            self.transmitted_dims.remove(&cur_id);
                        }
                        self.video_buf_ids.insert(vsid, (id_a, id_b, next_idx));
                        self.transmitted.insert(vid_key, frame_hash);
                        self.transmitted_dims.insert(next_id, dims);
                        slot_frame_swapped = true;
                        (next_id, dims)
                    }
                } else {
                    let (max_ibytes, max_iedge) = if slot.allow_when_overlay {
                        (16 * 1024 * 1024, 8192)
                    } else {
                        (
                            self.max_image_bytes,
                            crate::state::settings::clamp_media_max_edge_px(self.max_image_edge_px),
                        )
                    };
                    let key = format!("{}:{max_ibytes}:{max_iedge}", file_stamp(&path));
                    active_keys.insert(key.clone());
                    if let Some(&id) = self.transmitted.get(&key) {
                        let dims = self.transmitted_dims.get(&id).copied().unwrap_or((0, 0));
                        (id, dims)
                    } else {
                        let Some((png, dims)) =
                            self.load_cached_png_payload(&key, &path, max_ibytes, max_iedge)
                        else {
                            continue;
                        };
                        let id = self.alloc_id();
                        transmit_seq.push_str(&encode_kitty_transmit(id, &png));
                        self.transmitted.insert(key, id);
                        self.transmitted_dims.insert(id, dims);
                        newly_transmitted = true;
                        (id, dims)
                    }
                }
            };

            let occ = per_image_occ.entry(image_id).or_insert(0);
            *occ += 1;
            let placement_id = *occ;
            let crop = compute_slot_crop(slot, png_w, png_h);
            let spec = PlacementSpec {
                screen_row: slot.screen_row,
                screen_col: slot.screen_col,
                cols: slot.cols,
                rows: slot.rows,
                crop,
                redraw_tag: slot.redraw_tag,
            };
            next_active_ids.insert(image_id);
            next_placements.insert((image_id, placement_id), spec);

            let needs_place = newly_transmitted
                || slot_frame_swapped
                || self.force_place
                || self.active_placements.get(&(image_id, placement_id)) != Some(&spec);
            if needs_place {
                place_seq.push_str(&encode_kitty_place_cropped(
                    image_id,
                    placement_id,
                    slot.screen_row + 1,
                    slot.screen_col + 1,
                    (slot.cols > 0).then_some(slot.cols),
                    slot.rows,
                    crop,
                ));
            }
        }

        // Release textures that scrolled completely off-screen (`d=I`) and forget their upload IDs
        // (keeping compressed PNG bytes warm in `png_ram_cache`) so returning to them on Desktop
        // or Herdr Mobile always re-transmits cleanly without ever sending global `d=a`.
        let stale_keys: Vec<String> = self
            .transmitted
            .keys()
            .filter(|k| !k.starts_with("vid:") && !active_keys.contains(*k))
            .cloned()
            .collect();
        for key in stale_keys {
            if let Some(id) = self.transmitted.remove(&key) {
                self.transmitted_dims.remove(&id);
                if !next_active_ids.contains(&id) {
                    delete_seq.push_str(&encode_kitty_delete_image_and_free(id));
                }
            }
        }

        let stale_videos: Vec<u32> = self
            .video_buf_ids
            .keys()
            .filter(|vsid| !active_video_sids.contains(vsid))
            .copied()
            .collect();
        for vsid in stale_videos {
            if let Some((id_a, id_b, _)) = self.video_buf_ids.remove(&vsid) {
                self.transmitted.remove(&format!("vid:{vsid}"));
                for id in [id_a, id_b] {
                    self.transmitted_dims.remove(&id);
                    if !next_active_ids.contains(&id) {
                        delete_seq.push_str(&encode_kitty_delete_image_and_free(id));
                    }
                }
            }
        }

        // If a duplicate placement of a still-visible image disappeared, delete just that placement.
        for &(old_id, old_pid) in self.active_placements.keys() {
            if next_active_ids.contains(&old_id)
                && !next_placements.contains_key(&(old_id, old_pid))
            {
                delete_seq.push_str(&encode_kitty_delete_placement(old_id, old_pid));
            }
        }

        if transmit_seq.is_empty() && place_seq.is_empty() && delete_seq.is_empty() {
            self.active_placements = next_placements;
            self.force_place = false;
            return;
        }

        // Stream large `a=t` base64 payloads outside `?2026h` so terminal sync buffers never overflow,
        // then atomically apply `a=p` placements and `a=d` deletes inside `?2026h..l` for zero flicker.
        if !transmit_seq.is_empty() {
            let _ = out.write_all(transmit_seq.as_bytes());
        }
        if !place_seq.is_empty() || !delete_seq.is_empty() {
            let _ = out.write_all(b"\x1b[?2026h\x1b7");
            if !place_seq.is_empty() {
                let _ = out.write_all(place_seq.as_bytes());
            }
            if !delete_seq.is_empty() {
                let _ = out.write_all(delete_seq.as_bytes());
            }
            let _ = out.write_all(b"\x1b8\x1b[?2026l");
        }
        let _ = out.flush();
        self.active_placements = next_placements;
        self.force_place = false;
    }
}

fn slot_frame_hash(s: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for b in s.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    h
}

fn render_mermaid_via_node(source: &str) -> Option<MermaidDiagram> {
    let bridge_dir = crate::bridge::client::bridge_dir()?;
    let entry = bridge_dir.join("node_modules/lovely-mermaid/dist/index.js");
    let entry_str = entry.to_string_lossy().to_string();
    let script = r#"
import { pathToFileURL } from "node:url";
const [entry, srcB64] = process.argv.slice(1);
const rawSrc = Buffer.from(srcB64, "base64").toString("utf8");
const src = rawSrc.replace(/"([^"\n]*)"/g, (m) => m.replace(/(^|[^\\])((?:\\\\)*)\\n/g, "$1$2<br/>"));
const mod = await import(pathToFileURL(entry).href);
const art = mod.render(src);
if (!art || !Array.isArray(art.plain) || art.plain.length === 0) process.exit(2);
const styled = Array.isArray(art.styled)
  ? art.styled.map((row) =>
      row.map((span) => {
        const cls = typeof mod.resolveClassStyle === "function" ? mod.resolveClassStyle(span.classes, art.classDefs) : null;
        const out = { text: span.text, role: span.role };
        if (cls?.stroke) out.stroke = cls.stroke;
        if (cls?.color) out.color = cls.color;
        if (cls?.fill) out.fill = cls.fill;
        if (cls?.bold) out.bold = true;
        return out;
      }),
    )
  : [];
const kind = typeof mod.diagramKind === "function" ? (mod.diagramKind(src) ?? undefined) : undefined;
process.stdout.write(JSON.stringify({ plain: art.plain, styled, kind }));
"#;
    let node_bin = crate::bridge::client::resolve_node_in_dir(Some(&bridge_dir))
        .unwrap_or_else(|_| PathBuf::from("node"));
    let mut cmd = Command::new(&node_bin);
    cmd.current_dir(&bridge_dir).args([
        "--input-type=module",
        "-e",
        script,
        &entry_str,
        &B64.encode(source.as_bytes()),
    ]);
    let out = run_command_with_timeout(cmd, std::time::Duration::from_secs(15)).ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice::<MermaidDiagram>(&out.stdout).ok()
}

fn parse_ffprobe_rate(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if let Some((num_s, den_s)) = trimmed.split_once('/') {
        let num = num_s.parse::<f32>().ok()?;
        let den = den_s.parse::<f32>().ok()?;
        if den > 0.0 && num > 0.0 {
            return Some(num / den);
        }
        return None;
    }
    trimmed.parse::<f32>().ok().filter(|&v| v > 0.0)
}

fn ffprobe_duration_size_fps(path: &str) -> (u32, u32, f32, f32) {
    let file_uri = ffmpeg_file_input(path);
    let mut cmd = Command::new("ffprobe");
    cmd.args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file,pipe",
        "-print_format",
        "json",
        "-show_streams",
        "-show_format",
        "-i",
        &file_uri,
    ]);
    let Ok(out) = run_command_with_timeout(cmd, std::time::Duration::from_secs(15)) else {
        return (0, 0, 0.0, 24.0);
    };
    if !out.status.success() {
        return (0, 0, 0.0, 24.0);
    }
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&out.stdout) else {
        return (0, 0, 0.0, 24.0);
    };
    let mut w = 0u32;
    let mut h = 0u32;
    let mut fps = 24.0f32;
    if let Some(streams) = val.get("streams").and_then(|s| s.as_array()) {
        for st in streams {
            if st.get("codec_type").and_then(|v| v.as_str()) == Some("video") {
                w = st.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                h = st.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let parsed = st
                    .get("avg_frame_rate")
                    .and_then(|v| v.as_str())
                    .and_then(parse_ffprobe_rate)
                    .or_else(|| {
                        st.get("r_frame_rate")
                            .and_then(|v| v.as_str())
                            .and_then(parse_ffprobe_rate)
                    });
                if let Some(r) = parsed {
                    fps = r.clamp(1.0, 60.0);
                }
                break;
            }
        }
    }
    let dur = val
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_str())
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(0.0);
    (w, h, dur, fps)
}

/// Makes a file or folder of the cache, unless it is there. It appears under its name only when it
/// is complete, so work that was interrupted is done again.
fn make_cached(
    target: &Path,
    make: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if target.exists() {
        return Ok(());
    }
    // The tools go by the extension, so that stays at the end.
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let part = target.with_file_name(format!("part-{}-{seq}-{name}", std::process::id()));
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let made = make(&part).and_then(|()| fs::rename(&part, target).map_err(|e| e.to_string()));
    if made.is_err() {
        let _ = fs::remove_dir_all(&part).or_else(|_| fs::remove_file(&part));
    }
    // Another pane may have made it in the meantime.
    if target.exists() {
        return Ok(());
    }
    made
}

/// Runs a tool that has nothing to say but whether it worked, with a hard timeout.
fn run_quietly(program: &str, args: &[&str]) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    let out =
        run_command_with_timeout(cmd, MEDIA_CMD_TIMEOUT).map_err(|e| format!("{program}: {e}"))?;
    out.status
        .success()
        .then_some(())
        .ok_or_else(|| format!("{program} failed"))
}

fn prepare_direct_media_blocking(path: &str, kind: &str, max_fps: u8) -> Result<u32, String> {
    let root = native_media_root();
    ensure_private_media_dir(&root)?;
    let slots_dir = root.join("slots");
    ensure_private_media_dir(&slots_dir)?;

    let mut hasher = DefaultHasher::new();
    kind.hash(&mut hasher);
    max_fps.hash(&mut hasher);
    file_stamp(Path::new(path)).hash(&mut hasher);
    let digest = format!("{:016x}", hasher.finish());
    // The same preview has the same number in every pane. The bridge uses numbers below 65,000.
    let slot_id = hasher.finish() as u32 | 0x8000_0000;
    let title = Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
        .to_string();

    let meta = match kind {
        "video" | "video_hq" => {
            let is_hq = kind == "video_hq";
            let (vw, vh, dur, src_fps) = ffprobe_duration_size_fps(path);
            let duration = if dur > 0.0 { dur } else { 4.0 };
            let (fps, frames_dir, max_frames) = if is_hq {
                let max_f = 900usize;
                let target_fps = if duration * src_fps <= max_f as f32 {
                    src_fps
                } else {
                    (max_f as f32 / duration.max(1.0)).clamp(1.0, src_fps)
                };
                (
                    target_fps,
                    root.join("frames").join(format!("{digest}-hq")),
                    max_f,
                )
            } else {
                let fps_cap = f32::from(max_fps);
                let preview_fps = (180.0 / duration.max(1.0)).floor().clamp(2.0, fps_cap);
                (
                    preview_fps,
                    root.join("frames").join(format!("{digest}-pal96")),
                    180usize,
                )
            };
            let filter = if is_hq {
                format!("fps={fps:.3}")
            } else {
                format!("fps={fps},scale='min(384,iw)':-2:flags=lanczos,hqdn3d=2:1.5:3:2,split[s0][s1];[s0]palettegen=max_colors=96:stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3")
            };
            let (filter_kind, level) = if is_hq {
                ("-vf", "1")
            } else {
                ("-filter_complex", "9")
            };
            make_cached(&frames_dir, |dir| {
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                let file_uri = ffmpeg_file_input(path);
                run_quietly(
                    "ffmpeg",
                    &[
                        "-y",
                        "-v",
                        "error",
                        "-protocol_whitelist",
                        "file,pipe",
                        "-i",
                        &file_uri,
                        filter_kind,
                        &filter,
                        "-compression_level",
                        level,
                        "-frames:v",
                        &max_frames.to_string(),
                        &dir.join("frame_%04d.png").to_string_lossy(),
                    ],
                )?;
                if list_video_frames(&dir.to_string_lossy()).is_empty() {
                    return Err("no frames extracted".to_string());
                }
                Ok(())
            })?;
            let frames = list_video_frames(&frames_dir.to_string_lossy());
            let first = frames
                .first()
                .ok_or_else(|| "no frames extracted".to_string())?
                .to_string_lossy()
                .to_string();
            let (fw, fh) = image::image_dimensions(&first).unwrap_or((vw.max(640), vh.max(360)));
            let (cols, rows) = fit_image_cells(fw, fh, 64, 16);
            SywSlotMeta {
                slot_id,
                kind: "video".into(),
                cols,
                rows,
                png: Some(first),
                frames_dir: Some(frames_dir.to_string_lossy().to_string()),
                fps: Some(fps),
                duration: Some(duration),
                views: Vec::new(),
                pages: Vec::new(),
                page_idx: None,
                page_count: None,
                text_lines: Vec::new(),
                styled_lines: Vec::new(),
                diagram_kind: None,
                title: Some(title),
                source: Some(path.to_string()),
                before: None,
                orig_width: Some(vw.max(fw)),
                orig_height: Some(vh.max(fh)),
                hq: is_hq,
            }
        }
        "audio" => {
            let (_, _, dur, _) = ffprobe_duration_size_fps(path);
            let wave = root.join("audio").join(format!("{digest}.png"));
            make_cached(&wave, |file| {
                let file_uri = ffmpeg_file_input(path);
                run_quietly(
                    "ffmpeg",
                    &[
                        "-y",
                        "-v",
                        "error",
                        "-protocol_whitelist",
                        "file,pipe",
                        "-i",
                        &file_uri,
                        "-filter_complex",
                        "color=c=#0f172a:s=840x180[bg];[0:a]showwavespic=s=820x156:colors=#38bdf8|#a855f7:split_channels=1[fg];[bg][fg]overlay=10:12",
                        "-frames:v",
                        "1",
                        "-update",
                        "1",
                        &file.to_string_lossy(),
                    ],
                )
            })?;
            let (cols, rows) = fit_image_cells(840, 180, 64, 8);
            SywSlotMeta {
                slot_id,
                kind: "audio".into(),
                cols,
                rows: rows.clamp(5, 9),
                png: Some(wave.to_string_lossy().to_string()),
                frames_dir: None,
                fps: None,
                duration: Some(dur),
                views: Vec::new(),
                pages: Vec::new(),
                page_idx: None,
                page_count: None,
                text_lines: Vec::new(),
                styled_lines: Vec::new(),
                diagram_kind: None,
                title: Some(title),
                source: Some(path.to_string()),
                before: None,
                orig_width: Some(840),
                orig_height: Some(180),
                hq: false,
            }
        }
        "pdf" | "pdf_hq" => {
            let is_hq = kind == "pdf_hq";
            let dpi = if is_hq { "220" } else { "150" };
            let pdf_dir = root.join("pdf").join(if is_hq {
                format!("{digest}-hq")
            } else {
                digest.clone()
            });
            let collect_pages_in = |dir: &Path| -> Vec<PathBuf> {
                let Ok(rd) = fs::read_dir(dir) else {
                    return Vec::new();
                };
                let mut list: Vec<(usize, PathBuf)> = rd
                    .flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        let name = p.file_name()?.to_str()?;
                        let num = name
                            .strip_prefix("page-")?
                            .strip_suffix(".png")?
                            .parse::<usize>()
                            .ok()?;
                        Some((num, p))
                    })
                    .collect();
                list.sort_by_key(|(n, _)| *n);
                list.into_iter().map(|(_, p)| p).collect()
            };
            let safe_pdf_path = if path.starts_with('-') {
                format!("./{path}")
            } else {
                path.to_string()
            };
            make_cached(&pdf_dir, |dir| {
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                let pages = dir.join("page");
                let pages = pages.to_string_lossy();
                run_quietly(
                    "pdftoppm",
                    &["-png", "-r", dpi, "-l", "30", &safe_pdf_path, &pages],
                )?;
                if collect_pages_in(dir).is_empty() {
                    return Err("pdftoppm produced 0 pages".to_string());
                }
                Ok(())
            })?;
            let pages = collect_pages_in(&pdf_dir);
            let first = pages
                .first()
                .ok_or_else(|| "pdftoppm produced 0 pages".to_string())?
                .to_string_lossy()
                .to_string();
            let (pw, ph) = image::image_dimensions(&first).unwrap_or((800, 1000));
            let (cols, rows) = fit_image_cells(pw, ph, 68, 22);
            let page_strs: Vec<String> = pages
                .iter()
                .map(|p| p.to_string_lossy().to_string())
                .collect();
            let page_count = page_strs.len();
            SywSlotMeta {
                slot_id,
                kind: "pdf".into(),
                cols,
                rows,
                png: Some(first),
                frames_dir: None,
                fps: None,
                duration: None,
                views: Vec::new(),
                pages: page_strs,
                page_idx: Some(0),
                page_count: Some(page_count),
                text_lines: Vec::new(),
                styled_lines: Vec::new(),
                diagram_kind: None,
                title: Some(title),
                source: Some(path.to_string()),
                before: None,
                orig_width: Some(pw),
                orig_height: Some(ph),
                hq: is_hq,
            }
        }
        "html" | "html_hq" => {
            let is_hq = kind == "html_hq";
            let win_size = if is_hq { "1440,900" } else { "960,600" };
            let snap = root.join("html").join(if is_hq {
                format!("{digest}-hq.png")
            } else {
                format!("{digest}.png")
            });
            make_cached(&snap, |file| {
                let abs = fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
                let encoded: String = abs
                    .to_string_lossy()
                    .bytes()
                    .flat_map(|b| match b {
                        b'A'..=b'Z'
                        | b'a'..=b'z'
                        | b'0'..=b'9'
                        | b'-'
                        | b'_'
                        | b'.'
                        | b'~'
                        | b'/' => {
                            vec![b as char]
                        }
                        _ => format!("%{b:02X}").chars().collect(),
                    })
                    .collect();
                let url = format!("file://{encoded}");
                let size = format!("--window-size={win_size}");
                let screenshot = format!("--screenshot={}", file.display());
                static CHROME_SEQ: AtomicU64 = AtomicU64::new(0);
                let seq = CHROME_SEQ.fetch_add(1, Ordering::Relaxed);
                let profile_dir = root
                    .join("tmp")
                    .join(format!("chrome-profile-{}-{seq}", std::process::id()));
                let _ = ensure_private_media_dir(&root.join("tmp"));
                let _ = ensure_private_media_dir(&profile_dir);
                let user_data_arg = format!("--user-data-dir={}", profile_dir.display());
                // Always isolate local HTML preview captures from outbound network, localhost SSRF,
                // and the user's real browser profile/cookies/extensions.
                let args = [
                    "--headless=new",
                    "--disable-gpu",
                    "--disable-extensions",
                    "--no-first-run",
                    "--disable-background-networking",
                    "--disable-component-update",
                    "--host-resolver-rules=MAP * ~NOTFOUND",
                    "--proxy-server=http://127.0.0.1:9",
                    "--proxy-bypass-list=<-loopback>",
                    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                    &user_data_arg,
                    &size,
                    &screenshot,
                    &url,
                ];
                let ok = ["chromium", "google-chrome", "chromium-browser"]
                    .iter()
                    .any(|browser| run_quietly(browser, &args).is_ok() && file.is_file());
                let _ = fs::remove_dir_all(&profile_dir);
                ok.then_some(())
                    .ok_or("headless Chromium unavailable (press v for HTML source)".into())
            })?;
            let (hw, hh) = image::image_dimensions(&snap).unwrap_or(if is_hq {
                (1440, 900)
            } else {
                (960, 600)
            });
            let (cols, rows) = fit_image_cells(hw, hh, 72, 22);
            SywSlotMeta {
                slot_id,
                kind: "html".into(),
                cols,
                rows,
                png: Some(snap.to_string_lossy().to_string()),
                frames_dir: None,
                fps: None,
                duration: None,
                views: Vec::new(),
                pages: Vec::new(),
                page_idx: None,
                page_count: None,
                text_lines: Vec::new(),
                styled_lines: Vec::new(),
                diagram_kind: None,
                title: Some(title),
                source: Some(path.to_string()),
                before: None,
                orig_width: Some(hw),
                orig_height: Some(hh),
                hq: is_hq,
            }
        }
        other => return Err(format!("unsupported direct media kind: {other}")),
    };

    let target = native_media_slot_path(slot_id);
    let json = serde_json::to_string_pretty(&meta).map_err(|e| e.to_string())?;
    crate::state::files::write_atomic(&target, json.as_bytes())?;
    Ok(slot_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_detection_disables_kitty_on_xterm_or_opt_out() {
        assert!(!kitty_supported_from_env(
            Some("1"),
            None,
            Some("1"),
            Some("kitty"),
            Some("xterm-kitty")
        ));
        assert!(!kitty_supported_from_env(
            None,
            None,
            None,
            None,
            Some("xterm-256color")
        ));
        assert!(kitty_supported_from_env(
            None,
            None,
            None,
            Some("ghostty"),
            Some("xterm-ghostty")
        ));
        assert!(kitty_supported_from_env(
            None,
            None,
            None,
            Some("herdr-mobile"),
            Some("xterm-256color")
        ));
        assert!(!kitty_supported_from_env(
            Some("1"),
            None,
            None,
            Some("herdr-mobile"),
            Some("xterm-256color")
        ));
        assert!(kitty_supported_from_env(
            None,
            Some("1"),
            None,
            None,
            Some("xterm-256color")
        ));
    }

    #[test]
    fn disabled_manager_emits_zero_kitty_bytes() {
        let mut mgr = KittyMediaManager::new(false);
        assert!(!mgr.enabled);
        mgr.sync_visible_slots(&[], false, (80, 24));
        mgr.clear_all();
    }

    #[test]
    fn transmit_chunks_large_payload_with_apc_framing() {
        let fake_png = vec![42u8; 5000];
        let apc = encode_kitty_transmit(7, &fake_png);
        assert!(apc.starts_with("\x1b_Ga=t,f=100,i=7,q=2,m=1;"));
        assert!(apc.contains("\x1b_Gm=0;"));
        assert!(apc.ends_with("\x1b\\"));
    }

    #[test]
    fn parses_syw_image_video_and_compare_json() {
        let img: SywSlotMeta = serde_json::from_str(
            r#"{"slot_id":1,"kind":"image","cols":40,"rows":12,"png":"/tmp/a.png","title":"Demo"}"#,
        )
        .unwrap();
        assert_eq!(img.kind, "image");
        assert_eq!(img.cols, 40);

        let vid: SywSlotMeta = serde_json::from_str(
            r#"{"slot_id":2,"kind":"video","cols":50,"rows":15,"png":"/tmp/f0.png","frames_dir":"/tmp/frames","fps":12.0,"duration":4.5}"#,
        ).unwrap();
        assert_eq!(vid.kind, "video");
        assert_eq!(vid.fps, Some(12.0));

        let cmp: SywSlotMeta = serde_json::from_str(
            r#"{"slot_id":3,"kind":"compare","cols":60,"rows":16,"png":"/tmp/s.png","views":["/tmp/s.png","/tmp/b.png","/tmp/a.png"]}"#,
        ).unwrap();
        assert_eq!(cmp.views.len(), 3);

        let pdf: SywSlotMeta = serde_json::from_str(
            r#"{"slot_id":4,"kind":"pdf","cols":64,"rows":20,"png":"/tmp/p1.png","pages":["/tmp/p1.png","/tmp/p2.png"],"page_idx":0,"page_count":2,"source":"/tmp/doc.pdf"}"#,
        ).unwrap();
        assert_eq!(pdf.kind, "pdf");
        assert_eq!(pdf.pages.len(), 2);

        let aud: SywSlotMeta = serde_json::from_str(
            r#"{"slot_id":5,"kind":"audio","cols":60,"rows":6,"png":"/tmp/w.png","duration":3.6,"source":"/tmp/a.wav"}"#,
        ).unwrap();
        assert_eq!(aud.kind, "audio");

        let mmd: SywSlotMeta = serde_json::from_str(
            r#"{"slot_id":6,"kind":"mermaid","cols":40,"rows":5,"text_lines":["┌───┐","│ A │","└───┘"]}"#,
        ).unwrap();
        assert_eq!(mmd.text_lines.len(), 3);
        assert!(mmd.styled_lines.is_empty());

        let mmd_styled: SywSlotMeta = serde_json::from_str(
            r#"{"slot_id":7,"kind":"mermaid","cols":40,"rows":5,"diagram_kind":"flowchart","text_lines":["┌───┐","│ A │","└───┘"],"styled_lines":[[{"text":"┌───┐","role":"border"}],[{"text":"│","role":"border"},{"text":" A ","role":"text"},{"text":"│","role":"border"}],[{"text":"└───┘","role":"border"}]]}"#,
        ).unwrap();
        assert_eq!(mmd_styled.diagram_kind.as_deref(), Some("flowchart"));
        assert_eq!(mmd_styled.styled_lines.len(), 3);

        let mut mgr = KittyMediaManager::new(true);
        mgr.syw_cache.insert(4, pdf);
        assert_eq!(mgr.current_pdf_page(4), (0, 2));
        mgr.pdf_step(4, 1);
        assert_eq!(mgr.current_pdf_page(4), (1, 2));
        mgr.pdf_step(4, 5);
        assert_eq!(mgr.current_pdf_page(4), (1, 2));
        mgr.pdf_step(4, -2);
        assert_eq!(mgr.current_pdf_page(4), (0, 2));

        mgr.syw_cache.insert(5, aud);
        mgr.seek_audio(5, 1.5);
        assert!((mgr.audios.get(&5).unwrap().current_secs() - 1.5).abs() < 0.01);
        mgr.seek_audio(5, 10.0);
        assert!((mgr.audios.get(&5).unwrap().current_secs() - 3.6).abs() < 0.01);
        assert!(!mgr.audios.get(&5).unwrap().repeat);
        mgr.toggle_repeat(5);
        assert!(mgr.audios.get(&5).unwrap().repeat);

        // Video defaults to muted=true, repeat=false; toggles update cleanly.
        mgr.syw_cache.insert(2, vid);
        mgr.seek_video(2, 0.5);
        assert!(mgr.videos.get(&2).unwrap().muted);
        assert!(!mgr.videos.get(&2).unwrap().repeat);
        mgr.toggle_video_mute(2);
        assert!(!mgr.videos.get(&2).unwrap().muted);
        mgr.toggle_repeat(2);
        assert!(mgr.videos.get(&2).unwrap().repeat);

        // Dynamic viewport scaling shrinks proportionally on narrow mobile viewports.
        let (desk_c, desk_r) = mgr.dynamic_slot_cells(2, 100, 22);
        let (mob_c, mob_r) = mgr.dynamic_slot_cells(2, 36, 12);
        assert!(mob_c <= 36 && mob_r <= 12);
        assert!(mob_c < desk_c || mob_r < desk_r);
    }

    #[test]
    fn delete_all_and_free_uses_uppercase_a_and_missing_syw_is_not_cached() {
        assert_eq!(
            encode_kitty_delete_all_and_free(),
            "\x1b_Ga=d,d=A,q=2\x1b\\"
        );
        let mut mgr = KittyMediaManager::new(true);
        assert!(mgr.cached_syw(u32::MAX - 1).is_none());
        assert!(!mgr.syw_cache.contains_key(&(u32::MAX - 1)));
    }

    #[test]
    fn embedded_harness_icons_are_valid_pngs_and_aspect_preserving_place_omits_cols() {
        for harness in [
            "antigravity",
            "claude",
            "codex",
            "cursor",
            "pi",
            "opencode",
            "kiro",
            "muse",
            "fx",
            "acp",
        ] {
            for is_light in [false, true] {
                let (key, png) =
                    harness_icon_png(harness, is_light).expect("embedded harness icon");
                assert!(!key.is_empty());
                assert!(
                    png.starts_with(b"\x89PNG\r\n\x1a\n"),
                    "{key} is not a valid PNG"
                );
            }
        }
        let place_auto_w = encode_kitty_place_cropped(4, 1, 24, 2, None, 1, KittyCrop::default());
        assert_eq!(
            place_auto_w,
            "\x1b[24;2H\x1b_Ga=p,i=4,p=1,r=1,C=1,q=2\x1b\\"
        );

        // 2-row vertically centered padding doubles height with transparent top/bottom margins.
        let (_, agy_png) = harness_icon_png("antigravity", false).unwrap();
        let padded = pad_png_centered_2row(agy_png).expect("padded 2-row PNG");
        let img = image::load_from_memory(&padded).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (64, 128));
        assert_eq!(
            img.get_pixel(32, 0)[3],
            0,
            "top padding row must be transparent"
        );
        assert_eq!(
            img.get_pixel(32, 127)[3],
            0,
            "bottom padding row must be transparent"
        );
        assert!(
            (32..96).any(|y| (0..64).any(|x| img.get_pixel(x, y)[3] > 0)),
            "centered icon band must contain opaque icon pixels"
        );
    }

    #[test]
    fn partial_scroll_crops_without_global_delete_and_offscreen_reentry_reuploads_from_ram() {
        let mut mgr = KittyMediaManager::new(true);
        let (key, png) = harness_icon_png("antigravity", false).unwrap();
        let make_slot = |screen_row: u16, rows: u16, crop_top_rows: u16| VisibleMediaSlot {
            screen_row,
            screen_col: 2,
            cols: 32,
            rows,
            total_cols: 32,
            total_rows: 16,
            crop_top_rows,
            kind: VisibleMediaKind::InlinePng {
                key,
                png,
                centered_2row: false,
            },
            allow_when_overlay: false,
            redraw_tag: 0,
        };

        let t0 = Instant::now();
        // 1. Initial full-view render uploads `a=t` and places `a=p` with no crop.
        let mut buf = Vec::new();
        mgr.sync_visible_slots_with_writer(&mut buf, &[make_slot(5, 16, 0)], false, (100, 40), t0);
        let s1 = String::from_utf8(buf).unwrap();
        assert!(
            s1.contains("\x1b_Ga=t,f=100,i=1,"),
            "initial frame must upload texture: {s1}"
        );
        assert!(
            s1.contains("\x1b[6;3H\x1b_Ga=p,i=1,p=1,c=32,r=16,C=1,q=2\x1b\\"),
            "initial place: {s1}"
        );
        assert!(!s1.contains("d=a"), "must never emit global d=a: {s1}");

        // 2. Scroll top 4 rows off-screen (12 of 16 rows visible): updates `a=p` with `y=16,h=48`
        //    on the 64x64 texture, with ZERO `a=t` re-upload and ZERO `a=d` delete!
        let mut buf2 = Vec::new();
        mgr.sync_visible_slots_with_writer(&mut buf2, &[make_slot(1, 12, 4)], false, (100, 40), t0);
        let s2 = String::from_utf8(buf2).unwrap();
        assert!(
            !s2.contains("a=t,"),
            "scrolling in-view must not re-upload base64: {s2}"
        );
        assert!(
            !s2.contains("a=d,"),
            "scrolling in-view must not delete texture: {s2}"
        );
        assert!(
            s2.contains("\x1b[2;3H\x1b_Ga=p,i=1,p=1,c=32,r=12,C=1,q=2,y=16,h=48\x1b\\"),
            "expected pixel-cropped placement: {s2}"
        );

        // 3. Even 1 single visible row stays rendered (`y=60,h=4`) instead of hiding prematurely.
        let mut buf3 = Vec::new();
        mgr.sync_visible_slots_with_writer(&mut buf3, &[make_slot(1, 1, 15)], false, (100, 40), t0);
        let s3 = String::from_utf8(buf3).unwrap();
        assert!(
            s3.contains("\x1b[2;3H\x1b_Ga=p,i=1,p=1,c=32,r=1,C=1,q=2,y=60,h=4\x1b\\"),
            "expected 1-row cropped slice: {s3}"
        );

        // 4. Completely off-screen frees terminal/mobile VRAM (`d=I,i=1`) and forgets upload ID;
        //    scrolling back into view re-transmits `a=t` from `png_ram_cache` so mobile never sees a missing ID.
        let mut buf4 = Vec::new();
        mgr.sync_visible_slots_with_writer(&mut buf4, &[], false, (100, 40), t0);
        let s4 = String::from_utf8(buf4).unwrap();
        assert!(
            s4.contains("\x1b_Ga=d,d=I,i=1,q=2\x1b\\"),
            "off-screen must free VRAM: {s4}"
        );

        let mut buf5 = Vec::new();
        mgr.sync_visible_slots_with_writer(&mut buf5, &[make_slot(8, 16, 0)], false, (100, 40), t0);
        let s5 = String::from_utf8(buf5).unwrap();
        assert!(
            s5.contains("\x1b_Ga=t,f=100,i=2,"),
            "re-entry must re-upload fresh ID for mobile consistency: {s5}"
        );
        assert!(
            s5.contains("\x1b[9;3H\x1b_Ga=p,i=2,p=1,c=32,r=16,C=1,q=2\x1b\\"),
            "re-entry place: {s5}"
        );
    }

    #[test]
    fn width_resize_immediately_replaces_after_clear_and_debounces_zero_flash_mobile_resync() {
        let mut mgr = KittyMediaManager::new(true);
        mgr.resync_delay_ms = 180;
        let (key, png) = harness_icon_png("antigravity", false).unwrap();
        // Footer harness logo stays at exact same (row=49, col=1) across a width-only resize!
        let footer_logo = VisibleMediaSlot {
            screen_row: 49,
            screen_col: 1,
            cols: 2,
            rows: 1,
            total_cols: 2,
            total_rows: 1,
            crop_top_rows: 0,
            kind: VisibleMediaKind::InlinePng {
                key,
                png,
                centered_2row: false,
            },
            allow_when_overlay: true,
            redraw_tag: 7,
        };

        let t0 = Instant::now();
        let mut out0 = Vec::new();
        mgr.sync_visible_slots_with_writer(
            &mut out0,
            std::slice::from_ref(&footer_logo),
            false,
            (160, 50),
            t0,
        );
        let s0 = String::from_utf8(out0).unwrap();
        assert!(s0.contains("a=t,f=100,i=1,"));
        assert!(s0.contains("\x1b[50;2H\x1b_Ga=p,i=1,p=1,c=2,r=1,C=1,q=2\x1b\\"));

        // Width-only resize `(160, 50) -> (120, 50)` (Ratatui `autoresize` emits `\x1b[2J`):
        // Frame at `t0 + 20ms` MUST immediately re-emit `a=p` (even though row/col didn't change!)
        // WITHOUT flooding `a=t` base64 during the drag.
        let t1 = t0 + std::time::Duration::from_millis(20);
        let mut out1 = Vec::new();
        mgr.sync_visible_slots_with_writer(
            &mut out1,
            std::slice::from_ref(&footer_logo),
            false,
            (120, 50),
            t1,
        );
        let s1 = String::from_utf8(out1).unwrap();
        assert!(
            !s1.contains("a=t,"),
            "drag resize must debounce base64 upload: {s1}"
        );
        assert!(
            s1.contains("\x1b[50;2H\x1b_Ga=p,i=1,p=1,c=2,r=1,C=1,q=2\x1b\\"),
            "must immediately re-place footer logo after resize clear: {s1}"
        );
        assert!(mgr.has_pending_resync());

        // Settled frame at `t1 + 190ms`: streams fresh `a=t` (`i=2`) outside `?2026h` for newly
        // attached Herdr Mobile / SSH clients, then atomically places `i=2` and frees `i=1` inside `?2026h..l`.
        let t2 = t1 + std::time::Duration::from_millis(190);
        let mut out2 = Vec::new();
        mgr.sync_visible_slots_with_writer(&mut out2, &[footer_logo], false, (120, 50), t2);
        let s2 = String::from_utf8(out2).unwrap();
        assert!(!mgr.has_pending_resync());
        let tx_pos = s2
            .find("a=t,f=100,i=2,")
            .expect("settled resync must upload new texture ID");
        let sync_pos = s2.find("\x1b[?2026h").expect("synchronized swap block");
        let place_pos = s2
            .find("a=p,i=2,p=1,c=2,r=1,")
            .expect("place new texture ID");
        let free_pos = s2.find("a=d,d=I,i=1,q=2").expect("free retired texture ID");
        assert!(
            tx_pos < sync_pos && sync_pos < place_pos && place_pos < free_pos,
            "must upload new texture before sync swap and free old texture after placing new: {s2}"
        );
    }

    #[test]
    fn high_res_photo_keeps_retina_resolution_within_png_budget() {
        let dir = std::env::temp_dir().join(format!("eixo_hires_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let jpg_path = dir.join("retina_sample.jpg");
        let mut img = image::RgbImage::new(864, 1152);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let r = ((x * 3 + y * 5) % 256) as u8;
            let g = ((x * 7 + y * 2) % 256) as u8;
            let b = ((x ^ y) % 256) as u8;
            *px = image::Rgb([r, g, b]);
        }
        img.save_with_format(&jpg_path, image::ImageFormat::Jpeg)
            .expect("write test jpeg");

        let max_bytes = crate::state::settings::DEFAULT_MEDIA_MAX_PNG_KB * 1024;
        let max_edge = crate::state::settings::DEFAULT_MEDIA_MAX_EDGE_PX;
        let png = convert_to_png(&jpg_path, max_bytes, max_edge).expect("transcode high-res jpeg");
        let (pw, ph) = png_dimensions_from_bytes(&png).expect("valid png dims");
        assert!(
            pw >= 640 && ph >= 850,
            "expected Retina-grade resolution for mobile high-DPI cells, got {pw}x{ph} ({} bytes)",
            png.len()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn modal_media_scales_to_fill_viewport_and_parses_native_video_fps() {
        // Inline sizing caps scale at 1.0, while modal sizing scales up to fill available box.
        let (inline_c, inline_r) = fit_image_cells(384, 216, 120, 40);
        let (modal_c, modal_r) = fit_modal_media_cells(384, 216, 120, 40);
        assert!(
            modal_c > inline_c || modal_r > inline_r,
            "expected modal sizing ({modal_c}x{modal_r}) to exceed capped inline sizing ({inline_c}x{inline_r})"
        );
        assert!(modal_c <= 120 && modal_r <= 40);

        // Native ffprobe rate strings parse accurately.
        assert!((parse_ffprobe_rate("24/1").unwrap() - 24.0).abs() < 0.01);
        assert!((parse_ffprobe_rate("30000/1001").unwrap() - 29.97).abs() < 0.05);
        assert!((parse_ffprobe_rate("60").unwrap() - 60.0).abs() < 0.01);
        assert_eq!(parse_ffprobe_rate("0/0"), None);

        // HQ video advances at full native FPS (not capped to 6 FPS preview cap).
        let mut mgr = KittyMediaManager::new(false);
        mgr.videos.insert(
            777,
            SywVideoState {
                playing: true,
                muted: true,
                repeat: false,
                frame_idx: 0,
                frames: (0..60)
                    .map(|i| PathBuf::from(format!("/tmp/f_{i}.png")))
                    .collect(),
                fps: 30.0,
                full_res: true,
                last_tick: Instant::now() - std::time::Duration::from_millis(100),
                source: None,
                audio_child: None,
            },
        );
        assert!(mgr.has_playing_hq_video());
        assert!(mgr.tick_videos());
        assert!(
            mgr.videos[&777].frame_idx >= 2,
            "30fps HQ video after 100ms should advance ~3 frames, got {}",
            mgr.videos[&777].frame_idx
        );
    }

    #[test]
    fn a_video_out_of_sight_stops_and_old_ones_are_forgotten() {
        let slot = |slot_id: u32, allow_when_overlay: bool| VisibleMediaSlot {
            screen_row: 1,
            screen_col: 1,
            cols: 20,
            rows: 8,
            total_cols: 20,
            total_rows: 8,
            crop_top_rows: 0,
            kind: VisibleMediaKind::Syw { slot_id },
            allow_when_overlay,
            redraw_tag: 0,
        };
        let video = |full_res: bool| SywVideoState {
            playing: true,
            muted: true,
            repeat: true,
            frame_idx: 3,
            frames: vec![PathBuf::from("/tmp/f.png"); 9],
            fps: 6.0,
            full_res,
            last_tick: Instant::now(),
            source: None,
            audio_child: None,
        };
        let mut mgr = KittyMediaManager::new(true);
        mgr.videos.insert(1, video(false));
        mgr.videos.insert(2, video(true));
        mgr.pause_hidden_videos(&[slot(1, false), slot(2, true)], false);
        assert!(mgr.videos[&1].playing && mgr.videos[&2].playing);
        // The viewer covers the timeline.
        mgr.pause_hidden_videos(&[slot(1, false), slot(2, true)], true);
        assert!(!mgr.videos[&1].playing && mgr.videos[&2].playing);
        // It is closed.
        mgr.pause_hidden_videos(&[slot(1, false)], false);
        assert!(!mgr.has_active_media());
        assert_eq!(mgr.videos[&2].frame_idx, 3);

        (3..40).for_each(|id| drop(mgr.videos.insert(id, video(false))));
        mgr.pause_hidden_videos(&[slot(1, false)], false);
        assert_eq!(mgr.videos.keys().collect::<Vec<_>>(), [&1]);

        let mut mgr = KittyMediaManager::new(false);
        mgr.videos.insert(1, video(false));
        mgr.videos.insert(2, video(true));
        mgr.pause_hidden_videos(&[], false);
        assert!(mgr.videos[&1].playing && !mgr.videos[&2].playing);
    }

    #[test]
    fn a_preview_keeps_pace_with_its_sound() {
        let mut mgr = KittyMediaManager::new(true);
        mgr.max_video_fps = 12;
        let start = Instant::now();
        mgr.videos.insert(
            1,
            SywVideoState {
                playing: true,
                muted: true,
                repeat: false,
                frame_idx: 0,
                frames: vec![PathBuf::from("/tmp/f.png"); 90],
                fps: 12.0,
                full_res: false,
                last_tick: start,
                source: None,
                audio_child: None,
            },
        );
        // The UI looks every 60 ms, and a frame is due every 83.
        while start.elapsed().as_millis() < 660 {
            std::thread::sleep(std::time::Duration::from_millis(60));
            mgr.tick_videos();
        }
        let shown = mgr.videos[&1].current_secs();
        assert!(shown > 0.55, "{shown}");
    }

    fn wait_for_job(mgr: &mut KittyMediaManager) {
        let deadline = Instant::now() + std::time::Duration::from_secs(30);
        // As the UI does: it looks again only while there is something to wait for.
        while mgr.has_active_media() {
            if mgr.tick_media() {
                return;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("nothing told that the picture is ready");
    }

    #[test]
    fn a_large_photo_is_converted_without_holding_up_the_screen() {
        let dir = std::env::temp_dir().join(format!("eixo_photo_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("photo.jpg");
        let save = |w: u32, h: u32| image::RgbImage::new(w, h).save(&path).unwrap();
        save(300, 200);
        let slot = VisibleMediaSlot {
            screen_row: 1,
            screen_col: 1,
            cols: 20,
            rows: 8,
            total_cols: 20,
            total_rows: 8,
            crop_top_rows: 0,
            kind: VisibleMediaKind::ImageFile {
                path: path.to_string_lossy().to_string(),
            },
            allow_when_overlay: false,
            redraw_tag: 0,
        };
        let mut mgr = KittyMediaManager::new(true);
        let draw = |mgr: &mut KittyMediaManager| {
            let mut out = Vec::new();
            let slots = std::slice::from_ref(&slot);
            mgr.sync_visible_slots_with_writer(&mut out, slots, false, (80, 24), Instant::now());
            String::from_utf8(out).unwrap()
        };
        assert!(!draw(&mut mgr).contains("a=t"));
        assert!(mgr.has_active_media());
        wait_for_job(&mut mgr);
        assert!(draw(&mut mgr).contains("a=t"));
        assert!(!mgr.has_active_media());

        // The same path with another picture in it.
        let path_str = path.to_string_lossy();
        assert_eq!(mgr.cached_dimensions(&path_str), Some((300, 200)));
        save(500, 100);
        assert_eq!(mgr.cached_dimensions(&path_str), Some((500, 100)));
        assert!(!draw(&mut mgr).contains("a=t"));
        wait_for_job(&mut mgr);
        assert!(draw(&mut mgr).contains("a=t"));

        // Not a picture: tried once, not on every frame.
        fs::write(&path, "text").unwrap();
        draw(&mut mgr);
        wait_for_job(&mut mgr);
        draw(&mut mgr);
        assert!(!mgr.has_active_media());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_preview_that_was_interrupted_is_made_again() {
        let dir = std::env::temp_dir().join(format!("eixo_cached_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let target = dir.join("frames/abc");
        let frame = |dir: &Path, n: u32| {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join(format!("frame_{n:04}.png")), "x").unwrap();
        };
        let failed = make_cached(&target, |part| {
            assert!(!target.exists());
            frame(part, 1);
            Err("killed".into())
        });
        assert_eq!(failed, Err("killed".into()));
        assert_eq!(fs::read_dir(dir.join("frames")).unwrap().count(), 0);
        make_cached(&target, |part| {
            frame(part, 1);
            frame(part, 2);
            Ok(())
        })
        .unwrap();
        assert_eq!(list_video_frames(&target.to_string_lossy()).len(), 2);
        make_cached(&target, |_| panic!("it is there")).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_preview_appears_when_its_file_does_and_has_one_number_in_every_pane() {
        let path = std::env::temp_dir().join(format!("eixo_page_{}.xyz", std::process::id()));
        let _ = fs::remove_file(&path);
        let path_str = path.to_string_lossy();
        let mut mgr = KittyMediaManager::new(true);
        let status =
            |mgr: &mut KittyMediaManager| match mgr.ensure_direct_media_slot(&path_str, "x") {
                DirectMediaStatus::Failed(e) => e,
                other => format!("{other:?}"),
            };
        assert!(status(&mut mgr).contains("file not found"));
        fs::write(&path, "x").unwrap();
        assert_eq!(status(&mut mgr), "Loading");
        wait_for_job(&mut mgr);
        assert!(status(&mut mgr).contains("unsupported"));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn mermaid_node_render_preserves_styled_spans_and_colors_subgraphs_distinctly() {
        let Some(diagram) = render_mermaid_via_node(
            "flowchart TD\n\
             subgraph API[\"REST API\"]\n\
               A[\"GET /v1\"]\n\
               B[\"POST /v1\"]\n\
             end\n\
             subgraph Eval[\"1. Evaluation\"]\n\
               C{\"isBatteryOnly?\"}\n\
               subgraph SubA[\"Battery Path\"]\n\
                 D[\"Backup Only\"]\n\
               end\n\
               subgraph SubB[\"Standard Path\"]\n\
                 E[\"Active DB\"]\n\
               end\n\
               C -->|Yes| D\n\
               C -->|No| E\n\
             end\n\
             A --> C\n\
             B --> C\n",
        ) else {
            // Skip gracefully if node or lovely-mermaid is unavailable in the test environment.
            return;
        };
        assert_eq!(diagram.kind.as_deref(), Some("flowchart"));
        assert!(!diagram.styled.is_empty());

        let theme = crate::ui::theme::Theme::terminal_ansi();
        let rows = crate::ui::mermaid::style_mermaid_lines(&diagram, &theme);
        let find_fg = |needle: &str| {
            rows.iter()
                .flat_map(|r| r.iter())
                .find(|s| s.content.contains(needle))
                .and_then(|s| s.style.fg)
        };
        let api_fg = find_fg("REST API");
        let eval_fg = find_fg("1. Evaluation");
        let sub_a_fg = find_fg("Battery Path");
        let sub_b_fg = find_fg("Standard Path");
        assert!(api_fg.is_some());
        assert!(eval_fg.is_some());
        assert_ne!(api_fg, eval_fg);
        assert_ne!(eval_fg, sub_a_fg);
        assert_ne!(sub_a_fg, sub_b_fg);
        assert_eq!(find_fg("GET /v1"), Some(theme.fg_bright));
        assert_eq!(find_fg("Yes"), Some(theme.yellow));
        assert_eq!(find_fg("▼"), Some(theme.orange));
    }
}
