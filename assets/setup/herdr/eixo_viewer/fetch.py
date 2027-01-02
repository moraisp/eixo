#!/usr/bin/env python3
"""Local & SSH asset fetcher, full-res media/PDF/HTML/Markdown/code loader, downloader, and native opener for eixo_viewer."""

import argparse
import base64
import contextlib
import hashlib
import json
import mimetypes
import os
import re
import shlex
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
from pathlib import Path
try:
    import fcntl
except ImportError:
    fcntl = None

APP_HOME = Path(os.environ.get("HERDR_APP_HOME") or (Path.home() / ".config" / "herdr-app"))
DATA_REL = Path("data/eixo_viewer")
DATA_DIR = APP_HOME / DATA_REL
AUDIO_STATE_FILE = DATA_DIR / ".audio-player.json"
AUDIO_PLAYER_NAMES = {"ffplay", "mpv", "pw-play", "paplay", "afplay", "aplay"}
NATIVE_GPUI_EXTS = {".png", ".jpg", ".jpeg", ".webp", ".gif"}
IMAGE_EXTS = {
    ".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tif", ".tiff",
    ".svg", ".ico", ".avif", ".heic", ".psd",
}
VIDEO_EXTS = {".mp4", ".mov", ".webm", ".mkv", ".m4v", ".avi", ".mpeg", ".mpg", ".gif"}
AUDIO_EXTS = {".wav", ".mp3", ".ogg", ".flac", ".m4a", ".aac", ".opus"}
PDF_EXTS = {".pdf"}
HTML_EXTS = {".html", ".htm"}
MARKDOWN_EXTS = {".md", ".markdown", ".mdx"}
MERMAID_EXTS = {".mmd", ".mermaid"}
CHUNK_BYTES = 4_000_000  # ~5.33 MB base64, safely under hc exec's 8 MiB stdout cap
MAX_VIDEO_FRAMES = 720
MAX_VIDEO_FPS = 60.0
MAX_VIDEO_DIM = 1920
PDF_DPI = 220
MAX_TEXT_BYTES = 512 * 1024

LANG_MAP = {
    "rs": "rust",
    "py": "python",
    "pyi": "python",
    "ts": "js",
    "tsx": "js",
    "mts": "js",
    "cts": "js",
    "js": "js",
    "jsx": "js",
    "mjs": "js",
    "cjs": "js",
    "json": "json",
    "jsonc": "json",
    "toml": "yaml",
    "yaml": "yaml",
    "yml": "yaml",
    "md": "markdown",
    "markdown": "markdown",
    "mdx": "markdown",
    "html": "html",
    "htm": "html",
    "svelte": "html",
    "vue": "html",
    "xml": "xml",
    "svg": "xml",
    "css": "css",
    "scss": "css",
    "sh": "bash",
    "bash": "bash",
    "zsh": "bash",
    "fish": "bash",
    "c": "c",
    "h": "c",
    "cc": "cpp",
    "cpp": "cpp",
    "cxx": "cpp",
    "hpp": "cpp",
    "go": "go",
    "sql": "sql",
    "lua": "lua",
    "rb": "ruby",
    "java": "java",
    "kt": "kotlin",
    "swift": "swift",
    "diff": "diff",
    "patch": "diff",
}


def _find_hc() -> str:
    found = shutil.which("hc")
    if found:
        return found
    for cand in (
        "/usr/bin/hc",
        "/usr/local/bin/hc",
        "/usr/sbin/hc",
        "/opt/homebrew/bin/hc",
        str(Path.home() / ".local/bin/hc"),
    ):
        if os.path.isfile(cand) and os.access(cand, os.X_OK):
            return cand
    return "hc"


HC = _find_hc()


def _run(*cmd, timeout: int = 30) -> subprocess.CompletedProcess:
    return subprocess.run(
        cmd,
        check=True,
        timeout=timeout,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
    )


def _safe_magick_path(path: Path) -> bool:
    s = str(path)
    return bool(s) and not s.startswith(("-", "@")) and not any(c in s for c in ":[]")


def _probe_dims(path: Path) -> tuple:
    suf = path.suffix.lower()
    if suf == ".png":
        try:
            with open(path, "rb") as f:
                head = f.read(24)
            if len(head) >= 24 and head[:8] == b"\x89PNG\r\n\x1a\n":
                return struct.unpack(">II", head[16:24])
        except OSError:
            pass
    if _safe_magick_path(path):
        try:
            out = _run("magick", "identify", "-format", "%w %h", f"{path}[0]", timeout=10).stdout.strip().split()
            if len(out) >= 2:
                return (int(out[0]), int(out[1]))
        except Exception:
            pass
    try:
        from PIL import Image
        with Image.open(path) as im:
            return im.size
    except Exception:
        return (0, 0)


def _remote_stat(machine: str, remote_path: str) -> dict:
    code = (
        "import json, os, sys; p = os.path.expanduser(sys.argv[1]); "
        "st = os.stat(p) if os.path.isfile(p) else None; "
        "print(json.dumps({'ok': bool(st), 'size': st.st_size, 'mtime_ns': st.st_mtime_ns, 'name': os.path.basename(p), 'resolved': os.path.realpath(p)} if st else {'ok': False, 'error': 'file not found'}))"
    )
    res = _run(HC, "exec", "--on", machine, "--timeout", "15", "--", "python3", "-c", code, remote_path, timeout=20)
    return json.loads(res.stdout)


def _remote_fetch(machine: str, remote_path: str, dst: Path, total_size: int) -> None:
    code = (
        "import base64, os, sys; p, off, n = os.path.expanduser(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3]); "
        "f = open(p, 'rb'); f.seek(off); data = f.read(n); f.close(); "
        "sys.stdout.write(base64.b64encode(data).decode('ascii'))"
    )
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    tmp = dst.with_suffix(f"{dst.suffix}.{os.getpid()}.tmp")
    try:
        with open(tmp, "wb") as out:
            offset = 0
            while offset < total_size or (total_size == 0 and offset == 0):
                res = _run(
                    HC, "exec", "--on", machine, "--timeout", "30", "--",
                    "python3", "-c", code, remote_path, str(offset), str(CHUNK_BYTES),
                    timeout=35,
                )
                chunk = base64.b64decode(res.stdout)
                if not chunk:
                    break
                out.write(chunk)
                offset += len(chunk)
                if len(chunk) < CHUNK_BYTES:
                    break
        os.replace(tmp, dst)
    except Exception:
        tmp.unlink(missing_ok=True)
        raise


def _materialize_file(path_str: str, machine: str = None) -> tuple:
    """Ensure local copy under DATA_DIR. Returns (orig_local_path, display_name, byte_size)."""
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    if machine:
        info = _remote_stat(machine, path_str)
        if not info.get("ok"):
            raise FileNotFoundError(f"{machine}:{path_str}: {info.get('error', 'not found')}")
        size = int(info["size"])
        mtime_ns = int(info["mtime_ns"])
        name = Path(info.get("name") or Path(path_str).name or "file").name
        ext = Path(name).suffix.lower() or ".bin"
        key = hashlib.sha1(f"{machine}|{path_str}|{mtime_ns}|{size}".encode()).hexdigest()[:20]
        cached = DATA_DIR / f"rem-{key}{ext}"
        if not cached.is_file() or cached.stat().st_size != size:
            _remote_fetch(machine, path_str, cached, size)
        return (cached, name, size)

    src = Path(os.path.expanduser(path_str))
    if not src.is_file():
        raise FileNotFoundError(f"file not found: {src}")
    st = src.stat()
    ext = src.suffix.lower() or ".bin"
    key = hashlib.sha1(f"local|{src.resolve()}|{st.st_mtime_ns}|{st.st_size}".encode()).hexdigest()[:20]
    cached = DATA_DIR / f"loc-{key}{ext}"
    if not cached.is_file():
        tmp = cached.with_suffix(f"{ext}.{os.getpid()}.tmp")
        try:
            os.link(src.resolve(), tmp)
        except OSError:
            shutil.copy2(src, tmp)
        os.replace(tmp, cached)
    return (cached, src.name, st.st_size)


def _display_asset(local_file: Path) -> Path:
    """Return a GPUI-renderable image path inside DATA_DIR (passes PNG/JPG/WebP/GIF through untouched)."""
    if local_file.suffix.lower() in NATIVE_GPUI_EXTS:
        return local_file
    disp = local_file.with_suffix(".disp.png")
    if disp.is_file():
        return disp
    tmp = disp.with_suffix(f".{os.getpid()}.tmp.png")
    try:
        if local_file.suffix.lower() == ".svg":
            _run("rsvg-convert", "-o", str(tmp), str(local_file), timeout=20)
        elif _safe_magick_path(local_file):
            _run("magick", f"{local_file}[0]", "-auto-orient", "+repage", "png:" + str(tmp), timeout=30)
        else:
            return local_file
        os.replace(tmp, disp)
        return disp
    except Exception:
        tmp.unlink(missing_ok=True)
        return local_file


def _sans_font() -> str:
    try:
        return _run("fc-match", "-f", "%{file}", "sans", timeout=5).stdout.strip()
    except Exception:
        return ""


def _build_fullres_side(before_local: Path, after_local: Path, label_b: str = "BEFORE", label_a: str = "AFTER") -> Path:
    """Stitch full-resolution original Before & After side-by-side without downscaling or quantizing."""
    sb, sa = before_local.stat(), after_local.stat()
    key = hashlib.sha1(
        f"fullside|{before_local.name}|{sb.st_mtime_ns}|{sb.st_size}|{after_local.name}|{sa.st_mtime_ns}|{sa.st_size}".encode()
    ).hexdigest()[:20]
    out = DATA_DIR / f"side-{key}.png"
    if out.is_file():
        return out

    bw, bh = _probe_dims(before_local)
    aw, ah = _probe_dims(after_local)
    inner_h = max(bh, ah, 64)
    bar_h = max(28, min(64, int(round(inner_h * 0.035))))
    pt = max(14, min(36, int(round(bar_h * 0.56))))
    gap = max(6, min(16, int(round(max(bw, aw, 400) * 0.008))))
    font = _sans_font()
    font_args = ("-font", font) if font else ()

    bp = DATA_DIR / f"side-bp-{key}.{os.getpid()}.png"
    ap = DATA_DIR / f"side-ap-{key}.{os.getpid()}.png"
    tmp = out.with_suffix(f".{os.getpid()}.tmp.png")
    try:
        for src, dst, tag, color in (
            (before_local, bp, label_b, "#f38ba8"),
            (after_local, ap, label_a, "#a6e3a1"),
        ):
            w, _ = _probe_dims(src)
            panel_w = max(w, 64)
            _run(
                "magick", f"{src}[0]", "-auto-orient", "+repage",
                "-background", "#1e1e2e", "-gravity", "center", "-extent", f"{panel_w}x{inner_h}",
                "-gravity", "northwest", "-background", "#181825", "-splice", f"0x{bar_h}",
                *font_args, "-fill", color, "-pointsize", str(pt),
                "-annotate", f"+12+{max(4, (bar_h - pt) // 2)}", tag,
                "+repage", "png:" + str(dst),
                timeout=45,
            )
        _run(
            "magick", str(bp), "-size", f"{gap}x{inner_h + bar_h}", "xc:#313244", str(ap),
            "+append", "+repage", "png:" + str(tmp),
            timeout=45,
        )
        os.replace(tmp, out)
        return out
    finally:
        bp.unlink(missing_ok=True)
        ap.unlink(missing_ok=True)
        tmp.unlink(missing_ok=True)


def _probe_video(src: Path) -> dict:
    out = _run(
        "ffprobe", "-v", "error", "-select_streams", "v:0",
        "-show_entries", "stream=width,height,r_frame_rate:format=duration",
        "-of", "json", str(src), timeout=15,
    ).stdout
    data = json.loads(out)
    streams = data.get("streams") or []
    if not streams:
        raise ValueError(f"no video stream in {src}")
    st = streams[0]
    w, h = int(st["width"]), int(st["height"])
    num, _, den = st.get("r_frame_rate", "24/1").partition("/")
    fps = float(num) / float(den or 1) if float(den or 1) else 24.0
    dur = float((data.get("format") or {}).get("duration") or 0)
    if dur <= 0:
        dur = 3.0
    return {"width": w, "height": h, "fps": max(1.0, fps), "duration": dur}


def _count_vid_frames(vid_dir: Path) -> int:
    try:
        return sum(1 for name in os.listdir(vid_dir) if name.startswith("f_") and name.endswith(".jpg"))
    except OSError:
        return 0


def _pid_alive(pid_file: Path) -> bool:
    try:
        pid = int(pid_file.read_text().strip())
        os.kill(pid, 0)
        return True
    except (OSError, ValueError):
        return False


def _prepare_video_frames(orig_local: Path) -> dict:
    info = _probe_video(orig_local)
    play_fps = min(MAX_VIDEO_FPS, info["fps"])
    if info["duration"] * play_fps > MAX_VIDEO_FRAMES:
        play_fps = max(6.0, MAX_VIDEO_FRAMES / info["duration"])
    play_fps = round(play_fps, 2)

    st = orig_local.stat()
    key = hashlib.sha1(f"mvid3|{orig_local.name}|{st.st_mtime_ns}|{st.st_size}|{play_fps}|{MAX_VIDEO_DIM}".encode()).hexdigest()[:20]
    vid_dir = DATA_DIR / f"vid-{key}"
    vid_dir.mkdir(parents=True, exist_ok=True)
    first_frame = vid_dir / "f_00001.jpg"
    done_marker = vid_dir / ".done"
    pid_file = vid_dir / ".pid"

    scale_vf = f"scale='min({MAX_VIDEO_DIM},iw)':'min({MAX_VIDEO_DIM},ih)':force_original_aspect_ratio=decrease"
    if not first_frame.is_file():
        tmp_f1 = vid_dir / f"f1.{os.getpid()}.jpg"
        try:
            _run(
                "ffmpeg", "-nostdin", "-v", "error", "-i", str(orig_local),
                "-vf", scale_vf, "-frames:v", "1", "-q:v", "2", "-y", str(tmp_f1),
                timeout=20,
            )
            os.replace(tmp_f1, first_frame)
        finally:
            tmp_f1.unlink(missing_ok=True)

    if not done_marker.is_file() and not _pid_alive(pid_file):
        bg_vf = f"fps={play_fps},{scale_vf}"
        bg_cmd = (
            f"ffmpeg -nostdin -v error -i {shlex.quote(str(orig_local))} "
            f"-vf {shlex.quote(bg_vf)} -frames:v {MAX_VIDEO_FRAMES} -q:v 2 "
            f"-y {shlex.quote(str(vid_dir / 'f_%05d.jpg'))} "
            f"&& touch {shlex.quote(str(done_marker))}"
        )
        proc = subprocess.Popen(
            ["sh", "-c", bg_cmd],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        try:
            pid_file.write_text(str(proc.pid))
        except OSError:
            pass

    fw, fh = _probe_dims(first_frame)
    done = done_marker.is_file()
    raw_ready = _count_vid_frames(vid_dir)
    # Leave a 2-frame margin behind active ffmpeg writes so GPUI never caches a half-written JPEG.
    ready = max(1, raw_ready if done else max(1, raw_ready - 2))
    est = max(ready, min(MAX_VIDEO_FRAMES, int(round(info["duration"] * play_fps))))
    return {
        "vid_dir": str(vid_dir),
        "frames_rel_dir": str(DATA_REL / vid_dir.name),
        "rel": str(DATA_REL / vid_dir.name / "f_00001.jpg"),
        "abs": str(first_frame),
        "width": fw or info["width"],
        "height": fh or info["height"],
        "orig_width": info["width"],
        "orig_height": info["height"],
        "fps": play_fps,
        "duration": round(info["duration"], 2),
        "ready_frames": ready,
        "est_frames": est,
        "done": done,
    }


def _probe_audio(src: Path) -> dict:
    info = {
        "duration": 0.0,
        "codec": src.suffix.lower().lstrip(".") or "audio",
        "sample_rate": 0,
        "channels": 0,
        "bit_rate": 0,
    }
    try:
        out = _run(
            "ffprobe", "-v", "error", "-protocol_whitelist", "file,pipe",
            "-print_format", "json", "-show_streams", "-show_format", f"file:{src.resolve()}",
            timeout=10,
        ).stdout
        data = json.loads(out)
        streams = data.get("streams") or []
        astream = next((s for s in streams if s.get("codec_type") == "audio"), None)
        fmt = data.get("format") or {}
        dur = float(fmt.get("duration") or (astream or {}).get("duration") or 0)
        if dur > 0:
            info["duration"] = round(dur, 2)
        if astream:
            if astream.get("codec_name"):
                info["codec"] = str(astream["codec_name"])
            if astream.get("sample_rate"):
                info["sample_rate"] = int(float(astream["sample_rate"]))
            if astream.get("channels"):
                info["channels"] = int(astream["channels"])
        br = fmt.get("bit_rate") or (astream or {}).get("bit_rate")
        if br:
            info["bit_rate"] = int(float(br))
    except Exception:
        pass
    return info


def _render_audio_waveform(src: Path) -> Path | None:
    st = src.stat()
    key = hashlib.sha1(f"aud1|{src.name}|{st.st_mtime_ns}|{st.st_size}".encode()).hexdigest()[:20]
    out_png = DATA_DIR / f"aud-{key}.png"
    if out_png.is_file() and out_png.stat().st_size > 0:
        return out_png
    tmp_png = out_png.with_suffix(f".{os.getpid()}.tmp.png")
    try:
        filt = (
            "color=c=#0f172a:s=1200x260[bg];"
            "[0:a]showwavespic=s=1160x228:colors=#38bdf8|#a855f7:split_channels=1[fg];"
            "[bg][fg]overlay=20:16"
        )
        _run(
            "ffmpeg", "-nostdin", "-y", "-v", "error", "-protocol_whitelist", "file,pipe",
            "-i", f"file:{src.resolve()}", "-filter_complex", filt,
            "-frames:v", "1", "-update", "1", str(tmp_png),
            timeout=20,
        )
        if tmp_png.is_file() and tmp_png.stat().st_size > 0:
            os.replace(tmp_png, out_png)
            return out_png
    except Exception:
        pass
    finally:
        tmp_png.unlink(missing_ok=True)
    return None


def _prepare_audio(orig_local: Path) -> dict:
    info = _probe_audio(orig_local)
    wave = _render_audio_waveform(orig_local)
    w, h = _probe_dims(wave) if wave else (0, 0)
    out = {
        "audio_local": str(orig_local),
        "duration": info["duration"],
        "codec": info["codec"],
        "sample_rate": info["sample_rate"],
        "channels": info["channels"],
        "bit_rate": info["bit_rate"],
    }
    if wave and w > 0 and h > 0:
        out.update({
            "rel": str(DATA_REL / wave.name),
            "abs": str(wave),
            "width": w,
            "height": h,
        })
    else:
        out.update({"rel": "", "abs": str(orig_local), "width": 0, "height": 0})
    return out


def _pid_matches_audio_player(pid: int, expected_name: str = "") -> bool:
    if pid <= 0:
        return False
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    proc_stat = Path(f"/proc/{pid}/stat")
    if proc_stat.is_file():
        try:
            raw = proc_stat.read_text(encoding="utf-8", errors="replace")
            rparen = raw.rfind(")")
            if rparen > 0:
                rest = raw[rparen + 2:].split()
                if rest and rest[0] == "Z":
                    return False
        except OSError:
            return False
    proc_comm = Path(f"/proc/{pid}/comm")
    if proc_comm.is_file():
        try:
            comm = proc_comm.read_text(encoding="utf-8", errors="replace").strip()
            if expected_name and comm == expected_name:
                return True
            if comm in AUDIO_PLAYER_NAMES:
                return True
            # Wrapper scripts (e.g. in tests) may run under python/sh: check argv[0]/argv[1] basenames.
            raw_args = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\x00")
            basenames = {
                Path(arg.decode("utf-8", errors="replace")).name
                for arg in raw_args[:2]
                if arg
            }
            if expected_name and expected_name in basenames:
                return True
            return bool(basenames & AUDIO_PLAYER_NAMES)
        except OSError:
            return False
    try:
        out = subprocess.run(
            ["ps", "-p", str(pid), "-o", "comm="],
            capture_output=True, text=True, timeout=2, check=False,
        ).stdout.strip()
        if not out:
            return False
        base = Path(out).name
        if expected_name and base == expected_name:
            return True
        return base in AUDIO_PLAYER_NAMES
    except Exception:
        return False


@contextlib.contextmanager
def _audio_state_lock():
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    lock_path = DATA_DIR / ".audio-player.lock"
    if fcntl is None:
        yield
        return
    fd = os.open(lock_path, os.O_CREAT | os.O_RDWR, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        try:
            fcntl.flock(fd, fcntl.LOCK_UN)
        finally:
            os.close(fd)


def _read_audio_state() -> dict | None:
    try:
        if not AUDIO_STATE_FILE.is_file():
            return None
        data = json.loads(AUDIO_STATE_FILE.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else None
    except Exception:
        return None


def _write_audio_state(state: dict) -> None:
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    tmp = AUDIO_STATE_FILE.with_name(f"{AUDIO_STATE_FILE.name}.{os.getpid()}.tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    try:
        os.write(fd, (json.dumps(state) + "\n").encode("utf-8"))
    finally:
        os.close(fd)
    os.chmod(tmp, 0o600)
    os.replace(tmp, AUDIO_STATE_FILE)


def _stop_tracked_audio_player_unlocked(only_pid: int | None = None) -> bool:
    st = _read_audio_state()
    if not st:
        return False
    pid = int(st.get("pid") or 0)
    player = str(st.get("player") or "")
    if only_pid is not None and pid != only_pid:
        return False
    stopped = False
    if pid > 0 and _pid_matches_audio_player(pid, player):
        try:
            os.killpg(pid, signal.SIGTERM)
            stopped = True
        except OSError:
            try:
                os.kill(pid, signal.SIGTERM)
                stopped = True
            except OSError:
                pass
    try:
        AUDIO_STATE_FILE.unlink(missing_ok=True)
    except OSError:
        pass
    return stopped


def _stop_tracked_audio_player(only_pid: int | None = None) -> bool:
    with _audio_state_lock():
        return _stop_tracked_audio_player_unlocked(only_pid=only_pid)


def _probe_pdf_pages(pdf_local: Path) -> int:
    try:
        out = _run("pdfinfo", str(pdf_local), timeout=10).stdout
        m = re.search(r"^Pages:\s*(\d+)", out, re.MULTILINE)
        if m:
            return max(1, int(m.group(1)))
    except Exception:
        pass
    if _safe_magick_path(pdf_local):
        try:
            out = _run("magick", "identify", "-format", "%n\n", str(pdf_local), timeout=15).stdout.strip().splitlines()
            if out:
                return max(1, int(out[0]))
        except Exception:
            pass
    return 1


def _render_pdf_page(pdf_local: Path, page: int, page_count: int = None) -> dict:
    total = page_count or _probe_pdf_pages(pdf_local)
    page_clamped = max(1, min(total, int(page or 1)))
    st = pdf_local.stat()
    key = hashlib.sha1(f"pdf1|{pdf_local.name}|{st.st_mtime_ns}|{st.st_size}|{PDF_DPI}".encode()).hexdigest()[:20]
    pdf_dir = DATA_DIR / f"pdf-{key}"
    pdf_dir.mkdir(parents=True, exist_ok=True)
    out_png = pdf_dir / f"p_{page_clamped:05d}.png"
    if not out_png.is_file():
        tmp_prefix = pdf_dir / f"tmp_{page_clamped}_{os.getpid()}"
        tmp_png = Path(f"{tmp_prefix}.png")
        try:
            try:
                _run(
                    "pdftoppm", "-png", "-r", str(PDF_DPI),
                    "-f", str(page_clamped), "-l", str(page_clamped),
                    "-singlefile", str(pdf_local), str(tmp_prefix),
                    timeout=30,
                )
            except Exception:
                _run(
                    "magick", "-density", str(PDF_DPI),
                    f"{pdf_local}[{page_clamped - 1}]",
                    "-background", "white", "-alpha", "remove", "-alpha", "off",
                    "png:" + str(tmp_png),
                    timeout=30,
                )
            if not tmp_png.is_file():
                raise RuntimeError(f"failed to render PDF page {page_clamped}")
            os.replace(tmp_png, out_png)
        finally:
            tmp_png.unlink(missing_ok=True)

    w, h = _probe_dims(out_png)
    return {
        "rel": str(DATA_REL / pdf_dir.name / out_png.name),
        "abs": str(out_png),
        "pdf_local": str(pdf_local),
        "width": w,
        "height": h,
        "page": page_clamped,
        "page_count": total,
    }


# Prints a 1440x900@2x screenshot of an HTML file as base64. Runs here, or on the machine of the file.
RENDER_HTML = r"""
import base64, os, pathlib, shutil, subprocess, sys, tempfile
names = ("chromium", "chromium-browser", "google-chrome", "google-chrome-stable", "brave", "brave-browser", "microsoft-edge")
browser = next(filter(None, map(shutil.which, names)), None)
src = pathlib.Path(os.path.expanduser(sys.argv[1])).resolve()
if not browser or not src.is_file():
    sys.exit(3)
# Chromium refuses its sandbox to root, and only to root should the page run without one.
sandbox = [] if os.geteuid() else ["--no-sandbox"]
fd, out = tempfile.mkstemp(prefix="eixo-html-", suffix=".png")
os.close(fd)
profile = tempfile.mkdtemp(prefix="eixo-chrome-")
os.chmod(profile, 0o700)
try:
    for flag in ("--headless=new", "--headless"):
        subprocess.run(
            [browser, flag, *sandbox, "--disable-gpu", "--hide-scrollbars",
             "--disable-extensions", "--no-first-run",
             "--disable-background-networking", "--disable-component-update",
             "--host-resolver-rules=MAP * ~NOTFOUND",
             "--proxy-server=http://127.0.0.1:9",
             "--proxy-bypass-list=<-loopback>",
             "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
             f"--user-data-dir={profile}",
             "--window-size=1440,900",
             "--force-device-scale-factor=2", f"--screenshot={out}", src.as_uri()],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=20, check=False,
        )
        if os.path.getsize(out) > 0:
            break
    sys.stdout.write(base64.b64encode(pathlib.Path(out).read_bytes()).decode("ascii"))
finally:
    os.unlink(out)
    shutil.rmtree(profile, ignore_errors=True)
"""


def _render_html_png(local_html: Path, source: str, machine: str = None) -> Path | None:
    """Render HTML with a headless Chromium of this machine, or of the remote one the file is on."""
    st = local_html.stat()
    key = hashlib.sha1(f"html3|{local_html.name}|{st.st_mtime_ns}|{st.st_size}".encode()).hexdigest()[:20]
    out_png = DATA_DIR / f"html-{key}.png"
    if out_png.is_file():
        return out_png
    # A local file is rendered where it is, so that it finds its styles and images.
    attempts = [([sys.executable], str(local_html) if machine else source)]
    if machine:
        attempts.append(([HC, "exec", "--on", machine, "--timeout", "25", "--", "python3"], source))
    for python, path in attempts:
        try:
            png = base64.b64decode(_run(*python, "-c", RENDER_HTML, path, timeout=45).stdout)
        except Exception:
            continue
        if png:
            tmp_png = out_png.with_suffix(f".{os.getpid()}.tmp.png")
            tmp_png.write_bytes(png)
            os.replace(tmp_png, out_png)
            return out_png
    return None


def _detect_language(path: Path) -> str:
    ext = path.suffix.lower().lstrip(".")
    if ext in LANG_MAP:
        return LANG_MAP[ext]
    name = path.name.lower()
    if name in ("makefile", "gnumakefile"):
        return "makefile"
    if name == "dockerfile":
        return "dockerfile"
    return ext or "txt"


def _read_text_preview(path: Path) -> tuple:
    """Returns (text_or_none, is_binary, truncated, line_count)."""
    with open(path, "rb") as fh:
        raw = fh.read(MAX_TEXT_BYTES + 1)
    if b"\x00" in raw[:8192]:
        return (None, True, False, 0)
    truncated = len(raw) > MAX_TEXT_BYTES
    if truncated:
        raw = raw[:MAX_TEXT_BYTES]
    text = raw.decode("utf-8", errors="replace")
    line_count = text.count("\n") + (1 if text and not text.endswith("\n") else 0)
    return (text, False, truncated, line_count)


def _sweep_cache(keep: int = 40, keep_videos: int = 3, keep_pdfs: int = 6) -> None:
    try:
        # By when a file came here. Its mtime is that of the original.
        files = sorted(
            (p for p in DATA_DIR.glob("*") if p.is_file() and not p.name.startswith(".")),
            key=lambda p: p.stat().st_ctime,
            reverse=True,
        )
        for old in files[keep:]:
            old.unlink(missing_ok=True)
        vids = sorted((p for p in DATA_DIR.glob("vid-*") if p.is_dir()), key=lambda p: p.stat().st_mtime, reverse=True)
        for old_v in vids[keep_videos:]:
            shutil.rmtree(old_v, ignore_errors=True)
        pdfs = sorted((p for p in DATA_DIR.glob("pdf-*") if p.is_dir()), key=lambda p: p.stat().st_mtime, reverse=True)
        for old_p in pdfs[keep_pdfs:]:
            shutil.rmtree(old_p, ignore_errors=True)
    except OSError:
        pass


def cmd_prepare(args) -> None:
    machine = args.machine or None
    mode = args.mode or "single"
    kind = (args.kind or "").strip().lower()
    # Before anything new is there, as it must not go again before it was shown.
    _sweep_cache()

    if mode == "side" and args.before and args.after:
        b_loc, b_name, _ = _materialize_file(args.before, machine)
        a_loc, a_name, _ = _materialize_file(args.after, machine)
        side_file = _build_fullres_side(b_loc, a_loc)
        w, h = _probe_dims(side_file)
        print(json.dumps({
            "ok": True,
            "doc_kind": "image",
            "rel": str(DATA_REL / side_file.name),
            "abs": str(side_file),
            "orig_abs": str(side_file),
            "name": f"{Path(b_name).stem}_vs_{Path(a_name).stem}.png",
            "width": w,
            "height": h,
            "size": side_file.stat().st_size,
            "machine": machine,
        }))
        return

    target = args.path
    if mode == "before" and args.before:
        target = args.before
    elif mode == "after" and args.after:
        target = args.after
    if not target:
        raise ValueError("no path provided")

    suf = Path(target).suffix.lower()
    local, name, size = _materialize_file(target, machine)
    orig_abs = str(local) if machine else str(Path(os.path.expanduser(target)).resolve())
    out = {"ok": True, "orig_abs": orig_abs, "name": name, "size": size, "machine": machine}

    def add_text(language: str) -> bool:
        """False if it is no text."""
        text, is_binary, truncated, line_count = _read_text_preview(local)
        out.update({
            "text": text or "",
            "truncated": truncated,
            "line_count": line_count,
            "language": language,
        })
        return not is_binary

    if kind == "video" or (not kind and suf in VIDEO_EXTS) or (kind == "image" and suf == ".gif"):
        out.update({"doc_kind": "video", **_prepare_video_frames(local)})
    elif kind == "audio" or (not kind and suf in AUDIO_EXTS):
        out.update({"doc_kind": "audio", **_prepare_audio(local)})
    elif kind == "pdf" or suf in PDF_EXTS:
        out.update({"doc_kind": "pdf", **_render_pdf_page(local, args.page or 1)})
    elif kind == "html" or suf in HTML_EXTS:
        # The page as an image, and its source.
        add_text("html")
        snap = _render_html_png(local, target, machine)
        w, h = _probe_dims(snap) if snap else (0, 0)
        out.update({"doc_kind": "html", "has_preview": w > 0 and h > 0})
        if out["has_preview"]:
            out.update({"rel": str(DATA_REL / snap.name), "abs": str(snap), "width": w, "height": h})
    elif kind == "markdown" or suf in MARKDOWN_EXTS:
        if add_text("markdown"):
            out["doc_kind"] = "markdown"
            segs = _build_markdown_segments(out.get("text") or "")
            if segs:
                out["md_segments"] = segs
        else:
            out["doc_kind"] = "binary"
    elif kind == "mermaid" or suf in MERMAID_EXTS:
        if add_text("mermaid"):
            art_list = _render_mermaid_batch([out.get("text") or ""])
            if art_list and art_list[0] is not None:
                out["doc_kind"] = "markdown"
                out["md_segments"] = [{"type": "mermaid", "kind": art_list[0].get("kind"), "rows": art_list[0]["rows"]}]
            else:
                out["doc_kind"] = "code"
        else:
            out["doc_kind"] = "binary"
    elif kind == "image" or suf in IMAGE_EXTS:
        disp = _display_asset(local)
        w, h = _probe_dims(disp)
        out.update({"doc_kind": "image", "rel": str(DATA_REL / disp.name), "abs": str(disp), "width": w, "height": h})
    elif kind != "binary" and add_text(_detect_language(Path(name))):
        out["doc_kind"] = "code"
    else:
        mime = mimetypes.guess_type(name)[0] or "application/octet-stream"
        out.update({"doc_kind": "binary", "mime": mime})
    print(json.dumps(out))


_MERMAID_BATCH_JS = r"""
import fs from "node:fs";
import { pathToFileURL } from "node:url";

const [entry] = process.argv.slice(1);
const sources = JSON.parse(fs.readFileSync(0, "utf8"));
const mod = await import(pathToFileURL(entry).href);

const HORIZ = new Set(["─","═","┬","┴","┼","╤","╧","╪","╌","┄","━","┯","┷","┳","┻"]);
const VERT = new Set(["│","║","├","┤","┼","╟","╢","╫","┆","┊","┃","┠","┨","┣","┫"]);
const ARROW = new Set(["▼","▲","▶","◀","►","◄","◆","◇","●","×","o"]);
const SHAPE = {
  "┌": { tr: "┐", bl: "└", br: "┘", kind: "rect" },
  "╭": { tr: "╮", bl: "╰", br: "╯", kind: "round" },
  "╔": { tr: "╗", bl: "╚", br: "╝", kind: "diamond" },
};
const GROUP_TONES = ["magenta", "green", "blue", "orange", "yellow", "cyan"];
const SERIES_TONES = ["blue", "green", "magenta", "orange", "cyan", "yellow"];

function graphemes(s) {
  return [...s];
}

function renderOne(rawSrc) {
  try {
    const src = rawSrc.replace(/"([^"\n]*)"/g, (m) => m.replace(/(^|[^\\])((?:\\\\)*)\\n/g, "$1$2<br/>"));
    const art = mod.render(src);
    if (!art || !Array.isArray(art.styled) || art.styled.length === 0) return null;
    const kind = typeof mod.diagramKind === "function" ? (mod.diagramKind(src) ?? null) : null;

    const grid = art.styled.map((row) => {
      const cells = [];
      for (const span of row) {
        const cls = typeof mod.resolveClassStyle === "function" ? mod.resolveClassStyle(span.classes, art.classDefs) : null;
        for (const ch of graphemes(span.text)) {
          cells.push({
            ch,
            role: span.role,
            stroke: cls?.stroke,
            color: cls?.color,
            fill: cls?.fill,
            bold: Boolean(cls?.bold),
          });
        }
      }
      return cells;
    });

    const boxes = [];
    for (let y0 = 0; y0 < grid.length; y0++) {
      const row = grid[y0];
      for (let x0 = 0; x0 < row.length; x0++) {
        const c = row[x0];
        if (c.role !== "border" || !SHAPE[c.ch]) continue;
        const sh = SHAPE[c.ch];
        let x1 = -1;
        let topText = false;
        let topHoriz = false;
        for (let x = x0 + 1; x < row.length; x++) {
          const rc = row[x];
          if (rc.role === "border") {
            if (rc.ch === sh.tr) { x1 = x; break; }
            if (HORIZ.has(rc.ch)) { topHoriz = true; continue; }
            break;
          }
          if (rc.role === "text") { topText = true; continue; }
          break;
        }
        if (x1 <= x0 + 1 || (!topHoriz && !topText)) continue;
        let y1 = -1;
        let botText = false;
        for (let y = y0 + 1; y < grid.length; y++) {
          const lc = grid[y]?.[x0];
          const rc = grid[y]?.[x1];
          if (!lc || !rc) break;
          if (lc.role === "border" && rc.role === "border" && lc.ch === sh.bl && rc.ch === sh.br) {
            let ok = true;
            let bh = false;
            for (let x = x0 + 1; x < x1; x++) {
              const bc = grid[y]?.[x];
              if (!bc) { ok = false; break; }
              if (bc.role === "border" && HORIZ.has(bc.ch)) bh = true;
              else if (bc.role === "text") botText = true;
              else { ok = false; break; }
            }
            if (ok && (bh || botText)) y1 = y;
            break;
          }
          if (lc.role !== "border" || rc.role !== "border" || !VERT.has(lc.ch) || !VERT.has(rc.ch)) break;
        }
        if (y1 <= y0 + 1) continue;
        boxes.push({
          x0, y0, x1, y1,
          shape: sh.kind,
          hasTitle: topText || botText,
          isGroup: topText || botText,
          parent: -1,
          depth: 0,
        });
      }
    }

    for (let i = 0; i < boxes.length; i++) {
      let best = -1;
      let bestArea = Infinity;
      let depth = 0;
      for (let j = 0; j < boxes.length; j++) {
        if (i === j) continue;
        if (boxes[j].x0 < boxes[i].x0 && boxes[j].y0 < boxes[i].y0 &&
            boxes[j].x1 > boxes[i].x1 && boxes[j].y1 > boxes[i].y1) {
          depth++;
          const area = (boxes[j].x1 - boxes[j].x0) * (boxes[j].y1 - boxes[j].y0);
          if (area < bestArea) { bestArea = area; best = j; }
        }
      }
      boxes[i].depth = depth;
      if (best >= 0) {
        boxes[i].parent = best;
        boxes[best].isGroup = true;
      }
    }

    const boxTone = new Array(boxes.length).fill("blue");
    if (kind === "sequence") {
      const minY = boxes.reduce((m, b) => Math.min(m, b.y0), Infinity);
      const parts = boxes.map((b, i) => [b, i]).filter(([b]) => b.y0 === minY && !b.isGroup);
      parts.sort((a, b) => a[0].x0 - b[0].x0);
      parts.forEach(([, i], idx) => { boxTone[i] = SERIES_TONES[idx % SERIES_TONES.length]; });
      boxes.forEach((b, i) => { if (b.y0 !== minY) boxTone[i] = b.isGroup ? "magenta" : "yellow"; });
    } else {
      const groups = boxes.map((b, i) => [b, i]).filter(([b]) => b.isGroup);
      groups.sort((a, b) => a[0].depth - b[0].depth || a[0].y0 - b[0].y0 || a[0].x0 - b[0].x0);
      let slot = 0;
      for (const [b, i] of groups) {
        const pt = b.parent >= 0 ? boxTone[b.parent] : null;
        let chosen = GROUP_TONES[slot++ % GROUP_TONES.length];
        if (chosen === pt) chosen = GROUP_TONES[slot++ % GROUP_TONES.length];
        boxTone[i] = chosen;
      }
      boxes.forEach((b, i) => {
        if (b.isGroup) return;
        const pt = b.parent >= 0 ? boxTone[b.parent] : null;
        if (b.shape === "diamond") boxTone[i] = pt === "yellow" ? "orange" : "yellow";
        else if (b.shape === "round") boxTone[i] = pt === "magenta" ? "cyan" : "magenta";
        else boxTone[i] = pt === "blue" ? "cyan" : "blue";
      });
    }

    const onPerim = (b, x, y) =>
      ((y === b.y0 || y === b.y1) && x >= b.x0 && x <= b.x1) ||
      ((x === b.x0 || x === b.x1) && y >= b.y0 && y <= b.y1);
    const inside = (b, x, y) => x > b.x0 && x < b.x1 && y > b.y0 && y < b.y1;

    let pieIdx = 0;
    const rows = grid.map((row, y) => {
      const isPieSlice = kind === "pie" && row.some((c) => c.role === "edge");
      const curPie = isPieSlice ? pieIdx++ : -1;
      let vis = row.length;
      while (vis > 0) {
        const c = row[vis - 1];
        if (c.role !== "none" || c.fill || c.ch !== " ") break;
        vis--;
      }
      const spans = [];
      let prevKey = null;
      for (let x = 0; x < vis; x++) {
        const c = row[x];
        let tone = "fg";
        let bold = false;
        let italic = false;
        if (kind === "pie") {
          if (c.role === "title") { tone = "accent"; bold = true; }
          else if (c.role === "edge") tone = SERIES_TONES[curPie % SERIES_TONES.length];
          else if (c.role === "border") tone = "muted";
          else if (c.role === "edgeLabel") tone = "yellow";
          else if (c.role === "none") tone = "none";
        } else if (kind === "gitgraph") {
          if (c.role === "edge") { tone = SERIES_TONES[Math.floor(x / 2) % SERIES_TONES.length]; bold = c.ch === "●"; }
          else if (c.role === "edgeLabel") tone = "yellow";
          else if (c.role === "none") tone = "none";
        } else if (c.role === "border") {
          let bi = -1, bd = -1;
          for (let i = 0; i < boxes.length; i++) {
            if (onPerim(boxes[i], x, y) && boxes[i].depth >= bd) { bi = i; bd = boxes[i].depth; }
          }
          tone = bi >= 0 ? boxTone[bi] : "border";
        } else if (c.role === "text") {
          let titleIdx = -1;
          for (let i = 0; i < boxes.length; i++) {
            const b = boxes[i];
            if (b.isGroup && b.hasTitle && (y === b.y0 || y === b.y1) && x > b.x0 && x < b.x1) {
              titleIdx = i; break;
            }
          }
          if (titleIdx >= 0) { tone = boxTone[titleIdx]; bold = true; }
          else tone = "fg";
        } else if (c.role === "edge") {
          tone = ARROW.has(c.ch) ? "orange" : "cyan";
        } else if (c.role === "edgeLabel") {
          tone = "yellow"; italic = true;
        } else if (c.role === "title") {
          tone = "accent"; bold = true;
        } else {
          tone = "none";
        }

        const fg = c.role === "border" ? (c.stroke ?? c.color ?? null) : (c.role === "edge" ? null : (c.color ?? null));
        const bg = c.fill ?? null;
        if (c.bold) bold = true;
        const key = `${tone}|${bold ? 1 : 0}|${italic ? 1 : 0}|${fg ?? ""}|${bg ?? ""}`;
        if (key === prevKey && spans.length > 0) {
          spans[spans.length - 1].text += c.ch;
        } else {
          const sp = { text: c.ch, tone };
          if (bold) sp.bold = true;
          if (italic) sp.italic = true;
          if (fg) sp.fg = fg;
          if (bg) sp.bg = bg;
          spans.push(sp);
          prevKey = key;
        }
      }
      return spans;
    });
    return { kind, plain: art.plain, rows };
  } catch {
    return null;
  }
}

process.stdout.write(JSON.stringify(sources.map(renderOne)));
"""


def _find_lovely_mermaid() -> Path | None:
    candidates: list[Path] = []
    for env_key, sub in (
        ("EIXO_DATA_DIR", "bridge/node_modules/lovely-mermaid/dist/index.js"),
        ("XDG_DATA_HOME", "eixo/bridge/node_modules/lovely-mermaid/dist/index.js"),
    ):
        base = os.environ.get(env_key, "").strip()
        if base:
            candidates.append(Path(base) / sub)
    candidates.append(Path.home() / ".local/share/eixo/bridge/node_modules/lovely-mermaid/dist/index.js")
    eixo_bin = shutil.which("eixo")
    if eixo_bin:
        resolved = Path(eixo_bin).resolve()
        for parent in resolved.parents:
            cand = parent / "bridge/node_modules/lovely-mermaid/dist/index.js"
            candidates.append(cand)
            if len(candidates) > 12:
                break
    for cand in candidates:
        if cand.is_file():
            return cand
    return None


def _render_mermaid_batch(sources: list[str]) -> list[dict | None]:
    if not sources:
        return []
    entry = _find_lovely_mermaid()
    node = shutil.which("node")
    if not entry or not node:
        return [None] * len(sources)
    try:
        res = subprocess.run(
            [node, "--input-type=module", "-e", _MERMAID_BATCH_JS, str(entry)],
            input=json.dumps(sources),
            check=True,
            timeout=15,
            capture_output=True,
            text=True,
        )
        parsed = json.loads(res.stdout)
        if isinstance(parsed, list) and len(parsed) == len(sources):
            return parsed
    except Exception:
        pass
    return [None] * len(sources)


def _build_markdown_segments(md_text: str) -> list[dict] | None:
    """Split markdown into text and rendered Mermaid diagram segments when ```mermaid fences exist."""
    lines = md_text.splitlines(keepends=True)
    raw_segments: list[dict] = []
    md_buf: list[str] = []
    mermaid_sources: list[str] = []

    i = 0
    in_other_fence: tuple[str, int] | None = None
    while i < len(lines):
        line = lines[i]
        stripped = line.lstrip(" ")
        indent = len(line) - len(stripped)
        if in_other_fence is not None:
            ch, flen = in_other_fence
            md_buf.append(line)
            if indent <= 3 and stripped.startswith(ch * flen) and stripped.strip().strip(ch) == "":
                in_other_fence = None
            i += 1
            continue

        if indent <= 3 and (stripped.startswith("```") or stripped.startswith("~~~")):
            ch = stripped[0]
            flen = 0
            while flen < len(stripped) and stripped[flen] == ch:
                flen += 1
            info = stripped[flen:].strip().split(None, 1)
            lang = info[0].lower() if info else ""
            if lang == "mermaid":
                j = i + 1
                body: list[str] = []
                closed = False
                while j < len(lines):
                    cl = lines[j]
                    cs = cl.lstrip(" ")
                    ci = len(cl) - len(cs)
                    if ci <= 3 and cs.startswith(ch * flen) and cs.strip().strip(ch) == "":
                        closed = True
                        break
                    body.append(cl)
                    j += 1
                if closed and "".join(body).strip():
                    if md_buf:
                        raw_segments.append({"type": "markdown", "text": "".join(md_buf)})
                        md_buf = []
                    idx = len(mermaid_sources)
                    mermaid_sources.append("".join(body))
                    raw_segments.append({"type": "mermaid", "idx": idx, "raw": "".join(lines[i : j + 1])})
                    i = j + 1
                    continue
            else:
                in_other_fence = (ch, flen)
        md_buf.append(line)
        i += 1

    if not mermaid_sources:
        return None
    if md_buf:
        raw_segments.append({"type": "markdown", "text": "".join(md_buf)})

    rendered = _render_mermaid_batch(mermaid_sources)
    if not any(r is not None for r in rendered):
        return None

    # Merge any failed mermaid fences back into adjacent markdown so syntax-highlighted source still shows.
    merged: list[dict] = []
    for seg in raw_segments:
        if seg["type"] == "mermaid":
            art = rendered[seg["idx"]]
            if art is not None:
                merged.append({"type": "mermaid", "kind": art.get("kind"), "rows": art["rows"]})
                continue
            text = seg["raw"]
        else:
            text = seg["text"]
        if merged and merged[-1]["type"] == "markdown":
            merged[-1]["text"] += text
        else:
            merged.append({"type": "markdown", "text": text})
    return merged


def cmd_pdf_page(args) -> None:
    pdf_local = Path(args.src)
    if not pdf_local.is_file():
        raise FileNotFoundError(f"PDF not found: {pdf_local}")
    pmeta = _render_pdf_page(pdf_local, args.page, page_count=args.page_count or None)
    print(json.dumps({"ok": True, **pmeta}))


def cmd_video_status(args) -> None:
    vd = Path(args.dir)
    if not vd.is_dir():
        print(json.dumps({"ok": False, "error": "video dir not found"}))
        return
    done = (vd / ".done").is_file()
    raw_ready = _count_vid_frames(vd)
    ready = max(1, raw_ready if done else max(1, raw_ready - 2))
    print(json.dumps({"ok": True, "ready_frames": ready, "done": done}))


def cmd_audio_play(args) -> None:
    src = _ensure_local_src(args.src, getattr(args, "path", ""), getattr(args, "machine", ""))
    abs_str = str(src.resolve())
    start = max(0.0, float(args.start or 0.0))
    speed = max(0.5, min(2.0, float(args.speed or 1.0)))
    ss = f"{start:.2f}"

    cmd: list[str] | None = None
    player_name = ""
    ffplay = shutil.which("ffplay")
    mpv = shutil.which("mpv")
    fallback_player = next(
        (name for name in ("pw-play", "paplay", "aplay", "afplay") if shutil.which(name)),
        None,
    )
    if ffplay:
        cmd = [
            ffplay, "-nodisp", "-vn", "-autoexit", "-loglevel", "quiet",
            "-protocol_whitelist", "file,pipe",
            "-ss", ss,
        ]
        if abs(speed - 1.0) > 0.01:
            cmd.extend(["-af", f"atempo={speed:.2f}"])
        cmd.extend(["-i", f"file:{abs_str}"])
        player_name = "ffplay"
    elif mpv:
        cmd = [mpv, "--no-video", "--really-quiet", f"--start={ss}", f"--speed={speed:.2f}", "--", abs_str]
        player_name = "mpv"
    elif start < 0.5 and fallback_player:
        cand = shutil.which(fallback_player)
        if cand:
            cmd = [cand, abs_str] if fallback_player == "afplay" else [cand, "--", abs_str]
            player_name = fallback_player

    if not cmd:
        if fallback_player and start >= 0.5:
            raise RuntimeError(f"Seeking requires ffplay or mpv ({fallback_player} only plays from start)")
        raise RuntimeError("No audio player found (install ffplay or mpv)")

    with _audio_state_lock():
        _stop_tracked_audio_player_unlocked()
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        _write_audio_state({
            "pid": proc.pid,
            "player": player_name,
            "src": abs_str,
            "start": start,
            "speed": speed,
        })
    print(json.dumps({"ok": True, "pid": proc.pid, "player": player_name}))


def cmd_audio_stop(args) -> None:
    only_pid = int(args.pid) if args.pid else None
    stopped = _stop_tracked_audio_player(only_pid=only_pid)
    print(json.dumps({"ok": True, "stopped": stopped}))


def cmd_audio_status(args) -> None:
    st = _read_audio_state()
    if not st:
        print(json.dumps({"ok": True, "alive": False, "pid": 0}))
        return
    pid = int(st.get("pid") or 0)
    player = str(st.get("player") or "")
    if args.pid and pid != int(args.pid):
        print(json.dumps({"ok": True, "alive": False, "pid": pid}))
        return
    alive = _pid_matches_audio_player(pid, player)
    if not alive:
        try:
            AUDIO_STATE_FILE.unlink(missing_ok=True)
        except OSError:
            pass
    print(json.dumps({"ok": True, "alive": alive, "pid": pid}))


def _ensure_local_src(src_str: str, remote_path: str = "", machine: str = "") -> Path:
    src = Path(src_str)
    if src.is_file():
        return src
    if remote_path:
        local, _, _ = _materialize_file(remote_path, machine or None)
        return local
    raise FileNotFoundError(f"source not found: {src}")


def cmd_download(args) -> None:
    src = _ensure_local_src(args.src, getattr(args, "path", ""), getattr(args, "machine", ""))
    dl_dir = Path(args.dest_dir) if args.dest_dir else (Path.home() / "Downloads")
    dl_dir.mkdir(parents=True, exist_ok=True)
    safe_name = Path(args.name or src.name).name
    stem, suffix = Path(safe_name).stem, Path(safe_name).suffix or src.suffix
    dest = dl_dir / f"{stem}{suffix}"
    n = 2
    while dest.exists():
        dest = dl_dir / f"{stem} ({n}){suffix}"
        n += 1
    shutil.copyfile(src, dest)
    print(json.dumps({"ok": True, "dest": str(dest), "name": dest.name}))


def cmd_open_native(args) -> None:
    raw = str(args.src)
    is_url = raw.startswith("http://") or raw.startswith("https://") or raw.startswith("mailto:")
    if not is_url:
        src = _ensure_local_src(raw, getattr(args, "path", ""), getattr(args, "machine", ""))
        target = str(src.resolve())
        if not target.startswith("/"):
            raise ValueError(f"refusing non-absolute path: {target}")
    else:
        target = raw
    opener = "open" if sys.platform == "darwin" else "xdg-open"
    # `xdg-open` does not accept `--`; `target` is an absolute path (`/…`) or validated URL.
    cmd = [opener, target]
    with tempfile.TemporaryFile() as err_fh:
        proc = subprocess.Popen(
            cmd,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=err_fh,
            start_new_session=True,
        )
        try:
            rc = proc.wait(timeout=0.25)
        except subprocess.TimeoutExpired:
            rc = 0
        if rc != 0:
            err_fh.seek(0)
            detail = err_fh.read(4096).decode("utf-8", errors="replace").strip()
            first = detail.splitlines()[0] if detail else f"{opener} exited with code {rc}"
            raise RuntimeError(first)
    print(json.dumps({"ok": True, "path": target}))


def main() -> None:
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("prepare")
    p.add_argument("--path", default="")
    p.add_argument("--kind", default="")
    p.add_argument("--machine", default="")
    p.add_argument("--mode", default="single")
    p.add_argument("--before", default="")
    p.add_argument("--after", default="")
    p.add_argument("--page", type=int, default=1)
    p.set_defaults(fn=cmd_prepare)

    pp = sub.add_parser("pdf-page")
    pp.add_argument("--src", required=True)
    pp.add_argument("--page", type=int, required=True)
    pp.add_argument("--page-count", type=int, default=0)
    pp.set_defaults(fn=cmd_pdf_page)

    vs = sub.add_parser("video-status")
    vs.add_argument("--dir", required=True)
    vs.set_defaults(fn=cmd_video_status)

    ap_play = sub.add_parser("audio-play")
    ap_play.add_argument("--src", required=True)
    ap_play.add_argument("--start", type=float, default=0.0)
    ap_play.add_argument("--speed", type=float, default=1.0)
    ap_play.add_argument("--path", default="")
    ap_play.add_argument("--machine", default="")
    ap_play.set_defaults(fn=cmd_audio_play)

    ap_stop = sub.add_parser("audio-stop")
    ap_stop.add_argument("--pid", type=int, default=0)
    ap_stop.set_defaults(fn=cmd_audio_stop)

    ap_status = sub.add_parser("audio-status")
    ap_status.add_argument("--pid", type=int, default=0)
    ap_status.set_defaults(fn=cmd_audio_status)

    d = sub.add_parser("download")
    d.add_argument("--src", required=True)
    d.add_argument("--name", default="")
    d.add_argument("--dest-dir", default="")
    d.add_argument("--path", default="")
    d.add_argument("--machine", default="")
    d.set_defaults(fn=cmd_download)

    o = sub.add_parser("open-native")
    o.add_argument("--src", required=True)
    o.add_argument("--path", default="")
    o.add_argument("--machine", default="")
    o.set_defaults(fn=cmd_open_native)

    args = ap.parse_args()
    try:
        args.fn(args)
    except Exception as e:
        print(json.dumps({"ok": False, "error": str(e)}))
        sys.exit(1)


if __name__ == "__main__":
    main()
