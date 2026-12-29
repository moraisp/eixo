#!/usr/bin/env python3
"""Local & SSH asset fetcher, full-res media/PDF/HTML/Markdown/code loader, downloader, and native opener for eixo_viewer."""

import argparse
import base64
import hashlib
import json
import mimetypes
import os
import re
import shlex
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

APP_HOME = Path(os.environ.get("HERDR_APP_HOME") or (Path.home() / ".config" / "herdr-app"))
DATA_REL = Path("data/eixo_viewer")
DATA_DIR = APP_HOME / DATA_REL
NATIVE_GPUI_EXTS = {".png", ".jpg", ".jpeg", ".webp", ".gif"}
IMAGE_EXTS = {
    ".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tif", ".tiff",
    ".svg", ".ico", ".avif", ".heic", ".psd",
}
VIDEO_EXTS = {".mp4", ".mov", ".webm", ".mkv", ".m4v", ".avi", ".mpeg", ".mpg", ".gif"}
PDF_EXTS = {".pdf"}
HTML_EXTS = {".html", ".htm"}
MARKDOWN_EXTS = {".md", ".markdown", ".mdx"}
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
        files = sorted((p for p in DATA_DIR.glob("*") if p.is_file()), key=lambda p: p.stat().st_ctime, reverse=True)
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
        out["doc_kind"] = "markdown" if add_text("markdown") else "binary"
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
