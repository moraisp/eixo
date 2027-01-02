//! Ephemeral, token-authenticated HTTP media streamer for listening/watching on mobile or
//! remote browsers over Tailscale without exposing files on public interfaces.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_SHARED_ENTRIES: usize = 16;
const SHARE_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_HTTP_HEADER_BYTES: usize = 8 * 1024;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_CONNS: usize = 32;
const HEADER_READ_DEADLINE: Duration = Duration::from_secs(5);
const TAILSCALE_IP_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub(super) struct SharedMediaLink {
    pub url: String,
    pub is_tailscale: bool,
}

#[derive(Clone)]
struct SharedMediaEntry {
    path: PathBuf,
    title: String,
    kind: String,
    mime: String,
    created_at: Instant,
}

struct MediaShareServer {
    bind_ip: Ipv4Addr,
    port: u16,
    is_tailscale: bool,
    entries: Arc<Mutex<HashMap<String, SharedMediaEntry>>>,
}

static SERVER: OnceLock<Mutex<Option<MediaShareServer>>> = OnceLock::new();

pub(super) fn share_media_file(
    path: &Path,
    kind: &str,
    title: &str,
    mime: &str,
) -> Result<SharedMediaLink, String> {
    let canonical = fs::canonicalize(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    let meta =
        fs::metadata(&canonical).map_err(|e| format!("stat {}: {e}", canonical.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", canonical.display()));
    }
    let cell = SERVER.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(MediaShareServer::start()?);
    }
    let srv = guard
        .as_ref()
        .ok_or_else(|| "media server unavailable".to_string())?;
    let token = srv.register(SharedMediaEntry {
        path: canonical,
        title: title.to_string(),
        kind: kind.to_string(),
        mime: mime.to_string(),
        created_at: Instant::now(),
    });
    Ok(SharedMediaLink {
        url: format!("http://{}:{}/{token}", srv.bind_ip, srv.port),
        is_tailscale: srv.is_tailscale,
    })
}

impl MediaShareServer {
    fn start() -> Result<Self, String> {
        let (bind_ip, is_tailscale) = match detect_tailscale_ipv4() {
            Some(ip) => (ip, true),
            None => (Ipv4Addr::LOCALHOST, false),
        };
        let listener = TcpListener::bind(SocketAddrV4::new(bind_ip, 0))
            .or_else(|_| TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)))
            .map_err(|e| format!("bind media listener: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("media listener addr: {e}"))?;
        let actual_ip = match local_addr.ip() {
            std::net::IpAddr::V4(v4) => v4,
            std::net::IpAddr::V6(_) => Ipv4Addr::LOCALHOST,
        };
        let actual_is_tailscale = is_tailscale && actual_ip == bind_ip;
        let entries: Arc<Mutex<HashMap<String, SharedMediaEntry>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let entries_bg = Arc::clone(&entries);
        std::thread::Builder::new()
            .name("eixo-media-share".into())
            .spawn(move || accept_loop(listener, entries_bg, actual_is_tailscale))
            .map_err(|e| format!("spawn media listener: {e}"))?;
        Ok(Self {
            bind_ip: actual_ip,
            port: local_addr.port(),
            is_tailscale: actual_is_tailscale,
            entries,
        })
    }

    fn register(&self, entry: SharedMediaEntry) -> String {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        map.retain(|_, v| now.saturating_duration_since(v.created_at) < SHARE_TTL);
        if let Some((existing_tok, existing)) = map.iter_mut().find(|(_, v)| v.path == entry.path) {
            existing.title = entry.title;
            existing.kind = entry.kind;
            existing.mime = entry.mime;
            existing.created_at = now;
            return existing_tok.clone();
        }
        while map.len() >= MAX_SHARED_ENTRIES {
            let oldest = map
                .iter()
                .min_by_key(|(_, v)| v.created_at)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    map.remove(&k);
                }
                None => break,
            }
        }
        let token = generate_token();
        map.insert(token.clone(), entry);
        token
    }
}

fn detect_tailscale_ipv4() -> Option<Ipv4Addr> {
    if cfg!(test) {
        return None;
    }
    let mut child = Command::new("tailscale")
        .args(["ip", "-4"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + TAILSCALE_IP_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(15));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    if !status.success() {
        return None;
    }
    let mut stdout = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut stdout);
    }
    stdout
        .lines()
        .map(str::trim)
        .find_map(|line| line.parse::<Ipv4Addr>().ok())
}

fn generate_token() -> String {
    const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let mut bytes = [0u8; 8];
    let ok = File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .is_ok();
    if !ok {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let v = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64
            ^ SEQ
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ u64::from(std::process::id());
        bytes.copy_from_slice(&v.to_le_bytes());
    }
    let mut tok = String::with_capacity(bytes.len());
    for b in bytes {
        tok.push(ALPHABET[(b as usize) % ALPHABET.len()] as char);
    }
    tok
}

struct ConnGuard(Arc<AtomicUsize>);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn accept_loop(
    listener: TcpListener,
    entries: Arc<Mutex<HashMap<String, SharedMediaEntry>>>,
    is_tailscale: bool,
) {
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        let mut stream = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                // Avoid a tight CPU spin on EMFILE / ENFILE / transient accept errors.
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        let prev = active.fetch_add(1, Ordering::AcqRel);
        if prev >= MAX_CONCURRENT_CONNS {
            active.fetch_sub(1, Ordering::AcqRel);
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let _ = write_simple_response(
                &mut stream,
                "503 Service Unavailable",
                "text/plain; charset=utf-8",
                b"Too many connections\n",
                false,
            );
            continue;
        }
        let entries_conn = Arc::clone(&entries);
        let guard = ConnGuard(Arc::clone(&active));
        if std::thread::Builder::new()
            .name("eixo-media-conn".into())
            .spawn(move || {
                let _guard = guard;
                handle_connection(stream, &entries_conn, is_tailscale);
            })
            .is_err()
        {
            // Thread spawn failed; `guard` was not moved into a running thread and drops here.
            continue;
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    entries: &Mutex<HashMap<String, SharedMediaEntry>>,
    is_tailscale: bool,
) {
    let _ = stream.set_read_timeout(Some(HEADER_READ_DEADLINE));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let Some(req) = read_http_request(&mut stream) else {
        return;
    };
    if req.method != "GET" && req.method != "HEAD" {
        let _ = write_simple_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            b"Method Not Allowed\n",
            req.method == "HEAD",
        );
        return;
    }

    let path_only = req.path.split('?').next().unwrap_or("");
    let raw_parts: Vec<&str> = path_only.split('/').filter(|s| !s.is_empty()).collect();
    // Accept both short `/<token>[/media]` and legacy `/m/<token>[/media]`.
    let parts: &[&str] = match raw_parts.as_slice() {
        ["m", rest @ ..] if !rest.is_empty() => rest,
        other if !other.is_empty() => other,
        _ => {
            let _ = write_simple_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"Not Found\n",
                req.method == "HEAD",
            );
            return;
        }
    };
    let token = parts[0];
    let entry = {
        let mut map = entries.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        map.retain(|_, v| now.saturating_duration_since(v.created_at) < SHARE_TTL);
        map.get(token).cloned()
    };
    let Some(entry) = entry else {
        let _ = write_simple_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"Link expired or not found\n",
            req.method == "HEAD",
        );
        return;
    };

    let head_only = req.method == "HEAD";
    match parts.get(1).copied() {
        None => {
            let html = render_player_html(token, &entry, is_tailscale);
            let _ = write_html_response(&mut stream, html.as_bytes(), head_only);
        }
        Some("media") if parts.len() == 2 => {
            let _ = serve_media_file(&mut stream, &entry, req.range.as_deref(), head_only);
        }
        _ => {
            let _ = write_simple_response(
                &mut stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"Not Found\n",
                head_only,
            );
        }
    }
}

struct ParsedRequest {
    method: String,
    path: String,
    range: Option<String>,
}

fn read_http_request(stream: &mut TcpStream) -> Option<ParsedRequest> {
    let deadline = Instant::now() + HEADER_READ_DEADLINE;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return None;
        }
        let _ = stream.set_read_timeout(Some(rem));
        let n = match stream.read(&mut chunk) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() >= MAX_HTTP_HEADER_BYTES {
            return None;
        }
    }
    let text = std::str::from_utf8(&buf).ok()?;
    let mut lines = text.split("\r\n");
    let first = lines.next()?;
    let mut first_parts = first.split_whitespace();
    let method = first_parts.next()?.to_string();
    let path = first_parts.next()?.to_string();
    let mut range = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("range") {
                range = Some(val.trim().to_string());
            }
        }
    }
    Some(ParsedRequest {
        method,
        path,
        range,
    })
}

fn parse_byte_range(header: &str, total: u64) -> Option<(u64, u64)> {
    if total == 0 {
        return None;
    }
    let spec = header
        .trim()
        .strip_prefix("bytes=")?
        .split(',')
        .next()?
        .trim();
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = end_s.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total.saturating_sub(suffix);
        return Some((start, total - 1));
    }
    let start: u64 = start_s.trim().parse().ok()?;
    if start >= total {
        return None;
    }
    let end = if end_s.trim().is_empty() {
        total - 1
    } else {
        let parsed: u64 = end_s.trim().parse().ok()?;
        parsed.min(total - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

fn sanitize_mime(mime: &str) -> String {
    let cleaned: String = mime
        .chars()
        .filter(|c| !c.is_control() && *c != '\r' && *c != '\n')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "application/octet-stream".to_string()
    } else {
        trimmed.to_string()
    }
}

fn serve_media_file(
    stream: &mut TcpStream,
    entry: &SharedMediaEntry,
    range_header: Option<&str>,
    head_only: bool,
) -> std::io::Result<()> {
    let mut file = match File::open(&entry.path) {
        Ok(f) => f,
        Err(_) => {
            return write_simple_response(
                stream,
                "404 Not Found",
                "text/plain; charset=utf-8",
                b"File no longer available\n",
                head_only,
            );
        }
    };
    let total = file.metadata()?.len();
    let (status, start, len, content_range) = if let Some(rh) = range_header {
        match parse_byte_range(rh, total) {
            Some((s, e)) => (
                "206 Partial Content",
                s,
                e - s + 1,
                Some(format!("bytes {s}-{e}/{total}")),
            ),
            None => {
                let resp = format!(
                    "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(resp.as_bytes())?;
                return Ok(());
            }
        }
    } else {
        ("200 OK", 0, total, None)
    };

    let safe_mime = sanitize_mime(&entry.mime);
    let mut hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {safe_mime}\r\nX-Content-Type-Options: nosniff\r\nAccept-Ranges: bytes\r\nContent-Length: {len}\r\nCache-Control: private, max-age=300\r\nConnection: close\r\n"
    );
    if let Some(cr) = content_range {
        hdr.push_str(&format!("Content-Range: {cr}\r\n"));
    }
    hdr.push_str("\r\n");
    stream.write_all(hdr.as_bytes())?;
    if head_only || len == 0 {
        return Ok(());
    }

    if start > 0 {
        file.seek(SeekFrom::Start(start))?;
    }
    let mut remaining = len;
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let n = file.read(&mut buf[..to_read])?;
        if n == 0 {
            break;
        }
        stream.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    Ok(())
}

fn write_simple_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    head_only: bool,
) -> std::io::Result<()> {
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(hdr.as_bytes())?;
    if !head_only {
        stream.write_all(body)?;
    }
    Ok(())
}

fn write_html_response(
    stream: &mut TcpStream,
    body: &[u8],
    head_only: bool,
) -> std::io::Result<()> {
    let hdr = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nX-Content-Type-Options: nosniff\r\nContent-Length: {}\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; media-src 'self'; style-src 'unsafe-inline'\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(hdr.as_bytes())?;
    if !head_only {
        stream.write_all(body)?;
    }
    Ok(())
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn render_player_html(token: &str, entry: &SharedMediaEntry, is_tailscale: bool) -> String {
    let filename = entry
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("media");
    let title = escape_html(if entry.title.trim().is_empty() {
        filename
    } else {
        entry.title.as_str()
    });
    let subtitle = if is_tailscale {
        "eixo · Tailscale media stream"
    } else {
        "eixo · local media stream"
    };
    let download_name = escape_html(filename);
    let media_url = format!("/{token}/media");
    let player_tag = if entry.kind == "video" {
        format!(r#"<video controls autoplay playsinline preload="auto" src="{media_url}"></video>"#)
    } else {
        format!(r#"<audio controls autoplay playsinline preload="auto" src="{media_url}"></audio>"#)
    };
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title} — eixo</title>
<style>
  :root {{ color-scheme: dark; }}
  body {{
    margin: 0; min-height: 100vh; display: flex; align-items: center; justify-content: center;
    background: #0f172a; color: #e2e8f0; font-family: system-ui, -apple-system, sans-serif;
    padding: 20px; box-sizing: border-box;
  }}
  .card {{
    width: 100%; max-width: 520px; background: #1e293b; border: 1px solid #334155;
    border-radius: 16px; padding: 22px; box-shadow: 0 12px 32px rgba(0,0,0,0.45);
  }}
  h1 {{ margin: 0 0 6px; font-size: 1.05rem; word-break: break-word; }}
  .sub {{ margin: 0 0 18px; font-size: 0.82rem; color: #94a3b8; }}
  audio, video {{ width: 100%; border-radius: 10px; outline: none; }}
  .actions {{ margin-top: 16px; display: flex; justify-content: flex-end; }}
  a.btn {{
    display: inline-block; padding: 8px 14px; border-radius: 8px; background: #38bdf8;
    color: #0f172a; font-weight: 600; font-size: 0.85rem; text-decoration: none;
  }}
</style>
</head>
<body>
  <main class="card">
    <h1>{title}</h1>
    <p class="sub">{subtitle}</p>
    {player_tag}
    <div class="actions">
      <a class="btn" href="{media_url}" download="{download_name}">Download</a>
    </div>
  </main>
</body>
</html>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn http_get(addr: &str, path: &str, range: Option<&str>) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        let mut req = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n");
        if let Some(r) = range {
            req.push_str(&format!("Range: {r}\r\n"));
        }
        req.push_str("\r\n");
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn media_share_serves_html_player_and_byte_ranges_with_token_guard() {
        let dir = std::env::temp_dir().join(format!("eixo-media-share-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sample = dir.join("song <1>.mp3");
        fs::write(&sample, b"0123456789ABCDEF").unwrap();

        let link = share_media_file(&sample, "audio", "Song <1>", "audio/mpeg").unwrap();
        assert!(link.url.starts_with("http://127.0.0.1:"));
        assert!(
            link.url.len() <= 38,
            "stream URL must fit on one mobile line without wrapping: {}",
            link.url
        );
        let rest = link.url.strip_prefix("http://").unwrap();
        let (addr, path) = rest.split_once('/').unwrap();
        let base_path = format!("/{path}");
        let media_path = format!("{base_path}/media");

        // 1. HTML player page escapes title and points at /media.
        let page = http_get(addr, &base_path, None);
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"), "{page}");
        assert!(page.contains("Song &lt;1&gt;"), "{page}");
        assert!(
            page.contains("<audio controls autoplay playsinline"),
            "{page}"
        );

        // 2. Full media GET returns 200 + Accept-Ranges + full bytes.
        let full = http_get(addr, &media_path, None);
        assert!(full.starts_with("HTTP/1.1 200 OK\r\n"), "{full}");
        assert!(full.contains("Accept-Ranges: bytes\r\n"), "{full}");
        assert!(full.ends_with("\r\n\r\n0123456789ABCDEF"), "{full}");

        // 3. Partial Range request returns 206 + Content-Range + exact slice (required by iOS Safari).
        let partial = http_get(addr, &media_path, Some("bytes=4-9"));
        assert!(
            partial.starts_with("HTTP/1.1 206 Partial Content\r\n"),
            "{partial}"
        );
        assert!(
            partial.contains("Content-Range: bytes 4-9/16\r\n"),
            "{partial}"
        );
        assert!(partial.ends_with("\r\n\r\n456789"), "{partial}");

        // 4. Unknown token returns 404.
        let missing = http_get(addr, "/m/deadbeef00000000deadbeef00000000/media", None);
        assert!(
            missing.starts_with("HTTP/1.1 404 Not Found\r\n"),
            "{missing}"
        );

        // 5. HEAD returns headers without body and includes nosniff; POST returns 405.
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(format!("HEAD {media_path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .unwrap();
        let mut head = String::new();
        s.read_to_string(&mut head).unwrap();
        assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
        assert!(
            head.contains("X-Content-Type-Options: nosniff\r\n"),
            "{head}"
        );
        assert!(head.ends_with("\r\n\r\n"), "{head}");

        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(format!("POST {base_path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
            .unwrap();
        let mut post = String::new();
        s.read_to_string(&mut post).unwrap();
        assert!(
            post.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"),
            "{post}"
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parse_byte_range_handles_edge_cases() {
        assert_eq!(parse_byte_range("bytes=0-3", 16), Some((0, 3)));
        assert_eq!(parse_byte_range("bytes=4-", 16), Some((4, 15)));
        assert_eq!(parse_byte_range("bytes=-4", 16), Some((12, 15)));
        assert_eq!(parse_byte_range("bytes=-99", 16), Some((0, 15)));
        assert_eq!(parse_byte_range("bytes=0-999", 16), Some((0, 15)));
        assert_eq!(parse_byte_range("bytes=16-", 16), None);
        assert_eq!(parse_byte_range("bytes=8-4", 16), None);
        assert_eq!(parse_byte_range("bytes=-0", 16), None);
        assert_eq!(parse_byte_range("bytes=0-0", 0), None);
        assert_eq!(parse_byte_range("items=0-3", 16), None);
    }

    #[test]
    fn sanitize_mime_strips_header_injection() {
        assert_eq!(
            sanitize_mime("audio/mpeg\r\nX-Injected: 1"),
            "audio/mpegX-Injected: 1"
        );
        assert_eq!(sanitize_mime("  \r\n "), "application/octet-stream");
    }
}
