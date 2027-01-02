use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::bridge::client::default_data_dir;
use crate::state::app::{AppState, Attachment, AttachmentKind};
use crate::ui::kitty_media::KittyMediaManager;
use crate::ui::overlays::{HitRegion, UiHit};
use crate::ui::text::{has_control_chars, sanitize_terminal_text, truncate_display};
use crate::ui::theme::Theme;
use crate::ui::timeline::{VisibleMediaKind, VisibleMediaSlot};

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::process::CommandExt;

pub const MAX_ATTACHMENTS_PER_MESSAGE: usize = 100;
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_COMPRESSIBLE_SOURCE_IMAGE_BYTES: u64 = 25 * 1024 * 1024;
pub const MAX_COMPRESSED_IMAGE_BYTES: usize = 3_500_000;
pub const MAX_TOTAL_IMAGE_BYTES: u64 = 80 * 1024 * 1024;
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;
pub const PASTED_TEXT_ATTACHMENT_THRESHOLD_BYTES: usize = 32 * 1024;
pub const COLLAPSE_PASTE_MIN_CHARS: usize = 400;

const MAX_IMAGE_DECODE_PIXELS: u64 = 64_000_000;
const PNG_KEEP_MAX_BYTES: usize = 1_200_000;
const JPEG_QUALITY_STEPS: &[u8] = &[90, 82, 74, 65];
const FALLBACK_SCALE_STEPS: &[f64] = &[1.0, 0.75, 0.55];

static ATTACHMENT_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub enum ClipboardPayload {
    Files(Vec<PathBuf>),
    Image { bytes: Vec<u8>, mime: String },
    Text(String),
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

pub fn new_attachment_id() -> String {
    let seq = ATTACHMENT_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("att-{}-{}-{seq}", now_ms(), std::process::id())
}

pub fn attachments_dir() -> Result<PathBuf, String> {
    let dir = default_data_dir().join("runtime/userdata/attachments");
    fs::create_dir_all(&dir).map_err(|e| format!("create attachment dir: {e}"))?;
    #[cfg(unix)]
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    Ok(dir)
}

pub fn sanitize_attachment_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let clean = sanitize_terminal_text(base)
        .replace(['\n', '\t', '\r'], " ")
        .trim()
        .to_string();
    if clean.is_empty() {
        return "attachment".into();
    }
    if clean.len() <= 255 {
        return clean;
    }
    let mut end = 255usize;
    while end > 0 && !clean.is_char_boundary(end) {
        end -= 1;
    }
    let truncated = clean[..end].trim().to_string();
    if truncated.is_empty() {
        "attachment".into()
    } else {
        truncated
    }
}

/// Matches `vendor/t3code/apps/server/src/attachmentStore.ts` `attachmentFileExtension`.
pub fn attachment_file_extension(name: &str) -> String {
    let Some(dot) = name.rfind('.') else {
        return ".bin".into();
    };
    if dot == 0 {
        return ".bin".into();
    }
    let ext = name[dot..].to_ascii_lowercase();
    if ext == ".part"
        || !(2..=11).contains(&ext.len())
        || !ext[1..].bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return ".bin".into();
    }
    ext
}

pub fn infer_image_mime_and_ext(
    name: &str,
    header_bytes: Option<&[u8]>,
) -> Option<(&'static str, &'static str)> {
    if let Some(b) = header_bytes {
        if b.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Some(("image/png", ".png"));
        }
        if b.starts_with(b"\xff\xd8\xff") {
            return Some(("image/jpeg", ".jpg"));
        }
        if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
            return Some(("image/webp", ".webp"));
        }
        if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
            return Some(("image/gif", ".gif"));
        }
    }
    match attachment_file_extension(name).as_str() {
        ".png" => Some(("image/png", ".png")),
        ".jpg" | ".jpeg" => Some(("image/jpeg", ".jpg")),
        ".webp" => Some(("image/webp", ".webp")),
        ".gif" => Some(("image/gif", ".gif")),
        _ => None,
    }
}

pub fn infer_file_mime(name: &str) -> &'static str {
    match attachment_file_extension(name).as_str() {
        ".pdf" => "application/pdf",
        ".md" | ".markdown" => "text/markdown",
        ".txt" | ".log" | ".rs" | ".ts" | ".tsx" | ".js" | ".jsx" | ".py" | ".go" | ".toml"
        | ".yaml" | ".yml" | ".sh" | ".css" | ".sql" | ".c" | ".h" | ".cpp" | ".java" | ".kt" => {
            "text/plain"
        }
        ".json" => "application/json",
        ".csv" => "text/csv",
        ".tsv" => "text/tab-separated-values",
        ".html" | ".htm" => "text/html",
        ".xml" | ".svg" => "application/xml",
        ".zip" => "application/zip",
        ".docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ".xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ".pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ".mp4" => "video/mp4",
        ".webm" => "video/webm",
        ".mov" => "video/quicktime",
        ".mp3" => "audio/mpeg",
        ".wav" => "audio/wav",
        ".ogg" => "audio/ogg",
        ".bmp" => "image/bmp",
        ".avif" => "image/avif",
        _ => "application/octet-stream",
    }
}

pub fn next_pasted_text_name(existing: &[Attachment]) -> String {
    let taken = |cand: &str| existing.iter().any(|a| a.name.eq_ignore_ascii_case(cand));
    if !taken("pasted-text.txt") {
        return "pasted-text.txt".into();
    }
    for n in 2.. {
        let cand = format!("pasted-text-{n}.txt");
        if !taken(&cand) {
            return cand;
        }
    }
    "pasted-text.txt".into()
}

pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub fn check_attachment_limits(
    existing: &[Attachment],
    kind: &AttachmentKind,
    size_bytes: u64,
) -> Result<(), String> {
    if existing.len() >= MAX_ATTACHMENTS_PER_MESSAGE {
        return Err(format!(
            "Up to {MAX_ATTACHMENTS_PER_MESSAGE} attachments per message."
        ));
    }
    if size_bytes == 0 {
        return Err("Cannot attach an empty (0 B) file.".into());
    }
    match kind {
        AttachmentKind::Image => {
            if size_bytes > MAX_IMAGE_BYTES {
                return Err(format!(
                    "Image exceeds {} limit ({}).",
                    format_bytes(MAX_IMAGE_BYTES),
                    format_bytes(size_bytes)
                ));
            }
            let current_img_bytes: u64 = existing
                .iter()
                .filter(|a| a.kind == AttachmentKind::Image)
                .map(|a| a.size_bytes)
                .sum();
            if current_img_bytes.saturating_add(size_bytes) > MAX_TOTAL_IMAGE_BYTES {
                return Err(format!(
                    "Images exceed {} total per message.",
                    format_bytes(MAX_TOTAL_IMAGE_BYTES)
                ));
            }
        }
        AttachmentKind::File => {
            if size_bytes > MAX_FILE_BYTES {
                return Err(format!(
                    "File exceeds {} limit ({}).",
                    format_bytes(MAX_FILE_BYTES),
                    format_bytes(size_bytes)
                ));
            }
        }
    }
    Ok(())
}

fn create_secure_file(path: &Path) -> Result<File, String> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    opts.open(path)
        .map_err(|e| format!("create attachment file {}: {e}", path.display()))
}

struct OptimizedImage {
    bytes: Vec<u8>,
    mime: &'static str,
    ext: &'static str,
    width: u32,
    height: u32,
}

fn image_has_transparency(img: &image::DynamicImage) -> bool {
    if !img.color().has_alpha() {
        return false;
    }
    img.to_rgba8().pixels().any(|p| p.0[3] < 255)
}

fn flatten_to_white_rgb8(img: &image::DynamicImage) -> image::RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = image::RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = px.0[3] as u16;
        let inv = 255u16.saturating_sub(a);
        let r = ((px.0[0] as u16 * a + 255 * inv + 127) / 255) as u8;
        let g = ((px.0[1] as u16 * a + 255 * inv + 127) / 255) as u8;
        let b = ((px.0[2] as u16 * a + 255 * inv + 127) / 255) as u8;
        out.put_pixel(x, y, image::Rgb([r, g, b]));
    }
    out
}

fn encode_png_bytes(img: &image::DynamicImage) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let mut cursor = io::Cursor::new(&mut buf);
    img.write_to(&mut cursor, image::ImageFormat::Png).ok()?;
    Some(buf)
}

fn encode_jpeg_bytes(rgb: &image::RgbImage, quality: u8) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality);
    enc.encode_image(rgb).ok()?;
    Some(buf)
}

fn fit_edge_dims(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let longest = width.max(height);
    if max_edge == 0 || longest <= max_edge {
        return (width.max(1), height.max(1));
    }
    let scale = max_edge as f64 / longest as f64;
    let tw = ((width as f64 * scale).round() as u32).clamp(1, max_edge);
    let th = ((height as f64 * scale).round() as u32).clamp(1, max_edge);
    (tw, th)
}

/// Downscales PNG/JPEG/WebP attachments exceeding `max_edge_px` (when > 0) or `MAX_COMPRESSED_IMAGE_BYTES`.
/// Leaves animated GIFs and already-compact within-bounds images untouched.
fn optimize_image_bytes_if_needed(
    bytes: &[u8],
    mime: &str,
    max_edge_px: u32,
) -> Option<OptimizedImage> {
    if mime.eq_ignore_ascii_case("image/gif") {
        return None;
    }
    let reader = image::ImageReader::new(io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let (orig_w, orig_h) = reader.into_dimensions().ok()?;
    if orig_w == 0 || orig_h == 0 {
        return None;
    }
    let needs_resize = max_edge_px > 0 && orig_w.max(orig_h) > max_edge_px;
    let needs_compress = bytes.len() > MAX_COMPRESSED_IMAGE_BYTES;
    if !needs_resize && !needs_compress {
        return None;
    }
    if (orig_w as u64).saturating_mul(orig_h as u64) > MAX_IMAGE_DECODE_PIXELS {
        return None;
    }

    let decoded = image::ImageReader::new(io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let (base_w, base_h) = fit_edge_dims(orig_w, orig_h, max_edge_px);
    let resized_base = if base_w != orig_w || base_h != orig_h {
        decoded.resize_exact(base_w, base_h, image::imageops::FilterType::Lanczos3)
    } else {
        decoded
    };
    let has_alpha = image_has_transparency(&resized_base);
    let prefer_png = mime.eq_ignore_ascii_case("image/png")
        || (mime.eq_ignore_ascii_case("image/webp") && has_alpha);

    if prefer_png {
        if let Some(png_bytes) = encode_png_bytes(&resized_base) {
            let max_png = if has_alpha {
                MAX_COMPRESSED_IMAGE_BYTES
            } else {
                PNG_KEEP_MAX_BYTES.min(MAX_COMPRESSED_IMAGE_BYTES)
            };
            if png_bytes.len() <= max_png {
                return Some(OptimizedImage {
                    bytes: png_bytes,
                    mime: "image/png",
                    ext: ".png",
                    width: base_w,
                    height: base_h,
                });
            }
        }
    }

    let mut best_fallback: Option<OptimizedImage> = None;
    for &scale in FALLBACK_SCALE_STEPS {
        let tw = ((base_w as f64 * scale).round() as u32).max(1);
        let th = ((base_h as f64 * scale).round() as u32).max(1);
        let scaled = if tw == base_w && th == base_h {
            None
        } else {
            Some(resized_base.resize_exact(tw, th, image::imageops::FilterType::Lanczos3))
        };
        let target_img = scaled.as_ref().unwrap_or(&resized_base);
        let rgb = flatten_to_white_rgb8(target_img);
        for &q in JPEG_QUALITY_STEPS {
            if let Some(jpg_bytes) = encode_jpeg_bytes(&rgb, q) {
                if jpg_bytes.len() <= MAX_COMPRESSED_IMAGE_BYTES {
                    return Some(OptimizedImage {
                        bytes: jpg_bytes,
                        mime: "image/jpeg",
                        ext: ".jpg",
                        width: tw,
                        height: th,
                    });
                }
                best_fallback = Some(OptimizedImage {
                    bytes: jpg_bytes,
                    mime: "image/jpeg",
                    ext: ".jpg",
                    width: tw,
                    height: th,
                });
            }
        }
    }
    best_fallback
}

fn replace_name_extension(name: &str, new_ext: &str) -> String {
    let cur = attachment_file_extension(name);
    if cur.eq_ignore_ascii_case(new_ext) {
        return name.to_string();
    }
    let stem = name
        .rfind('.')
        .filter(|&dot| dot > 0)
        .map(|dot| &name[..dot])
        .unwrap_or(name);
    sanitize_attachment_name(&format!("{stem}{new_ext}"))
}

pub fn attach_local_file_with_max_edge(
    path: &Path,
    existing: &[Attachment],
    max_edge_px: u32,
) -> Result<Attachment, String> {
    let meta = fs::metadata(path).map_err(|e| format!("cannot access {}: {e}", path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!("Not a regular file: {}", path.display()));
    }
    let orig_size_bytes = meta.len();
    let raw_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("attachment");
    let mut name = sanitize_attachment_name(raw_name);

    let mut src = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut header = [0u8; 16];
    let n_hdr = src
        .read(&mut header)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    let (kind, mut mime_type, mut stored_ext) =
        if let Some((mime, ext)) = infer_image_mime_and_ext(&name, Some(&header[..n_hdr])) {
            (AttachmentKind::Image, mime.to_string(), ext.to_string())
        } else {
            (
                AttachmentKind::File,
                infer_file_mime(&name).to_string(),
                attachment_file_extension(&name),
            )
        };

    let dir = attachments_dir()?;
    let id = new_attachment_id();

    if kind == AttachmentKind::Image
        && orig_size_bytes > 0
        && orig_size_bytes <= MAX_COMPRESSIBLE_SOURCE_IMAGE_BYTES
    {
        let mut raw_bytes = Vec::with_capacity(orig_size_bytes as usize);
        raw_bytes.extend_from_slice(&header[..n_hdr]);
        src.read_to_end(&mut raw_bytes)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        let optimized = optimize_image_bytes_if_needed(&raw_bytes, &mime_type, max_edge_px);
        let (final_bytes, dimensions): (&[u8], Option<(u32, u32)>) =
            if let Some(ref opt) = optimized {
                mime_type = opt.mime.to_string();
                stored_ext = opt.ext.to_string();
                name = replace_name_extension(&name, opt.ext);
                (&opt.bytes, Some((opt.width, opt.height)))
            } else {
                (&raw_bytes, None)
            };
        let size_bytes = final_bytes.len() as u64;
        check_attachment_limits(existing, &kind, size_bytes)?;
        let dest = dir.join(format!("{id}{stored_ext}"));
        let mut out = create_secure_file(&dest)?;
        if let Err(e) = out.write_all(final_bytes).and_then(|_| out.flush()) {
            let _ = fs::remove_file(&dest);
            return Err(format!("copy attachment failed: {e}"));
        }
        drop(out);
        let dimensions = dimensions.or_else(|| image::image_dimensions(&dest).ok());
        return Ok(Attachment {
            id,
            kind,
            name,
            mime_type,
            size_bytes,
            stored_path: dest.to_string_lossy().to_string(),
            is_pasted_text: false,
            dimensions,
            line_count: None,
        });
    }

    check_attachment_limits(existing, &kind, orig_size_bytes)?;
    let dest = dir.join(format!("{id}{stored_ext}"));
    let mut out = create_secure_file(&dest)?;
    let write_res = (|| -> io::Result<()> {
        out.write_all(&header[..n_hdr])?;
        io::copy(&mut src, &mut out)?;
        out.flush()
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&dest);
        return Err(format!("copy attachment failed: {e}"));
    }
    drop(out);

    let dimensions = if kind == AttachmentKind::Image {
        image::image_dimensions(&dest).ok()
    } else {
        None
    };

    Ok(Attachment {
        id,
        kind,
        name,
        mime_type,
        size_bytes: orig_size_bytes,
        stored_path: dest.to_string_lossy().to_string(),
        is_pasted_text: false,
        dimensions,
        line_count: None,
    })
}

pub fn attach_clipboard_image_bytes_with_max_edge(
    bytes: &[u8],
    hint_mime: &str,
    existing: &[Attachment],
    max_edge_px: u32,
) -> Result<Attachment, String> {
    let hint_ext = match hint_mime.to_ascii_lowercase().as_str() {
        "image/png" => "clipboard.png",
        "image/jpeg" | "image/jpg" => "clipboard.jpg",
        "image/webp" => "clipboard.webp",
        "image/gif" => "clipboard.gif",
        _ => "",
    };
    let Some((orig_mime, orig_ext)) = infer_image_mime_and_ext(hint_ext, Some(bytes)) else {
        return Err("Unsupported clipboard image format.".into());
    };
    if bytes.len() as u64 > MAX_COMPRESSIBLE_SOURCE_IMAGE_BYTES {
        check_attachment_limits(existing, &AttachmentKind::Image, bytes.len() as u64)?;
    }
    let optimized = optimize_image_bytes_if_needed(bytes, orig_mime, max_edge_px);
    let (final_bytes, mime, ext, opt_dims): (&[u8], &str, &str, Option<(u32, u32)>) =
        if let Some(ref opt) = optimized {
            (&opt.bytes, opt.mime, opt.ext, Some((opt.width, opt.height)))
        } else {
            (bytes, orig_mime, orig_ext, None)
        };
    let size_bytes = final_bytes.len() as u64;
    check_attachment_limits(existing, &AttachmentKind::Image, size_bytes)?;

    let dir = attachments_dir()?;
    let id = new_attachment_id();
    let seq = id.rsplit('-').next().unwrap_or("1").to_string();
    let dest = dir.join(format!("{id}{ext}"));
    let mut out = create_secure_file(&dest)?;
    if let Err(e) = out.write_all(final_bytes).and_then(|_| out.flush()) {
        let _ = fs::remove_file(&dest);
        return Err(format!("save clipboard image: {e}"));
    }
    drop(out);

    let dimensions = opt_dims.or_else(|| image::image_dimensions(&dest).ok());
    let ext_no_dot = ext.trim_start_matches('.');
    Ok(Attachment {
        id,
        kind: AttachmentKind::Image,
        name: format!("clipboard-{seq}.{ext_no_dot}"),
        mime_type: mime.to_string(),
        size_bytes,
        stored_path: dest.to_string_lossy().to_string(),
        is_pasted_text: false,
        dimensions,
        line_count: None,
    })
}

pub fn attach_pasted_text_file(text: &str, existing: &[Attachment]) -> Result<Attachment, String> {
    let bytes = text.as_bytes();
    let size_bytes = bytes.len() as u64;
    check_attachment_limits(existing, &AttachmentKind::File, size_bytes)?;
    let name = next_pasted_text_name(existing);
    let dir = attachments_dir()?;
    let id = new_attachment_id();
    let dest = dir.join(format!("{id}.txt"));
    let mut out = create_secure_file(&dest)?;
    if let Err(e) = out.write_all(bytes).and_then(|_| out.flush()) {
        let _ = fs::remove_file(&dest);
        return Err(format!("save pasted text: {e}"));
    }
    Ok(Attachment {
        id,
        kind: AttachmentKind::File,
        name,
        mime_type: "text/plain".into(),
        size_bytes,
        stored_path: dest.to_string_lossy().to_string(),
        is_pasted_text: true,
        dimensions: None,
        line_count: Some(text.lines().count().max(1)),
    })
}

pub fn cleanup_unsent_attachment(att: &Attachment) {
    let Ok(dir) = attachments_dir() else {
        return;
    };
    let Ok(canon_dir) = fs::canonicalize(&dir) else {
        return;
    };
    let Ok(canon_file) = fs::canonicalize(&att.stored_path) else {
        return;
    };
    if canon_file.parent() == Some(canon_dir.as_path()) {
        let _ = fs::remove_file(canon_file);
    }
}

fn percent_decode_bytes(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let val = u8::from_str_radix(hex, 16).ok()?;
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

pub fn percent_decode_uri_path(uri: &str) -> Option<PathBuf> {
    let trimmed = uri.trim();
    let rest = trimmed
        .strip_prefix("file://localhost")
        .or_else(|| trimmed.strip_prefix("file://"))?;
    if !rest.starts_with('/') {
        return None;
    }
    let decoded = percent_decode_bytes(rest)?;
    let s = String::from_utf8(decoded).ok()?;
    Some(PathBuf::from(s))
}

fn unquote_token(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('\'') && t.ends_with('\'')) || (t.starts_with('"') && t.ends_with('"')))
    {
        return t[1..t.len() - 1].to_string();
    }
    let mut out = String::with_capacity(t.len());
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(&nc) = chars.peek() {
                if matches!(nc, ' ' | '\'' | '"' | '\\' | '(' | ')' | '[' | ']') {
                    out.push(nc);
                    chars.next();
                    continue;
                }
            }
        }
        out.push(c);
    }
    out
}

fn is_explicit_path_prefix(s: &str) -> bool {
    s.starts_with('/')
        || s.starts_with("~/")
        || s.starts_with("./")
        || s.starts_with("../")
        || s.starts_with("file://")
}

pub fn parse_single_path_arg(raw: &str, cwd: &str) -> PathBuf {
    let unquoted = unquote_token(raw);
    let trimmed = unquoted.trim();
    if trimmed.starts_with("file://") {
        if let Some(p) = percent_decode_uri_path(trimmed) {
            return p;
        }
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    if trimmed.starts_with('/') {
        PathBuf::from(trimmed)
    } else {
        PathBuf::from(cwd).join(trimmed)
    }
}

fn resolve_explicit_file(token: &str, cwd: &str) -> Option<PathBuf> {
    let unquoted = unquote_token(token);
    let trimmed = unquoted.trim();
    if trimmed.is_empty() || !is_explicit_path_prefix(trimmed) {
        return None;
    }
    let path = if trimmed.starts_with("file://") {
        percent_decode_uri_path(trimmed)?
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        dirs::home_dir()?.join(rest)
    } else if trimmed.starts_with('/') {
        PathBuf::from(trimmed)
    } else {
        PathBuf::from(cwd).join(trimmed)
    };
    let meta = fs::metadata(&path).ok()?;
    if meta.file_type().is_file() {
        Some(path)
    } else {
        None
    }
}

fn split_shell_tokens(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if q == '"' && c == '\\' {
                    if let Some(nc) = chars.next() {
                        cur.push(nc);
                    }
                } else {
                    cur.push(c);
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                '\\' => {
                    if let Some(nc) = chars.next() {
                        cur.push(nc);
                    }
                }
                c if c.is_whitespace() => {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(c),
            },
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

/// Detects pasted explicit local file paths or `file://` URIs.
/// Bare relative names (e.g. `Cargo.toml`) are intentionally rejected so normal prose is never hijacked.
pub fn detect_pasted_file_paths(raw: &str, cwd: &str) -> Option<Vec<PathBuf>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1) Single-line candidate (handles unquoted paths containing spaces, quoted paths, file://).
    if !trimmed.contains('\n') && !trimmed.contains('\r') {
        if let Some(p) = resolve_explicit_file(trimmed, cwd) {
            return Some(vec![p]);
        }
        // Check backslash-escaped/quoted raw form directly without double-unescaping.
        let tokens = split_shell_tokens(trimmed);
        if tokens.len() >= 2 {
            let mut files = Vec::with_capacity(tokens.len());
            for tok in &tokens {
                if !is_explicit_path_prefix(tok) {
                    return None;
                }
                let p = if tok.starts_with("file://") {
                    percent_decode_uri_path(tok)?
                } else if let Some(rest) = tok.strip_prefix("~/") {
                    dirs::home_dir()?.join(rest)
                } else if tok.starts_with('/') {
                    PathBuf::from(tok)
                } else {
                    PathBuf::from(cwd).join(tok)
                };
                if fs::metadata(&p).ok()?.file_type().is_file() {
                    files.push(p);
                } else {
                    return None;
                }
            }
            if !files.is_empty() {
                return Some(files);
            }
        }
        return None;
    }

    // 2) Multi-line: every non-empty line (skipping `#` comments only in URI lists) must be a valid explicit file.
    let non_empty: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if non_empty.is_empty() {
        return None;
    }
    let has_uri = non_empty.iter().any(|l| l.starts_with("file://"));
    let all_uri_or_comment = has_uri
        && non_empty
            .iter()
            .all(|l| l.starts_with('#') || l.starts_with("file://"));
    let candidates: Vec<&str> = if all_uri_or_comment {
        non_empty
            .into_iter()
            .filter(|l| !l.starts_with('#'))
            .collect()
    } else {
        non_empty
    };
    if candidates.is_empty() {
        return None;
    }
    let mut files = Vec::with_capacity(candidates.len());
    for line in candidates {
        files.push(resolve_explicit_file(line, cwd)?);
    }
    Some(files)
}

fn parse_uri_list(bytes: &[u8]) -> Vec<PathBuf> {
    let text = String::from_utf8_lossy(bytes);
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(percent_decode_uri_path)
        .collect()
}

pub fn read_clipboard_smart() -> Result<ClipboardPayload, String> {
    // 1) Wayland (`wl-paste`)
    if let Ok(types_out) = Command::new("wl-paste").arg("--list-types").output() {
        if types_out.status.success() {
            let types: Vec<String> = String::from_utf8_lossy(&types_out.stdout)
                .lines()
                .map(|l| l.trim().to_ascii_lowercase())
                .filter(|l| !l.is_empty())
                .collect();
            if types.iter().any(|t| t == "text/uri-list") {
                if let Ok(out) = Command::new("wl-paste")
                    .args(["--type", "text/uri-list"])
                    .output()
                {
                    if out.status.success() {
                        let paths = parse_uri_list(&out.stdout);
                        if !paths.is_empty() {
                            return Ok(ClipboardPayload::Files(paths));
                        }
                    }
                }
            }
            for mime in ["image/png", "image/jpeg", "image/webp", "image/gif"] {
                if types.iter().any(|t| t == mime) {
                    if let Ok(out) = Command::new("wl-paste").args(["--type", mime]).output() {
                        if out.status.success() && !out.stdout.is_empty() {
                            return Ok(ClipboardPayload::Image {
                                bytes: out.stdout,
                                mime: mime.to_string(),
                            });
                        }
                    }
                }
            }
            for mime in ["text/plain;charset=utf-8", "text/plain"] {
                if types.iter().any(|t| t == mime) {
                    if let Ok(out) = Command::new("wl-paste")
                        .args(["--no-newline", "--type", mime])
                        .output()
                    {
                        if out.status.success() && !out.stdout.is_empty() {
                            return Ok(ClipboardPayload::Text(
                                String::from_utf8_lossy(&out.stdout).to_string(),
                            ));
                        }
                    }
                }
            }
            return Err("Clipboard is empty or has no supported image/file/text.".into());
        }
    }

    // 2) X11 fallback (`xclip`)
    let targets_out = Command::new("xclip")
        .args(["-selection", "clipboard", "-t", "TARGETS", "-o"])
        .output()
        .map_err(|e| format!("clipboard read failed (need wl-paste or xclip): {e}"))?;
    if !targets_out.status.success() {
        return Err("Clipboard is empty or inaccessible.".into());
    }
    let targets: Vec<String> = String::from_utf8_lossy(&targets_out.stdout)
        .lines()
        .map(|l| l.trim().to_ascii_lowercase())
        .collect();
    if targets.iter().any(|t| t == "text/uri-list") {
        if let Ok(out) = Command::new("xclip")
            .args(["-selection", "clipboard", "-t", "text/uri-list", "-o"])
            .output()
        {
            if out.status.success() {
                let paths = parse_uri_list(&out.stdout);
                if !paths.is_empty() {
                    return Ok(ClipboardPayload::Files(paths));
                }
            }
        }
    }
    for mime in ["image/png", "image/jpeg", "image/webp", "image/gif"] {
        if targets.iter().any(|t| t == mime) {
            if let Ok(out) = Command::new("xclip")
                .args(["-selection", "clipboard", "-t", mime, "-o"])
                .output()
            {
                if out.status.success() && !out.stdout.is_empty() {
                    return Ok(ClipboardPayload::Image {
                        bytes: out.stdout,
                        mime: mime.to_string(),
                    });
                }
            }
        }
    }
    for mime in ["UTF8_STRING", "text/plain"] {
        let mime_lower = mime.to_ascii_lowercase();
        if targets.contains(&mime_lower) {
            if let Ok(out) = Command::new("xclip")
                .args(["-selection", "clipboard", "-t", mime, "-o"])
                .output()
            {
                if out.status.success() && !out.stdout.is_empty() {
                    return Ok(ClipboardPayload::Text(
                        String::from_utf8_lossy(&out.stdout).to_string(),
                    ));
                }
            }
        }
    }
    Err("Clipboard does not contain a supported image, file, or text.".into())
}

/// Whether `open` starts this file as a program. A link in an answer may lead to one that an agent
/// just wrote, so those are only shown in Finder.
fn macos_would_run(path: &Path) -> bool {
    const PROGRAMS: [&str; 11] = [
        "app", "command", "tool", "terminal", "workflow", "action", "jar", "pkg", "mpkg",
        "inetloc", "fileloc",
    ];
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => PROGRAMS.contains(&ext.to_lowercase().as_str()),
        None => {
            use std::os::unix::fs::PermissionsExt;
            fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        }
    }
}

/// Whether `xdg-open` on Linux could execute or launch this file as a program.
fn linux_would_run(path: &Path) -> bool {
    const PROGRAMS: [&str; 6] = ["desktop", "jar", "appimage", "run", "bin", "sh"];
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| PROGRAMS.contains(&ext.to_ascii_lowercase().as_str()))
    {
        return true;
    }
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn spawn_default_opener(arg: &std::ffi::OsStr) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let path = Path::new(arg);
    if !cfg!(target_os = "macos") && linux_would_run(path) {
        return Err(format!(
            "Refusing to launch executable/launcher via {opener}: {}",
            path.display()
        ));
    }
    let mut cmd = Command::new(opener);
    if cfg!(target_os = "macos") && macos_would_run(path) {
        cmd.arg("-R");
    }
    cmd.arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch {opener}: {e}"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub fn open_in_default_viewer(path_str: &str) -> Result<(), String> {
    let canon = fs::canonicalize(path_str).map_err(|e| format!("cannot open {path_str}: {e}"))?;
    if !canon.is_file() {
        return Err(format!("Not a file: {}", canon.display()));
    }
    let abs = canon.to_string_lossy();
    if !abs.starts_with('/') {
        return Err("Refusing to open non-absolute path.".into());
    }
    spawn_default_opener(canon.as_os_str())
}

pub fn open_path_in_default_app(path_str: &str) -> Result<(), String> {
    let canon = fs::canonicalize(path_str).map_err(|e| format!("cannot open {path_str}: {e}"))?;
    let abs = canon.to_string_lossy();
    if !abs.starts_with('/') {
        return Err("Refusing to open non-absolute path.".into());
    }
    spawn_default_opener(canon.as_os_str())
}

pub fn open_external_url(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("Empty URL.".into());
    }
    if has_control_chars(trimmed) {
        return Err("Refusing to open URL containing control characters.".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("mailto:"))
    {
        return Err(format!("Unsupported URL scheme: {trimmed}"));
    }
    spawn_default_opener(std::ffi::OsStr::new(trimmed))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedLink {
    ExternalUrl(String),
    LocalFile { path: PathBuf, line: Option<usize> },
}

fn parse_line_fragment(frag: &str) -> Option<usize> {
    let f = frag.trim();
    if f.is_empty() {
        return None;
    }
    let first = f.split('-').next().unwrap_or(f);
    let digits = first
        .strip_prefix('L')
        .or_else(|| first.strip_prefix('l'))
        .unwrap_or(first);
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse::<usize>().ok().filter(|&n| n >= 1)
}

fn split_colon_line_suffix(raw: &str) -> (&str, Option<usize>) {
    // Support `path:123` and `path:123:45`.
    if let Some((prefix, last)) = raw.rsplit_once(':') {
        if !last.is_empty() && last.chars().all(|c| c.is_ascii_digit()) {
            if let Some((p2, mid)) = prefix.rsplit_once(':') {
                if !mid.is_empty() && mid.chars().all(|c| c.is_ascii_digit()) && !p2.is_empty() {
                    if let Ok(line) = mid.parse::<usize>() {
                        if line >= 1 {
                            return (p2, Some(line));
                        }
                    }
                }
            }
            if !prefix.is_empty() {
                if let Ok(line) = last.parse::<usize>() {
                    if line >= 1 {
                        return (prefix, Some(line));
                    }
                }
            }
        }
    }
    (raw, None)
}

fn has_uri_scheme(s: &str) -> bool {
    let Some(colon) = s.find(':') else {
        return false;
    };
    if colon < 2 {
        return false;
    }
    // `main.rs:42` is a file and a line.
    if s[colon + 1..].starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let scheme = &s[..colon];
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// The file that a path in Markdown means, where spaces may be written as `%20`.
pub fn resolve_link_path(raw: &str, cwd: &str) -> PathBuf {
    let resolve = |raw: &str| match raw.strip_prefix("~/") {
        Some(rest) => dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(rest),
        None => Path::new(cwd).join(raw),
    };
    let path = resolve(raw);
    if raw.contains('%') && !path.exists() {
        let decoded = percent_decode_bytes(raw).and_then(|b| String::from_utf8(b).ok());
        if let Some(decoded) = decoded.map(|raw| resolve(&raw)).filter(|p| p.exists()) {
            return decoded;
        }
    }
    path
}

pub fn parse_clickable_link(raw: &str, cwd: &str) -> Result<ParsedLink, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty link target.".into());
    }
    if has_control_chars(trimmed) {
        return Err("Refusing to open link containing control characters.".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")
    {
        return Ok(ParsedLink::ExternalUrl(trimmed.to_string()));
    }
    if lower.starts_with("file://") {
        let (uri_part, frag) = trimmed
            .split_once('#')
            .map_or((trimmed, None), |(u, f)| (u, Some(f)));
        let normalized_uri = format!("file://{}", &uri_part[7..]);
        let path = percent_decode_uri_path(&normalized_uri)
            .ok_or_else(|| format!("Invalid file URI: {trimmed}"))?;
        let mut line = frag.and_then(parse_line_fragment);
        if line.is_none() && !path.exists() {
            let path_s = path.to_string_lossy().to_string();
            let (stripped, col_line) = split_colon_line_suffix(&path_s);
            if let Some(l) = col_line {
                let candidate = PathBuf::from(stripped);
                if candidate.exists() {
                    line = Some(l);
                    return Ok(ParsedLink::LocalFile {
                        path: candidate,
                        line,
                    });
                }
            }
        }
        return Ok(ParsedLink::LocalFile { path, line });
    }
    if has_uri_scheme(trimmed) {
        return Err(format!("Unsupported link scheme: {trimmed}"));
    }

    let (path_part, frag) = trimmed
        .split_once('#')
        .map_or((trimmed, None), |(p, f)| (p, Some(f)));
    let mut line = frag.and_then(parse_line_fragment);
    let mut path = resolve_link_path(path_part, cwd);
    if line.is_none() && !path.exists() {
        let (stripped, col_line) = split_colon_line_suffix(path_part);
        if let Some(l) = col_line {
            let candidate = resolve_link_path(stripped, cwd);
            if candidate.exists() {
                path = candidate;
                line = Some(l);
            }
        }
    }
    Ok(ParsedLink::LocalFile { path, line })
}

pub fn is_binary_or_media_file(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(
        ext.as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "bmp"
            | "ico"
            | "svg"
            | "pdf"
            | "mp4"
            | "mov"
            | "mkv"
            | "webm"
            | "avi"
            | "wav"
            | "mp3"
            | "ogg"
            | "flac"
            | "m4a"
            | "zip"
            | "tar"
            | "gz"
            | "bz2"
            | "xz"
            | "7z"
            | "rar"
            | "wasm"
            | "exe"
            | "so"
            | "dylib"
            | "a"
            | "o"
            | "class"
            | "jar"
            | "ttf"
            | "otf"
            | "woff"
            | "woff2"
            | "sqlite"
            | "db"
    ) {
        return true;
    }
    if !fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return true;
    }
    if let Ok(mut f) = fs::File::open(path) {
        use std::io::Read;
        let mut buf = [0u8; 4096];
        if let Ok(n) = f.read(&mut buf) {
            return buf[..n].contains(&0);
        }
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenKind {
    Url,
    Markdown,
    Text,
    Image,
    Pdf,
    Video,
    Audio,
    Html,
    Dir,
    Binary,
}

impl OpenKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Url => "url",
            Self::Markdown => "markdown",
            Self::Text => "text",
            Self::Image => "image",
            Self::Pdf => "pdf",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Html => "html",
            Self::Dir => "dir",
            Self::Binary => "binary",
        }
    }

    pub fn is_text_modal_default(self) -> bool {
        matches!(self, Self::Markdown | Self::Text)
    }

    pub fn media_preview_kind(self) -> Option<&'static str> {
        match self {
            Self::Image => Some("image"),
            Self::Pdf => Some("pdf"),
            Self::Video => Some("video"),
            Self::Audio => Some("audio"),
            Self::Html => Some("html"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRequest {
    pub kind: OpenKind,
    pub target: String,
    pub line: Option<usize>,
    pub title: Option<String>,
    pub mime: Option<String>,
    pub size_bytes: Option<u64>,
    pub force_external: bool,
    pub before: Option<String>,
    pub after: Option<String>,
    pub compare_mode: Option<String>,
}

pub fn classify_local_path(path: &Path) -> OpenKind {
    if path.is_dir() {
        return OpenKind::Dir;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "md" | "markdown" | "mdx" => OpenKind::Markdown,
        "html" | "htm" => OpenKind::Html,
        "pdf" => OpenKind::Pdf,
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "svg" => OpenKind::Image,
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" => OpenKind::Video,
        "wav" | "mp3" | "ogg" | "flac" | "m4a" | "aac" | "opus" => OpenKind::Audio,
        _ if is_binary_or_media_file(path) => OpenKind::Binary,
        _ => OpenKind::Text,
    }
}

pub fn guess_open_mime(path: &Path, kind: OpenKind) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "html" | "htm" => "text/html",
        "md" | "markdown" => "text/markdown",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "json" => "application/json",
        "zip" => "application/zip",
        _ => match kind {
            OpenKind::Url => "text/uri-list",
            OpenKind::Markdown => "text/markdown",
            OpenKind::Html => "text/html",
            OpenKind::Image => "image/png",
            OpenKind::Pdf => "application/pdf",
            OpenKind::Video => "video/mp4",
            OpenKind::Audio => "audio/mpeg",
            OpenKind::Dir => "inode/directory",
            OpenKind::Binary => "application/octet-stream",
            OpenKind::Text => "text/plain",
        },
    }
}

impl OpenRequest {
    pub fn from_local_path(
        path: &Path,
        line: Option<usize>,
        force_external: bool,
    ) -> Result<Self, String> {
        let meta = fs::metadata(path).map_err(|_| format!("File not found: {}", path.display()))?;
        if !meta.is_file() && !meta.is_dir() {
            return Err(format!(
                "Not a regular file or directory: {}",
                path.display()
            ));
        }
        let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let kind = classify_local_path(&canon);
        let size_bytes = fs::metadata(&canon)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len());
        let title = canon
            .file_name()
            .and_then(|n| n.to_str())
            .map(String::from)
            .or_else(|| Some(canon.to_string_lossy().to_string()));
        let mime = Some(guess_open_mime(&canon, kind).to_string());
        Ok(Self {
            kind,
            target: canon.to_string_lossy().to_string(),
            line,
            title,
            mime,
            size_bytes,
            force_external,
            before: None,
            after: None,
            compare_mode: None,
        })
    }

    pub fn from_link(raw: &str, cwd: &str, force_external: bool) -> Result<Self, String> {
        match parse_clickable_link(raw, cwd)? {
            ParsedLink::ExternalUrl(url) => Ok(Self {
                kind: OpenKind::Url,
                title: Some(url.clone()),
                target: url,
                line: None,
                mime: Some("text/uri-list".into()),
                size_bytes: None,
                force_external,
                before: None,
                after: None,
                compare_mode: None,
            }),
            ParsedLink::LocalFile { path, line } => {
                Self::from_local_path(&path, line, force_external)
            }
        }
    }
}

pub fn is_remote_or_headless_from_env(
    ssh_connection: Option<&str>,
    ssh_client: Option<&str>,
    ssh_tty: Option<&str>,
    mux_env: Option<&str>,
    display: Option<&str>,
    wayland_display: Option<&str>,
    is_macos: bool,
) -> bool {
    let has_ssh = [ssh_connection, ssh_client, ssh_tty]
        .into_iter()
        .any(|v| v.is_some_and(|s| !s.trim().is_empty()));
    if has_ssh {
        return true;
    }
    // Detachable multiplexers (Herdr, tmux, screen) run on the host and inherit host DISPLAY/WAYLAND_DISPLAY
    // even when accessed remotely from another computer or phone; treat as potentially remote unless overridden.
    if mux_env.is_some_and(|s| !s.trim().is_empty()) {
        return true;
    }
    if is_macos {
        return false;
    }
    let has_gui = [display, wayland_display]
        .into_iter()
        .any(|v| v.is_some_and(|s| !s.trim().is_empty()));
    !has_gui
}

pub fn is_remote_or_headless_session() -> bool {
    let mux = std::env::var("HC_TERMINAL_SOCKET")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("HC_TERMINAL_ID")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            std::env::var("HERDR_TERMINAL_ID")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            std::env::var("HERDR_SESSION_ID")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| std::env::var("TMUX").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| std::env::var("STY").ok().filter(|s| !s.trim().is_empty()));
    is_remote_or_headless_from_env(
        std::env::var("SSH_CONNECTION").ok().as_deref(),
        std::env::var("SSH_CLIENT").ok().as_deref(),
        std::env::var("SSH_TTY").ok().as_deref(),
        mux.as_deref(),
        std::env::var("DISPLAY").ok().as_deref(),
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
        cfg!(target_os = "macos"),
    )
}

/// Effective remote/headless state after applying the `open_fallback` setting override:
/// `"tui_modal"` forces remote/modal-only mode, `"host_os"` forces local mode, and `"auto"`
/// inspects the terminal environment.
pub fn is_effective_remote_session(open_fallback: &str) -> bool {
    match crate::state::settings::normalize_open_fallback(open_fallback).as_str() {
        "tui_modal" => true,
        "host_os" => false,
        _ => is_remote_or_headless_session(),
    }
}

fn posix_quote_single(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn build_scp_command(path: &Path) -> String {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".into());
    let host = std::env::var("HOSTNAME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string())
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "host".into());
    let remote = posix_quote_single(&path.to_string_lossy());
    format!("scp {user}@{host}:{remote} /tmp/")
}

pub fn generate_qr_lines(url: &str) -> Option<Vec<String>> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return None;
    }
    let out = Command::new("qrencode")
        .args(["-t", "UTF8", "-m", "1", "--", trimmed])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let lines: Vec<String> = text
        .lines()
        .map(str::to_string)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines)
    }
}

pub fn file_badge_tag_and_color(att: &Attachment, theme: &Theme) -> (&'static str, Color) {
    if att.kind == AttachmentKind::Image {
        return ("IMG", theme.cyan);
    }
    if att.is_pasted_text {
        return ("TXT", theme.cyan);
    }
    match attachment_file_extension(&att.name).as_str() {
        ".pdf" => ("PDF", theme.red),
        ".md" | ".markdown" => ("MD", theme.cyan),
        ".txt" | ".log" => ("TXT", theme.cyan),
        ".json" => ("JSN", theme.green),
        ".csv" | ".tsv" => ("CSV", theme.green),
        ".rs" | ".ts" | ".tsx" | ".js" | ".jsx" | ".py" | ".go" | ".toml" | ".yaml" | ".yml"
        | ".sh" | ".html" | ".css" | ".sql" | ".xml" => ("COD", theme.green),
        ".doc" | ".docx" | ".odt" | ".rtf" => ("DOC", theme.yellow),
        ".xls" | ".xlsx" | ".ods" => ("XLS", theme.yellow),
        ".ppt" | ".pptx" | ".odp" => ("PPT", theme.yellow),
        ".zip" | ".tar" | ".gz" | ".7z" => ("ZIP", theme.yellow),
        ".mp4" | ".webm" | ".mov" => ("VID", theme.magenta),
        ".mp3" | ".wav" | ".ogg" => ("AUD", theme.magenta),
        _ => ("FIL", theme.accent),
    }
}

pub fn attachment_shelf_height(app: &AppState, total_height: u16) -> u16 {
    if app.attachments.is_empty() {
        0
    } else if total_height >= 20 {
        3
    } else {
        1
    }
}

pub fn render_halfblock_grid(frame: &mut Frame, rect: Rect, grid: &[Vec<([u8; 3], [u8; 3])>]) {
    for (r, row) in grid.iter().enumerate() {
        if r as u16 >= rect.height {
            break;
        }
        let spans: Vec<Span<'static>> = row
            .iter()
            .take(rect.width as usize)
            .map(|&(top, bot)| {
                Span::styled(
                    "▀",
                    Style::default()
                        .fg(Color::Rgb(top[0], top[1], top[2]))
                        .bg(Color::Rgb(bot[0], bot[1], bot[2])),
                )
            })
            .collect();
        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect {
                x: rect.x,
                y: rect.y + r as u16,
                width: rect.width,
                height: 1,
            },
        );
    }
}

pub fn render_attachment_shelf(
    frame: &mut Frame,
    area: Rect,
    app: &AppState,
    kitty: &mut KittyMediaManager,
) -> (Vec<HitRegion>, Vec<VisibleMediaSlot>) {
    let mut hits = Vec::new();
    let mut media_slots = Vec::new();
    if area.height == 0 || area.width == 0 || app.attachments.is_empty() {
        return (hits, media_slots);
    }
    let t = &app.theme;
    // Clear strip background with theme bg so attachment cards float cleanly on the terminal canvas.
    let blank = " ".repeat(area.width as usize);
    for r in 0..area.height {
        frame.render_widget(
            Paragraph::new(Span::styled(blank.clone(), Style::default().bg(t.bg))),
            Rect {
                x: area.x,
                y: area.y + r,
                width: area.width,
                height: 1,
            },
        );
    }

    if area.height < 3 {
        // Tiny-terminal 1-row pill fallback.
        let mut x = area.x.saturating_add(1);
        let right = area.x.saturating_add(area.width);
        let total = app.attachments.len();
        for (idx, att) in app.attachments.iter().enumerate() {
            let rem = total - idx;
            let reserve = if rem > 1 { 6u16 } else { 0 };
            let (tag, color) = file_badge_tag_and_color(att, t);
            let avail = right.saturating_sub(x.saturating_add(reserve));
            if avail < (tag.len() + 8) as u16 {
                if rem > 0 && right.saturating_sub(x) >= 4 {
                    let lbl = format!(" +{rem} ");
                    frame.render_widget(
                        Paragraph::new(Span::styled(
                            lbl.clone(),
                            Style::default().fg(t.muted).bg(t.surface_alt),
                        )),
                        Rect {
                            x,
                            y: area.y,
                            width: right.saturating_sub(x).min(lbl.width() as u16),
                            height: 1,
                        },
                    );
                }
                break;
            }
            let max_name = (avail as usize).saturating_sub(tag.len() + 5).max(1);
            let name = truncate_display(&att.name, max_name);
            let pill_body = format!("[{tag} {name} ");
            let close_txt = "×]";
            let body_w = pill_body.width() as u16;
            let pill_w = body_w + 2;
            frame.render_widget(
                Paragraph::new(Line::from(vec![
                    Span::styled(pill_body, Style::default().fg(color).bg(t.surface_alt)),
                    Span::styled(
                        close_txt,
                        Style::default()
                            .fg(t.red)
                            .bg(t.surface_alt)
                            .add_modifier(Modifier::BOLD),
                    ),
                ])),
                Rect {
                    x,
                    y: area.y,
                    width: pill_w,
                    height: 1,
                },
            );
            hits.push(HitRegion {
                area: Rect {
                    x,
                    y: area.y,
                    width: pill_w,
                    height: 1,
                },
                hit: UiHit::OpenAttachment(att.id.clone()),
            });
            hits.push(HitRegion {
                area: Rect {
                    x: x.saturating_add(body_w),
                    y: area.y,
                    width: 2,
                    height: 1,
                },
                hit: UiHit::RemoveAttachment(att.id.clone()),
            });
            x = x.saturating_add(pill_w + 1);
        }
        return (hits, media_slots);
    }

    let mut x = area.x.saturating_add(1);
    let right = area.x.saturating_add(area.width);
    let total = app.attachments.len();
    let preferred_card_w: u16 = if area.width >= 72 { 30 } else { 24 };
    for (idx, att) in app.attachments.iter().enumerate() {
        let rem = total - idx;
        let reserve = if rem > 1 { 6u16 } else { 0 };
        let avail = right.saturating_sub(x.saturating_add(reserve));
        let card_w = preferred_card_w.min(avail);
        if card_w < 16 {
            if rem > 0 && right.saturating_sub(x) >= 4 {
                let lbl = format!(" +{rem} ");
                frame.render_widget(
                    Paragraph::new(Span::styled(
                        lbl.clone(),
                        Style::default().fg(t.muted).bg(t.surface_alt),
                    )),
                    Rect {
                        x,
                        y: area.y + 1,
                        width: right.saturating_sub(x).min(lbl.width() as u16),
                        height: 1,
                    },
                );
            }
            break;
        }
        let card = Rect {
            x,
            y: area.y,
            width: card_w,
            height: 3,
        };
        let card_bg = Style::default().bg(t.surface_alt);
        let fill_line = " ".repeat(card_w as usize);
        for r in 0..3 {
            frame.render_widget(
                Paragraph::new(Span::styled(fill_line.clone(), card_bg)),
                Rect {
                    x: card.x,
                    y: card.y + r,
                    width: card.width,
                    height: 1,
                },
            );
        }

        let (tag, badge_color) = file_badge_tag_and_color(att, t);
        let is_img = att.kind == AttachmentKind::Image;
        let thumb_w: u16 = if is_img { 6 } else { 5 };
        let thumb_rect = Rect {
            x: card.x.saturating_add(1),
            y: card.y,
            width: thumb_w,
            height: 3,
        };
        if is_img {
            let has_dims = att
                .dimensions
                .or_else(|| kitty.cached_dimensions(&att.stored_path))
                .is_some();
            if kitty.enabled && has_dims {
                media_slots.push(VisibleMediaSlot {
                    screen_row: thumb_rect.y,
                    screen_col: thumb_rect.x,
                    cols: thumb_rect.width,
                    rows: thumb_rect.height,
                    total_cols: thumb_rect.width,
                    total_rows: thumb_rect.height,
                    crop_top_rows: 0,
                    kind: VisibleMediaKind::ImageFile {
                        path: att.stored_path.clone(),
                    },
                    allow_when_overlay: false,
                    redraw_tag: 0,
                });
            } else if let Some(grid) =
                kitty.cached_halfblock_thumb(&att.stored_path, thumb_w as u32, 3)
            {
                render_halfblock_grid(frame, thumb_rect, &grid);
            } else {
                let b_st = Style::default().fg(badge_color).bg(t.surface_alt);
                frame.render_widget(
                    Paragraph::new(Span::styled("╭────╮", b_st)),
                    Rect {
                        x: thumb_rect.x,
                        y: thumb_rect.y,
                        width: 6,
                        height: 1,
                    },
                );
                frame.render_widget(
                    Paragraph::new(Span::styled("│IMG │", b_st.add_modifier(Modifier::BOLD))),
                    Rect {
                        x: thumb_rect.x,
                        y: thumb_rect.y + 1,
                        width: 6,
                        height: 1,
                    },
                );
                frame.render_widget(
                    Paragraph::new(Span::styled("╰────╯", b_st)),
                    Rect {
                        x: thumb_rect.x,
                        y: thumb_rect.y + 2,
                        width: 6,
                        height: 1,
                    },
                );
            }
        } else {
            let tag_padded = format!("{tag:^3}");
            let b_st = Style::default().fg(badge_color).bg(t.surface_alt);
            frame.render_widget(
                Paragraph::new(Span::styled("╭───╮", b_st)),
                Rect {
                    x: thumb_rect.x,
                    y: thumb_rect.y,
                    width: 5,
                    height: 1,
                },
            );
            frame.render_widget(
                Paragraph::new(Span::styled(
                    format!("│{tag_padded}│"),
                    b_st.add_modifier(Modifier::BOLD),
                )),
                Rect {
                    x: thumb_rect.x,
                    y: thumb_rect.y + 1,
                    width: 5,
                    height: 1,
                },
            );
            frame.render_widget(
                Paragraph::new(Span::styled("╰───╯", b_st)),
                Rect {
                    x: thumb_rect.x,
                    y: thumb_rect.y + 2,
                    width: 5,
                    height: 1,
                },
            );
        }

        let tx = thumb_rect.x.saturating_add(thumb_w + 1);
        let text_w = card.x.saturating_add(card.width).saturating_sub(tx) as usize;
        let name_budget = text_w.saturating_sub(3).max(1);
        let display_name = truncate_display(&att.name, name_budget);
        frame.render_widget(
            Paragraph::new(Span::styled(
                display_name,
                Style::default()
                    .fg(t.fg_bright)
                    .bg(t.surface_alt)
                    .add_modifier(Modifier::BOLD),
            )),
            Rect {
                x: tx,
                y: card.y,
                width: name_budget as u16,
                height: 1,
            },
        );
        let close_x = card.x.saturating_add(card.width.saturating_sub(3));
        frame.render_widget(
            Paragraph::new(Span::styled(
                " × ",
                Style::default()
                    .fg(t.red)
                    .bg(t.surface_alt)
                    .add_modifier(Modifier::BOLD),
            )),
            Rect {
                x: close_x,
                y: card.y,
                width: 3,
                height: 1,
            },
        );

        let size_s = format_bytes(att.size_bytes);
        let row1 = if is_img {
            att.dimensions
                .map(|(w, h)| format!("{w}×{h}"))
                .unwrap_or_else(|| "Image".into())
        } else if att.is_pasted_text {
            format!("Pasted · {size_s}")
        } else {
            let ext = attachment_file_extension(&att.name)
                .trim_start_matches('.')
                .to_ascii_uppercase();
            format!("{ext} · {size_s}")
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                truncate_display(&row1, text_w),
                Style::default().fg(t.muted).bg(t.surface_alt),
            )),
            Rect {
                x: tx,
                y: card.y + 1,
                width: text_w as u16,
                height: 1,
            },
        );

        let row2_spans = if is_img {
            vec![
                Span::styled(
                    truncate_display(&format!("{size_s} · "), text_w.saturating_sub(4)),
                    Style::default().fg(t.muted).bg(t.surface_alt),
                ),
                Span::styled(
                    "open",
                    Style::default()
                        .fg(t.cyan)
                        .bg(t.surface_alt)
                        .add_modifier(Modifier::UNDERLINED),
                ),
            ]
        } else if let Some(ln) = att.line_count {
            let prefix = truncate_display(&format!("{ln} ln · "), text_w.saturating_sub(4));
            vec![
                Span::styled(prefix, Style::default().fg(t.muted).bg(t.surface_alt)),
                Span::styled(
                    "open",
                    Style::default()
                        .fg(t.cyan)
                        .bg(t.surface_alt)
                        .add_modifier(Modifier::UNDERLINED),
                ),
            ]
        } else {
            vec![Span::styled(
                truncate_display("click to open", text_w),
                Style::default()
                    .fg(t.cyan)
                    .bg(t.surface_alt)
                    .add_modifier(Modifier::UNDERLINED),
            )]
        };
        frame.render_widget(
            Paragraph::new(Line::from(row2_spans)),
            Rect {
                x: tx,
                y: card.y + 2,
                width: text_w as u16,
                height: 1,
            },
        );

        // Push OpenAttachment FIRST, RemoveAttachment SECOND so reverse lookup matches ` × ` first.
        hits.push(HitRegion {
            area: card,
            hit: UiHit::OpenAttachment(att.id.clone()),
        });
        hits.push(HitRegion {
            area: Rect {
                x: close_x,
                y: card.y,
                width: 3,
                height: 1,
            },
            hit: UiHit::RemoveAttachment(att.id.clone()),
        });

        x = x.saturating_add(card_w + 1);
    }
    (hits, media_slots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::settings::DEFAULT_ATTACHMENT_MAX_EDGE_PX;

    #[test]
    fn a_link_to_a_program_is_not_started() {
        for path in ["/bin/sh", "/tmp/x.command", "/Applications/Evil.APP"] {
            assert!(macos_would_run(Path::new(path)), "{path}");
        }
        for path in [
            "/tmp",
            "/etc/passwd",
            "/tmp/notes.md",
            "https://example.com/x",
        ] {
            assert!(!macos_would_run(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn sanitizes_names_and_matches_upstream_extensions_and_mimes() {
        assert_eq!(
            sanitize_attachment_name("/a/b/my\x1b[31m report.pdf"),
            "my report.pdf"
        );
        assert_eq!(sanitize_attachment_name("   "), "attachment");
        assert_eq!(attachment_file_extension("doc.PDF"), ".pdf");
        assert_eq!(attachment_file_extension("upload.part"), ".bin");
        assert_eq!(attachment_file_extension(".hidden"), ".bin");
        assert_eq!(attachment_file_extension("noext"), ".bin");
        assert_eq!(
            infer_image_mime_and_ext("photo.jpeg", None),
            Some(("image/jpeg", ".jpg"))
        );
        assert_eq!(
            infer_image_mime_and_ext("fake.txt", Some(b"\x89PNG\r\n\x1a\n12345678")),
            Some(("image/png", ".png"))
        );
        assert_eq!(infer_image_mime_and_ext("vector.svg", None), None);
        assert_eq!(
            infer_file_mime("deck.pptx"),
            "application/vnd.openxmlformats-officedocument.presentationml.presentation"
        );
    }

    #[test]
    fn detects_explicit_file_paths_without_hijacking_prose() {
        let dir = std::env::temp_dir().join(format!("eixo_att_detect_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("My Report.pdf");
        let f2 = dir.join("shot.png");
        fs::write(&f1, b"%PDF-1.4\n").unwrap();
        fs::write(&f2, b"\x89PNG\r\n\x1a\n0000").unwrap();

        // Single unquoted path with spaces.
        assert_eq!(
            detect_pasted_file_paths(f1.to_str().unwrap(), dir.to_str().unwrap()),
            Some(vec![f1.clone()])
        );
        // URI list with percent-encoded space and comment.
        let uri_list = format!(
            "# comment\nfile://{}\n",
            f1.to_str().unwrap().replace(' ', "%20")
        );
        assert_eq!(
            detect_pasted_file_paths(&uri_list, dir.to_str().unwrap()),
            Some(vec![f1.clone()])
        );
        // Multi-line explicit paths.
        let multi = format!("{}\n{}", f1.display(), f2.display());
        assert_eq!(
            detect_pasted_file_paths(&multi, dir.to_str().unwrap()),
            Some(vec![f1.clone(), f2.clone()])
        );
        // Shell-quoted multiple tokens on one line.
        let quoted = format!("'{}' '{}'", f1.display(), f2.display());
        assert_eq!(
            detect_pasted_file_paths(&quoted, dir.to_str().unwrap()),
            Some(vec![f1.clone(), f2.clone()])
        );
        // Bare filename and prose MUST return None.
        assert_eq!(
            detect_pasted_file_paths("shot.png", dir.to_str().unwrap()),
            None
        );
        assert_eq!(
            detect_pasted_file_paths("please check shot.png", dir.to_str().unwrap()),
            None
        );
        // Directory must NOT attach.
        assert_eq!(
            detect_pasted_file_paths(dir.to_str().unwrap(), dir.to_str().unwrap()),
            None
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn attach_local_file_rejects_empty_normalizes_jpeg_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("eixo_att_store_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let empty = dir.join("empty.txt");
        fs::write(&empty, b"").unwrap();
        assert!(
            attach_local_file_with_max_edge(&empty, &[], DEFAULT_ATTACHMENT_MAX_EDGE_PX).is_err()
        );

        let jpg = dir.join("pic.jpeg");
        fs::write(&jpg, b"\xff\xd8\xff\xe0testjpegbytes").unwrap();
        let att = attach_local_file_with_max_edge(&jpg, &[], DEFAULT_ATTACHMENT_MAX_EDGE_PX)
            .expect("attach jpeg");
        assert_eq!(att.kind, AttachmentKind::Image);
        assert_eq!(att.mime_type, "image/jpeg");
        assert!(att.stored_path.ends_with(".jpg"), "got {}", att.stored_path);
        assert!(Path::new(&att.stored_path).is_file());

        let pasted = attach_pasted_text_file("hello\nworld\n", std::slice::from_ref(&att))
            .expect("attach pasted text");
        assert_eq!(pasted.kind, AttachmentKind::File);
        assert_eq!(pasted.name, "pasted-text.txt");
        assert!(pasted.is_pasted_text);
        assert_eq!(pasted.line_count, Some(2));
        let pasted2 = attach_pasted_text_file("again", &[att.clone(), pasted.clone()])
            .expect("attach pasted 2");
        assert_eq!(pasted2.name, "pasted-text-2.txt");

        cleanup_unsent_attachment(&att);
        assert!(!Path::new(&att.stored_path).exists());
        cleanup_unsent_attachment(&pasted);
        cleanup_unsent_attachment(&pasted2);

        // Must never delete files outside attachments dir.
        let outside = Attachment {
            id: "ext-1".into(),
            kind: AttachmentKind::File,
            name: "pic.jpeg".into(),
            mime_type: "image/jpeg".into(),
            size_bytes: 10,
            stored_path: jpg.to_string_lossy().to_string(),
            is_pasted_text: false,
            dimensions: None,
            line_count: None,
        };
        cleanup_unsent_attachment(&outside);
        assert!(jpg.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_clickable_link_handles_urls_file_uris_line_anchors_and_rejects_bad_schemes() {
        let dir = std::env::temp_dir().join(format!("eixo_links_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("my notes.rs");
        fs::write(&file, "line1\nline2\n").unwrap();

        assert_eq!(
            parse_clickable_link("https://example.com/a?b=1", dir.to_str().unwrap()),
            Ok(ParsedLink::ExternalUrl("https://example.com/a?b=1".into()))
        );
        assert_eq!(
            parse_clickable_link("mailto:dev@example.com", dir.to_str().unwrap()),
            Ok(ParsedLink::ExternalUrl("mailto:dev@example.com".into()))
        );
        let uri = format!(
            "file://{}#L12-L20",
            file.to_string_lossy().replace(' ', "%20")
        );
        assert_eq!(
            parse_clickable_link(&uri, dir.to_str().unwrap()),
            Ok(ParsedLink::LocalFile {
                path: file.clone(),
                line: Some(12),
            })
        );
        assert_eq!(
            parse_clickable_link("my notes.rs:2:5", dir.to_str().unwrap()),
            Ok(ParsedLink::LocalFile {
                path: file.clone(),
                line: Some(2),
            })
        );
        // A name without a folder could be a scheme, and the space is often written as in a URL.
        let plain = dir.join("main.rs");
        fs::write(&plain, "line1\n").unwrap();
        for (link, path, line) in [
            ("main.rs:1", &plain, Some(1)),
            ("my%20notes.rs", &file, None),
            ("my%20notes.rs:2", &file, Some(2)),
            ("my%20notes.rs#L2", &file, Some(2)),
        ] {
            let path = path.clone();
            assert_eq!(
                parse_clickable_link(link, dir.to_str().unwrap()),
                Ok(ParsedLink::LocalFile { path, line }),
                "{link}"
            );
        }
        assert!(parse_clickable_link("javascript:alert(1)", dir.to_str().unwrap()).is_err());
        assert!(open_external_url("javascript:alert(1)").is_err());
        assert!(parse_clickable_link("https://bad\nurl", dir.to_str().unwrap()).is_err());

        let md = dir.join("doc.md");
        let html = dir.join("index.html");
        let pdf = dir.join("deck.pdf");
        let png = dir.join("shot.png");
        fs::write(&md, "# hi\n").unwrap();
        fs::write(&html, "<html></html>").unwrap();
        fs::write(&pdf, b"%PDF-1.4").unwrap();
        fs::write(&png, b"\x89PNG").unwrap();
        assert_eq!(classify_local_path(&md), OpenKind::Markdown);
        assert_eq!(classify_local_path(&html), OpenKind::Html);
        assert_eq!(classify_local_path(&pdf), OpenKind::Pdf);
        assert_eq!(classify_local_path(&png), OpenKind::Image);
        assert_eq!(classify_local_path(&dir), OpenKind::Dir);
        assert!(is_remote_or_headless_from_env(
            Some("1.2.3.4 22"),
            None,
            None,
            None,
            Some(":0"),
            None,
            false
        ));
        assert!(is_remote_or_headless_from_env(
            None,
            None,
            None,
            Some("/run/herdr.sock"),
            Some(":0"),
            None,
            false
        ));
        assert!(is_remote_or_headless_from_env(
            None, None, None, None, None, None, false
        ));
        assert!(!is_remote_or_headless_from_env(
            None,
            None,
            None,
            None,
            Some(":0"),
            None,
            false
        ));
        assert!(!is_remote_or_headless_from_env(
            None, None, None, None, None, None, true
        ));
        assert!(is_effective_remote_session("tui_modal"));
        assert!(!is_effective_remote_session("host_os"));
        assert!(build_scp_command(&file).contains("scp "));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_attachment_downscales_above_max_edge_and_skips_within_bounds_or_gif() {
        // Generate an oversized 2400x1200 RGBA PNG with solid pixels -> downscales cleanly to 1000x500.
        let mut big = image::RgbaImage::new(2400, 1200);
        for p in big.pixels_mut() {
            *p = image::Rgba([40, 120, 200, 255]);
        }
        let mut big_png = Vec::new();
        image::DynamicImage::ImageRgba8(big)
            .write_to(&mut io::Cursor::new(&mut big_png), image::ImageFormat::Png)
            .unwrap();

        let opt =
            optimize_image_bytes_if_needed(&big_png, "image/png", 1000).expect("should downscale");
        assert_eq!((opt.width, opt.height), (1000, 500));
        assert!(opt.bytes.len() <= MAX_COMPRESSED_IMAGE_BYTES);

        // Disabled (0) and already small (<= max_edge) return None (zero re-encode loss).
        assert!(optimize_image_bytes_if_needed(&big_png, "image/png", 0).is_none());
        assert!(optimize_image_bytes_if_needed(&opt.bytes, opt.mime, 2000).is_none());

        // GIF is untouched to preserve animations.
        assert!(optimize_image_bytes_if_needed(&big_png, "image/gif", 1000).is_none());

        // Transparent PNG preserves PNG alpha when resized.
        let mut trans = image::RgbaImage::new(1600, 800);
        for (x, _, p) in trans.enumerate_pixels_mut() {
            *p = image::Rgba([255, 0, 0, if x % 2 == 0 { 0 } else { 255 }]);
        }
        let mut trans_png = Vec::new();
        image::DynamicImage::ImageRgba8(trans)
            .write_to(
                &mut io::Cursor::new(&mut trans_png),
                image::ImageFormat::Png,
            )
            .unwrap();
        let opt_t = optimize_image_bytes_if_needed(&trans_png, "image/png", 800)
            .expect("resize transparent");
        assert_eq!(opt_t.mime, "image/png");
        assert_eq!((opt_t.width, opt_t.height), (800, 400));
    }
}
