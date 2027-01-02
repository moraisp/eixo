#!/usr/bin/env python3
"""Local Herdr (herdr-core / herdr-app) hook for eixo.

Subcommands:
  subagent <started|open|ended>
      Spawns a readonly child terminal nested under HC_TERMINAL_ID and places
      it as a pane to the right of the parent (stacking additional subagents
      downward on the right column). Clicking/opening (`open`) toggles between
      a side pane (`terminal.keep`) and the parked/hidden sub-agent under the
      parent (`terminal.park`). Kills & closes it on ended.

  bg <started|open|ended>
      Spawns a readonly child terminal nested under HC_TERMINAL_ID WITHOUT a
      split pane (hidden modal). Clicking/opening calls `terminal.peek` to show
      it over the tab. Kills & removes it on ended.

  open
      Opens images, videos, audio, before/after compares, PDFs, HTML, Markdown,
      code, and files in Herdr's `eixo_viewer` modal (local via `herdr-app do
      mod.open` or local/SSH via `hc label <tid> eixo.open=...`) and waits for
      an ACK (`eixo.ack=<seq>`). Exits 1 when unavailable or unsupported so eixo
      automatically falls back to its built-in TUI modal.

  play <path> [start_secs]
      Plays an audio file (or a video's audio track) on the focused Herdr client:
      locally when the local `herdr-app` is focused on this terminal with a real
      audio sink, or streamed over `hc exec --on <peer> -i` when a connected
      remote Herdr client is focused on it.

  watch-subagent <log_file> <title> <driver>
      Readonly live ANSI renderer for structured subagent logs.

  watch-bg <log_file> <label> <command>
      Readonly live log tailer for background processes.
"""

from __future__ import annotations

import base64
from concurrent.futures import ThreadPoolExecutor, as_completed
import fcntl
import hashlib
import json
import os
import re
import select
import shutil
import signal
import subprocess
import sys
import termios
import time
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Callable, Iterator

def _default_cache_dir() -> Path:
    explicit = os.environ.get("EIXO_CACHE_DIR", "").strip()
    if explicit:
        return Path(explicit)
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Caches" / "eixo"
    return Path(os.environ.get("XDG_CACHE_HOME") or (Path.home() / ".cache")) / "eixo"


CACHE_DIR = _default_cache_dir()
STATE_PATH = CACHE_DIR / "herdr-hook-state.json"
LOCK_PATH = CACHE_DIR / "herdr-hook.lock"
LOG_PATH = CACHE_DIR / "herdr-hook.log"
MAX_LOG_BYTES = 256 * 1024
SCRIPT_PATH = str(Path(__file__).resolve())
VIEWER_MOD = "eixo_viewer"
OPEN_LABEL = "eixo.open"
ACK_LABEL = "eixo.ack"


def find_bin(name: str) -> str:
    found = shutil.which(name)
    if found:
        return found
    candidates = [
        f"/usr/bin/{name}",
        f"/usr/local/bin/{name}",
        f"/usr/sbin/{name}",
        f"/opt/homebrew/bin/{name}",
        str(Path.home() / ".local" / "bin" / name),
    ]
    if name == "herdr-app":
        candidates.append("/Applications/Herdr.app/Contents/MacOS/herdr-app")
    for cand in candidates:
        if os.path.isfile(cand) and os.access(cand, os.X_OK):
            return cand
    return name


HC = find_bin("hc")
HERDR_APP = find_bin("herdr-app")


def log_debug(msg: str) -> None:
    try:
        CACHE_DIR.mkdir(parents=True, exist_ok=True)
        if LOG_PATH.exists() and LOG_PATH.stat().st_size > MAX_LOG_BYTES:
            LOG_PATH.write_text("", encoding="utf-8")
        ts = time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime())
        ms = int((time.time() % 1.0) * 1000)
        line = f"[{ts}.{ms:03d}] pid={os.getpid()} {msg}\n"
        fd = os.open(LOG_PATH, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
        try:
            os.write(fd, line.encode("utf-8", errors="replace"))
        finally:
            os.close(fd)
    except OSError:
        pass


RESET = "\x1b[0m"
BOLD = "\x1b[1m"
DIM = "\x1b[2m"
ITALIC = "\x1b[3m"
RED = "\x1b[31m"
GREEN = "\x1b[32m"
YELLOW = "\x1b[33m"
MAGENTA = "\x1b[35m"
CYAN = "\x1b[36m"
WHITE = "\x1b[97m"


@contextmanager
def state_lock() -> Iterator[dict[str, dict[str, Any]]]:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    with open(LOCK_PATH, "a+", encoding="utf-8") as lock_file:
        fcntl.flock(lock_file.fileno(), fcntl.LOCK_EX)
        try:
            state: dict[str, dict[str, Any]] = {}
            if STATE_PATH.exists():
                try:
                    raw = json.loads(STATE_PATH.read_text(encoding="utf-8"))
                    if isinstance(raw, dict):
                        state = raw
                except (OSError, json.JSONDecodeError):
                    state = {}
            yield state
            tmp = STATE_PATH.with_name(f"{STATE_PATH.name}.tmp-{os.getpid()}")
            fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            try:
                os.write(fd, (json.dumps(state, indent=2) + "\n").encode("utf-8"))
            finally:
                os.close(fd)
            os.chmod(tmp, 0o600)
            os.replace(tmp, STATE_PATH)
        finally:
            fcntl.flock(lock_file.fileno(), fcntl.LOCK_UN)


def make_hc_name(prefix: str, label: str, seed: str) -> str:
    digest = hashlib.sha1(seed.encode("utf-8", errors="replace")).hexdigest()[:6]
    slug = re.sub(r"[^a-z0-9]+", "-", label.lower()).strip("-")
    prefix_clean = re.sub(r"[^a-z0-9]+", "-", prefix.lower()).strip("-") or "eixo"
    # hc --name allows 1-32 chars of [a-z0-9-_]
    max_slug = max(0, 32 - len(prefix_clean) - 1 - len(digest) - 1)
    if slug and max_slug > 0:
        body = f"{prefix_clean}-{slug[:max_slug].rstrip('-')}"
    else:
        body = prefix_clean
    name = f"{body}-{digest}"
    return name[:32].rstrip("-")


def run_json(cmd: list[str], timeout: float = 5.0) -> tuple[int, Any, str]:
    try:
        proc = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        return 1, None, str(exc)
    data = None
    out = proc.stdout.strip()
    if out:
        try:
            data = json.loads(out)
        except json.JSONDecodeError:
            data = None
    return proc.returncode, data, proc.stderr.strip()


def recover_live_child(
    parent_tid: str,
    prefix: str,
    seed: str,
    expected_names: list[str],
) -> tuple[str, str]:
    """Recovers a live child terminal under `parent_tid` if the state file lost it."""
    for name in expected_names:
        if not name:
            continue
        code, data, _ = run_json([HC, "get", "--json", name])
        if (
            code == 0
            and isinstance(data, dict)
            and data.get("state") == "live"
            and data.get("parent") == parent_tid
            and isinstance(data.get("address"), str)
            and data["address"].strip()
        ):
            return data["address"].strip(), str(data.get("name") or name)

    digest = hashlib.sha1(seed.encode("utf-8", errors="replace")).hexdigest()[:6]
    prefix_clean = re.sub(r"[^a-z0-9]+", "-", prefix.lower()).strip("-") or "eixo"
    code, data, _ = run_json([HC, "ls", "--json"])
    if code == 0 and isinstance(data, dict):
        for term in data.get("terminals") or []:
            if not isinstance(term, dict):
                continue
            if term.get("state") != "live" or term.get("parent") != parent_tid:
                continue
            tname = term.get("name")
            addr = term.get("address")
            if (
                isinstance(tname, str)
                and isinstance(addr, str)
                and addr.strip()
                and tname.startswith(f"{prefix_clean}-")
                and tname.endswith(f"-{digest}")
            ):
                return addr.strip(), tname
    return "", ""


def is_live_hc(tid: str) -> bool:
    if not tid:
        return False
    code, data, _ = run_json([HC, "get", "--json", tid])
    return code == 0 and isinstance(data, dict) and data.get("state") == "live"


def kill_hc(tid: str) -> None:
    if not tid:
        return
    try:
        subprocess.run(
            [HC, "kill", tid],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=5.0,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        pass


def make_external_hc_name(item_id: str, parent_tid: str) -> str:
    clean = item_id.strip()
    if re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,31}", clean) and not is_live_hc(clean):
        return clean
    return make_hc_name("sa", clean or "agent", f"{parent_tid}:{clean}")


def external_subagent_argv(parent_tid: str, session_id: str, item_id: str, command: str) -> list[str]:
    """Runs the command of an external subagent, and tells eixo how it ended."""
    wrapper = (
        '_eixo_ended=0; '
        '_eixo_end() { '
        '[ "$_eixo_ended" = 1 ] && return; _eixo_ended=1; '
        'st="$1"; '
        '[ -n "${EIXO_TEAM_LEAD_SESSION:-}" ] && [ -n "${EIXO_SUBAGENT_ID:-}" ] || return 0; '
        '_eixo_bin=$(command -v eixo 2>/dev/null || true); '
        '[ -z "$_eixo_bin" ] && [ -x "$HOME/.local/bin/eixo" ] && _eixo_bin="$HOME/.local/bin/eixo"; '
        '[ -n "$_eixo_bin" ] && "$_eixo_bin" subagent end --session "$EIXO_TEAM_LEAD_SESSION" --id "$EIXO_SUBAGENT_ID" --status "$st" >/dev/null 2>&1 || true; '
        '}; '
        'trap \'_eixo_end cancelled; exit 130\' INT TERM HUP; '
        'sh -lc "$1"; rc=$?; '
        'if [ "$rc" -eq 0 ]; then _eixo_end completed; else _eixo_end failed; fi; '
        'exit "$rc"'
    )
    env_args = [
        f"EIXO_TEAM_LEAD_TID={parent_tid}",
        f"EIXO_TEAM_LEAD_SESSION={session_id}",
        f"EIXO_SUBAGENT_ID={item_id}",
    ]
    eixo_sock = os.environ.get("EIXO_SOCKET", "").strip()
    if eixo_sock:
        env_args.append(f"EIXO_SOCKET={eixo_sock}")
    return ["env", *env_args, "sh", "-lc", wrapper, "_", command]


def viewer_argv(*args: str) -> list[str]:
    """Runs one of this script's own viewers."""
    return [sys.executable, SCRIPT_PATH, *args]


def spawn_child(parent_tid: str, name: str, cwd: str, argv: list[str], notify: bool = False) -> str:
    """Runs a command in a terminal under the parent, and returns the terminal's address."""
    cmd = [HC, "run", "--bg", "--json", "--parent", parent_tid]
    if not notify:
        cmd.append("--no-notify")
    cmd.extend(["--rm", "--name", name])
    if cwd and os.path.isdir(cwd):
        cmd.extend(["--cwd", cwd])
    cmd.extend(["--", *argv])

    code, data, err = run_json(cmd, timeout=10.0)
    if code != 0 or not isinstance(data, dict):
        raise RuntimeError(err or f"hc run failed (exit {code})")
    address = data.get("address")
    if not isinstance(address, str) or not address.strip():
        raise RuntimeError(f"hc run returned no address: {data}")
    return address.strip()


def end_child(tid: str, ls_before: dict[str, Any] | None) -> bool:
    """Kills a terminal, and closes its pane if that stays. Returns True once gone."""
    old_pane = find_terminal_location(ls_before, tid)[2]
    log_debug(f"ended killing tid={tid} old_pane={old_pane}")
    if is_live_hc(tid):
        kill_hc(tid)
    gone, lingering_pane = wait_for_terminal_gone(tid, timeout=1.0)
    if not gone and is_live_hc(tid):
        log_debug(f"ended retrying kill for live tid={tid}")
        kill_hc(tid)
        gone, lingering_pane = wait_for_terminal_gone(tid, timeout=1.0)
    pane = lingering_pane or old_pane
    if not gone and pane:
        retry_herdr_do(["pane.close", "--pane", pane], retries=3, delay=0.05)
        gone = not is_live_hc(tid)
    return gone


def herdr_app_ls() -> dict[str, Any] | None:
    code, data, _ = run_json([HERDR_APP, "ls"])
    if code == 0 and isinstance(data, dict):
        return data
    return None


def herdr_app_status() -> dict[str, Any] | None:
    code, data, _ = run_json([HERDR_APP, "status"])
    if code == 0 and isinstance(data, dict):
        return data
    return None


def connected_remote_machines() -> list[str]:
    code, data, _ = run_json([HC, "machine", "ls", "--json"], timeout=1.5)
    if code != 0 or not isinstance(data, dict):
        return []
    names: list[str] = []
    for m in data.get("machines") or []:
        if (
            isinstance(m, dict)
            and m.get("state") == "connected"
            and not m.get("temporary")
            and isinstance(m.get("name"), str)
            and m["name"].strip()
        ):
            names.append(m["name"].strip())
    return names


def has_connected_remote_machines() -> bool:
    return bool(connected_remote_machines())


def local_core_id() -> str:
    code, data, _ = run_json([HC, "server", "status", "--json"], timeout=1.0)
    if code != 0 or not isinstance(data, dict):
        return ""
    core = data.get("core")
    if isinstance(core, dict) and isinstance(core.get("id"), str):
        return core["id"].strip()
    return ""


_REMOTE_OPEN_SNIPPET = r"""
import json, os, shutil, subprocess, sys
from pathlib import Path

core_id, tid, mod = sys.argv[1], sys.argv[2], sys.argv[3]

def find_bin(name):
    found = shutil.which(name)
    if found:
        return found
    cands = [
        f"/usr/bin/{name}",
        f"/usr/local/bin/{name}",
        f"/usr/sbin/{name}",
        f"/opt/homebrew/bin/{name}",
        str(Path.home() / ".local" / "bin" / name),
    ]
    if name == "herdr-app":
        cands.append("/Applications/Herdr.app/Contents/MacOS/herdr-app")
    for cand in cands:
        if os.path.isfile(cand) and os.access(cand, os.X_OK):
            return cand
    return name

def display_is_awake():
    if os.environ.get("HYPRLAND_INSTANCE_SIGNATURE"):
        hypr = shutil.which("hyprctl")
        if hypr:
            try:
                p = subprocess.run([hypr, "monitors", "-j"], capture_output=True, text=True, timeout=0.6, check=False)
                if p.returncode == 0 and p.stdout.strip():
                    ms = json.loads(p.stdout)
                    if isinstance(ms, list) and ms:
                        if not any(
                            isinstance(m, dict) and m.get("dpmsStatus", True) and not m.get("disabled", False)
                            for m in ms
                        ):
                            return False
            except Exception:
                pass
        pgrep = shutil.which("pgrep")
        if pgrep:
            try:
                if subprocess.run([pgrep, "-x", "hyprlock"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=0.4, check=False).returncode == 0:
                    return False
            except Exception:
                pass
    return True

def run_json(cmd, timeout=1.5):
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, check=False)
    except Exception:
        return 1, None
    if p.returncode != 0 or not p.stdout.strip():
        return p.returncode, None
    try:
        return 0, json.loads(p.stdout)
    except Exception:
        return 1, None

if not display_is_awake():
    print(json.dumps({"focused": False, "opened": False, "asleep": True}))
    sys.exit(0)

hc_bin = find_bin("hc")
app_bin = find_bin("herdr-app")
rc, st = run_json([app_bin, "status"], timeout=1.5)
if rc != 0 or not isinstance(st, dict):
    print(json.dumps({"focused": False, "opened": False}))
    sys.exit(0)

self_names = []
if core_id:
    mrc, mdata = run_json([hc_bin, "machine", "ls", "--json"], timeout=1.5)
    if mrc == 0 and isinstance(mdata, dict):
        for m in mdata.get("machines") or []:
            if isinstance(m, dict) and m.get("id") == core_id and isinstance(m.get("name"), str):
                self_names.append(m["name"])

def matches_target(addr):
    if not isinstance(addr, str) or not addr:
        return False
    if self_names:
        return any(addr == f"{n}/{tid}" for n in self_names)
    return addr.endswith(f"/{tid}")

focused_match = matches_target(st.get("agent"))
if not focused_match:
    fp = st.get("focused_pane")
    if isinstance(fp, str) and fp:
        lrc, ldata = run_json([app_bin, "ls"], timeout=1.5)
        if lrc == 0 and isinstance(ldata, dict):
            for sp in ldata.get("spaces") or []:
                for tb in sp.get("tabs") or []:
                    for tm in tb.get("terminals") or []:
                        if tm.get("pane") == fp and matches_target(tm.get("terminal")):
                            focused_match = True
                            break

if not focused_match:
    print(json.dumps({"focused": False, "opened": False}))
    sys.exit(0)

overlays = st.get("overlays") if isinstance(st.get("overlays"), list) else []
if mod in overlays:
    print(json.dumps({"focused": True, "opened": True, "already_open": True}))
    sys.exit(0)

try:
    p = subprocess.run(
        [app_bin, "do", "mod.open", "--name", mod],
        capture_output=True,
        text=True,
        timeout=2.0,
        check=False,
    )
    out = p.stdout.strip()
    data = None
    if out:
        try:
            data = json.loads(out)
        except Exception:
            data = None
    ok = p.returncode == 0 and not (isinstance(data, dict) and data.get("error"))
except Exception:
    ok = False
print(json.dumps({"focused": True, "opened": ok}))
"""


_REMOTE_FOCUS_SNIPPET = r"""
import json, os, shutil, subprocess, sys
from pathlib import Path

core_id, tid = sys.argv[1], sys.argv[2]

def find_bin(name):
    found = shutil.which(name)
    if found:
        return found
    cands = [
        f"/usr/bin/{name}",
        f"/usr/local/bin/{name}",
        f"/usr/sbin/{name}",
        f"/opt/homebrew/bin/{name}",
        str(Path.home() / ".local" / "bin" / name),
    ]
    if name == "herdr-app":
        cands.append("/Applications/Herdr.app/Contents/MacOS/herdr-app")
    for cand in cands:
        if os.path.isfile(cand) and os.access(cand, os.X_OK):
            return cand
    return name

def display_is_awake():
    if os.environ.get("HYPRLAND_INSTANCE_SIGNATURE"):
        hypr = shutil.which("hyprctl")
        if hypr:
            try:
                p = subprocess.run([hypr, "monitors", "-j"], capture_output=True, text=True, timeout=0.6, check=False)
                if p.returncode == 0 and p.stdout.strip():
                    ms = json.loads(p.stdout)
                    if isinstance(ms, list) and ms:
                        if not any(
                            isinstance(m, dict) and m.get("dpmsStatus", True) and not m.get("disabled", False)
                            for m in ms
                        ):
                            return False
            except Exception:
                pass
        pgrep = shutil.which("pgrep")
        if pgrep:
            try:
                if subprocess.run([pgrep, "-x", "hyprlock"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=0.4, check=False).returncode == 0:
                    return False
            except Exception:
                pass
    return True

def run_json(cmd, timeout=1.5):
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, check=False)
    except Exception:
        return 1, None
    if p.returncode != 0 or not p.stdout.strip():
        return p.returncode, None
    try:
        return 0, json.loads(p.stdout)
    except Exception:
        return 1, None

if not display_is_awake():
    print(json.dumps({"focused": False, "asleep": True}))
    sys.exit(0)

hc_bin = find_bin("hc")
app_bin = find_bin("herdr-app")
rc, st = run_json([app_bin, "status"], timeout=1.5)
if rc != 0 or not isinstance(st, dict):
    print(json.dumps({"focused": False}))
    sys.exit(0)

self_names = []
if core_id:
    mrc, mdata = run_json([hc_bin, "machine", "ls", "--json"], timeout=1.5)
    if mrc == 0 and isinstance(mdata, dict):
        for m in mdata.get("machines") or []:
            if isinstance(m, dict) and m.get("id") == core_id and isinstance(m.get("name"), str):
                self_names.append(m["name"])

def matches_target(addr):
    if not isinstance(addr, str) or not addr:
        return False
    if self_names:
        return any(addr == f"{n}/{tid}" for n in self_names)
    return addr.endswith(f"/{tid}")

focused_match = matches_target(st.get("agent"))
if not focused_match:
    fp = st.get("focused_pane")
    if isinstance(fp, str) and fp:
        lrc, ldata = run_json([app_bin, "ls"], timeout=1.5)
        if lrc == 0 and isinstance(ldata, dict):
            for sp in ldata.get("spaces") or []:
                for tb in sp.get("tabs") or []:
                    for tm in tb.get("terminals") or []:
                        if tm.get("pane") == fp and matches_target(tm.get("terminal")):
                            focused_match = True
                            break

print(json.dumps({"focused": bool(focused_match)}))
"""


def local_display_is_awake() -> bool:
    if os.environ.get("HYPRLAND_INSTANCE_SIGNATURE"):
        hypr = shutil.which("hyprctl")
        if hypr:
            try:
                proc = subprocess.run(
                    [hypr, "monitors", "-j"],
                    capture_output=True,
                    text=True,
                    timeout=0.6,
                    check=False,
                )
                if proc.returncode == 0 and proc.stdout.strip():
                    ms = json.loads(proc.stdout)
                    if isinstance(ms, list) and ms:
                        if not any(
                            isinstance(m, dict)
                            and m.get("dpmsStatus", True)
                            and not m.get("disabled", False)
                            for m in ms
                        ):
                            return False
            except Exception:
                pass
        pgrep = shutil.which("pgrep")
        if pgrep:
            try:
                if (
                    subprocess.run(
                        [pgrep, "-x", "hyprlock"],
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                        timeout=0.4,
                        check=False,
                    ).returncode
                    == 0
                ):
                    return False
            except Exception:
                pass
    return True


def is_remote_machine_focused(machine: str, core_id: str, tid: str, timeout: float = 1.5) -> bool:
    code, data, _ = run_json(
        [
            HC,
            "exec",
            "--on",
            machine,
            "--timeout",
            "2",
            "--",
            "python3",
            "-c",
            _REMOTE_FOCUS_SNIPPET,
            core_id,
            tid,
        ],
        timeout=timeout,
    )
    return bool(code == 0 and isinstance(data, dict) and data.get("focused"))


def find_focused_remote_machine(machines: list[str], core_id: str, tid: str) -> str | None:
    if not machines:
        return None
    if len(machines) == 1:
        return machines[0] if is_remote_machine_focused(machines[0], core_id, tid) else None
    pool = ThreadPoolExecutor(max_workers=min(4, len(machines)))
    try:
        future_map = {
            pool.submit(is_remote_machine_focused, machine, core_id, tid): machine
            for machine in machines
        }
        try:
            for fut in as_completed(future_map, timeout=1.6):
                try:
                    if fut.result():
                        return future_map[fut]
                except Exception:
                    pass
        except TimeoutError:
            pass
    finally:
        pool.shutdown(wait=False, cancel_futures=True)
    return None


def local_has_real_audio_sink() -> bool:
    if sys.platform == "darwin":
        return True
    pactl = shutil.which("pactl")
    if not pactl:
        return True
    try:
        proc = subprocess.run(
            [pactl, "info"],
            capture_output=True,
            text=True,
            timeout=1.0,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        return True
    if proc.returncode != 0:
        return True
    for line in proc.stdout.splitlines():
        if line.startswith("Default Sink:"):
            sink = line.partition(":")[2].strip()
            if not sink or sink == "auto_null" or sink == "@DEFAULT_SINK@" or sink.endswith(".null"):
                return False
            return True
    return True


def play_local_audio(abs_path: str, start_secs: float) -> int:
    start = max(0.0, start_secs)
    file_uri = f"file:{abs_path}"
    ss = f"{start:.2f}"
    ffplay = shutil.which("ffplay")
    if ffplay:
        os.execv(
            ffplay,
            [
                ffplay,
                "-nodisp",
                "-vn",
                "-autoexit",
                "-loglevel",
                "quiet",
                "-protocol_whitelist",
                "file,pipe",
                "-ss",
                ss,
                "-i",
                file_uri,
            ],
        )
    mpv = shutil.which("mpv")
    if mpv:
        os.execv(
            mpv,
            [mpv, "--no-video", "--really-quiet", f"--start={ss}", "--", abs_path],
        )
    if start < 0.5:
        for name in ("pw-play", "paplay", "aplay"):
            cand = shutil.which(name)
            if cand:
                os.execv(cand, [cand, "--", abs_path])
        afplay = shutil.which("afplay")
        if afplay:
            os.execv(afplay, [afplay, abs_path])
    return 127


_REMOTE_AUDIO_CHUNK_BYTES = 3_000_000  # ~4 MB base64, safely under hc exec's 8 MiB stdin cap

_REMOTE_AUDIO_CHECK_SNIPPET = r"""
import json, os, sys
from pathlib import Path

key, expected_size = sys.argv[1], int(sys.argv[2])
cache_base = Path(os.environ.get("XDG_CACHE_HOME") or (Path.home() / ".cache"))
cache_dir = cache_base / "eixo" / "remote-audio"
target = cache_dir / key
ok = (
    cache_dir.is_dir()
    and not cache_dir.is_symlink()
    and cache_dir.lstat().st_uid == os.getuid()
    and target.is_file()
    and not target.is_symlink()
    and target.lstat().st_uid == os.getuid()
    and target.stat().st_size == expected_size
)
print(json.dumps({"cached": ok, "path": str(target)}))
"""

_REMOTE_AUDIO_WRITE_SNIPPET = r"""
import base64, os, sys
from pathlib import Path

key, upload_id, offset, final = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4] == "1"
cache_base = Path(os.environ.get("XDG_CACHE_HOME") or (Path.home() / ".cache"))
cache_dir = cache_base / "eixo" / "remote-audio"
cache_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
if cache_dir.is_symlink() or cache_dir.lstat().st_uid != os.getuid():
    raise RuntimeError("unsafe remote audio cache dir")
os.chmod(cache_dir, 0o700)
target = cache_dir / key
part = cache_dir / f".{key}.{upload_id}.part"
raw = sys.stdin.read().strip()
data = base64.b64decode(raw) if raw else b""
flags = os.O_WRONLY | os.O_CREAT | (os.O_TRUNC if offset == 0 else os.O_APPEND)
if hasattr(os, "O_NOFOLLOW"):
    flags |= os.O_NOFOLLOW
fd = os.open(part, flags, 0o600)
try:
    os.write(fd, data)
finally:
    os.close(fd)
os.chmod(part, 0o600)
if final:
    os.replace(part, target)
    os.chmod(target, 0o600)
    files = sorted(
        (p for p in cache_dir.iterdir() if p.is_file() and not p.name.startswith(".")),
        key=lambda p: p.stat().st_mtime,
        reverse=True,
    )
    for old in files[20:]:
        try:
            old.unlink()
        except OSError:
            pass
"""


def ensure_remote_audio_cached(machine: str, abs_path: str) -> str | None:
    st = os.stat(abs_path)
    ext = Path(abs_path).suffix.lower()
    if not re.fullmatch(r"\.[a-z0-9]{1,8}", ext):
        ext = ".audio"
    key = hashlib.sha1(f"{abs_path}|{st.st_mtime_ns}|{st.st_size}".encode()).hexdigest()[:20] + ext
    code, data, err = run_json(
        [
            HC,
            "exec",
            "--on",
            machine,
            "--timeout",
            "10",
            "--",
            "python3",
            "-c",
            _REMOTE_AUDIO_CHECK_SNIPPET,
            key,
            str(st.st_size),
        ],
        timeout=12.0,
    )
    if code != 0 or not isinstance(data, dict) or not isinstance(data.get("path"), str):
        log_debug(f"play remote cache check failed machine={machine} rc={code} err={err!r}")
        return None
    remote_path = data["path"]
    if data.get("cached"):
        return remote_path

    total = st.st_size
    upload_id = f"{os.getpid()}-{int(time.time() * 1000)}"
    with open(abs_path, "rb") as fh:
        offset = 0
        while True:
            chunk = fh.read(_REMOTE_AUDIO_CHUNK_BYTES)
            next_offset = offset + len(chunk)
            is_final = next_offset >= total or not chunk
            payload = base64.b64encode(chunk).decode("ascii")
            try:
                proc = subprocess.run(
                    [
                        HC,
                        "exec",
                        "--on",
                        machine,
                        "-i",
                        "--timeout",
                        "30",
                        "--",
                        "python3",
                        "-c",
                        _REMOTE_AUDIO_WRITE_SNIPPET,
                        key,
                        upload_id,
                        str(offset),
                        "1" if is_final else "0",
                    ],
                    input=payload,
                    capture_output=True,
                    text=True,
                    timeout=35.0,
                    check=False,
                )
            except (OSError, subprocess.SubprocessError) as exc:
                log_debug(f"play remote upload error machine={machine}: {exc}")
                return None
            if proc.returncode != 0:
                log_debug(
                    f"play remote upload failed machine={machine} rc={proc.returncode} err={proc.stderr.strip()!r}"
                )
                return None
            offset = next_offset
            if is_final:
                break
    return remote_path


def play_remote_audio(machine: str, abs_path: str, start_secs: float) -> int:
    remote_path = ensure_remote_audio_cached(machine, abs_path)
    if not remote_path:
        log_debug(f"play remote upload failed, falling back to local machine={machine}")
        return play_local_audio(abs_path, start_secs)
    start = max(0.0, start_secs)
    ss = f"{start:.2f}"
    remote_player = (
        'ss="$1"; path="$2"; '
        'if command -v ffplay >/dev/null 2>&1; then '
        'exec ffplay -nodisp -vn -autoexit -loglevel error -protocol_whitelist file,pipe -ss "$ss" -i "file:$path"; '
        'elif command -v mpv >/dev/null 2>&1; then '
        'exec mpv --no-video --really-quiet --start="$ss" -- "$path"; '
        'elif command -v pw-play >/dev/null 2>&1; then '
        'exec pw-play -- "$path"; '
        'elif command -v paplay >/dev/null 2>&1; then '
        'exec paplay -- "$path"; '
        'elif command -v afplay >/dev/null 2>&1; then '
        'exec afplay "$path"; '
        'elif command -v aplay >/dev/null 2>&1; then '
        'exec aplay -q -- "$path"; '
        'else exit 127; fi'
    )
    hc_cmd = [
        HC,
        "exec",
        "--on",
        machine,
        "--timeout",
        "600",
        "--",
        "sh",
        "-c",
        remote_player,
        "_",
        ss,
        remote_path,
    ]
    log_debug(f"play remote machine={machine} start={ss} path={abs_path!r} cached={remote_path!r}")
    rem = subprocess.Popen(
        hc_cmd,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
    )

    def _stop(_sig: int, _frame: Any) -> None:
        try:
            rem.terminate()
        except OSError:
            pass

    signal.signal(signal.SIGTERM, _stop)
    signal.signal(signal.SIGINT, _stop)
    signal.signal(signal.SIGHUP, _stop)
    rem_err = b""
    try:
        _, rem_err = rem.communicate()
        rc = rem.returncode
    finally:
        if rem.poll() is None:
            try:
                rem.terminate()
                rem.wait(timeout=1.0)
            except (OSError, subprocess.SubprocessError):
                try:
                    rem.kill()
                    rem.wait(timeout=1.0)
                except (OSError, subprocess.SubprocessError):
                    pass
    if rc not in (0, -signal.SIGTERM, -signal.SIGINT, -signal.SIGHUP):
        err_line = rem_err.decode("utf-8", errors="replace").strip().splitlines()[:1]
        log_debug(f"play remote exited rc={rc} err={err_line!r}")
    return rc


def handle_play(path: str, start_raw: str = "0") -> int:
    resolved = Path(os.path.expanduser(path)).resolve()
    if not resolved.is_file():
        print(f"herdr-hook: audio file not found: {resolved}", file=sys.stderr)
        return 1
    try:
        start_secs = max(0.0, float(start_raw))
    except ValueError:
        start_secs = 0.0
    abs_path = str(resolved)
    tid = os.environ.get("HC_TERMINAL_ID", "").strip()
    if tid:
        status = herdr_app_status()
        local_focused = local_display_is_awake() and is_local_terminal_focused(status, tid)
        if local_focused and local_has_real_audio_sink():
            log_debug(f"play local (focused) tid={tid} path={abs_path!r}")
            return play_local_audio(abs_path, start_secs)
        remote_machines = connected_remote_machines()
        if remote_machines:
            core_id = local_core_id()
            peer = find_focused_remote_machine(remote_machines, core_id, tid)
            if peer:
                return play_remote_audio(peer, abs_path, start_secs)
    log_debug(f"play local (fallback) tid={tid} path={abs_path!r}")
    return play_local_audio(abs_path, start_secs)


def trigger_remote_viewer_open(machine: str, core_id: str, tid: str, timeout: float = 0.7) -> bool:
    t0 = time.monotonic()
    code, data, err = run_json(
        [
            HC,
            "exec",
            "--on",
            machine,
            "--timeout",
            "2",
            "--",
            "python3",
            "-c",
            _REMOTE_OPEN_SNIPPET,
            core_id,
            tid,
            VIEWER_MOD,
        ],
        timeout=timeout,
    )
    ms = (time.monotonic() - t0) * 1000.0
    opened = bool(code == 0 and isinstance(data, dict) and data.get("opened"))
    log_debug(
        f"remote open machine={machine} tid={tid} rc={code} {ms:.0f}ms data={data!r} err={err!r}"
    )
    return opened


def trigger_remote_viewers(machines: list[str], core_id: str, tid: str) -> bool:
    if not machines:
        return False
    if len(machines) == 1:
        return trigger_remote_viewer_open(machines[0], core_id, tid)
    opened_any = False
    pool = ThreadPoolExecutor(max_workers=min(4, len(machines)))
    try:
        futures = [
            pool.submit(trigger_remote_viewer_open, machine, core_id, tid)
            for machine in machines
        ]
        try:
            for fut in as_completed(futures, timeout=0.75):
                try:
                    if fut.result():
                        opened_any = True
                except Exception:
                    pass
        except TimeoutError:
            pass
    finally:
        pool.shutdown(wait=False, cancel_futures=True)
    return opened_any


def find_terminal_location(
    ls_data: dict[str, Any] | None, target_tid: str
) -> tuple[str | None, str | None, str | None]:
    if not ls_data or not target_tid:
        return None, None, None
    for space in ls_data.get("spaces") or []:
        space_id = space.get("id")
        for tab in space.get("tabs") or []:
            tab_id = tab.get("id")
            for term in tab.get("terminals") or []:
                if term.get("terminal") == target_tid:
                    return space_id, tab_id, term.get("pane")
    return None, None, None


def is_local_terminal_focused(status: dict[str, Any] | None, tid: str) -> bool:
    if not isinstance(status, dict) or not tid:
        return False
    if status.get("agent") == tid:
        return True
    focused_pane = status.get("focused_pane")
    if isinstance(focused_pane, str) and focused_pane:
        ls_data = herdr_app_ls()
        _, _, pane_id = find_terminal_location(ls_data, tid)
        return pane_id == focused_pane
    return False


def is_subagent_visible(
    ls_data: dict[str, Any] | None, parent_tid: str, child_tid: str
) -> bool:
    if not ls_data or not child_tid:
        return False
    for space in ls_data.get("spaces") or []:
        for tab in space.get("tabs") or []:
            for term in tab.get("terminals") or []:
                if term.get("terminal") == child_tid:
                    return True
                if term.get("terminal") == parent_tid:
                    sub_agents = term.get("sub_agents") or []
                    if child_tid in sub_agents:
                        return True
    return False


def wait_for_subagent_in_herdr(
    parent_tid: str, child_tid: str, timeout: float = 2.0
) -> dict[str, Any] | None:
    t0 = time.monotonic()
    deadline = t0 + timeout
    ls_data: dict[str, Any] | None = None
    while True:
        ls_data = herdr_app_ls()
        if is_subagent_visible(ls_data, parent_tid, child_tid):
            log_debug(
                f"wait_for_subagent_in_herdr tid={child_tid} visible after {(time.monotonic()-t0)*1000:.0f}ms"
            )
            return ls_data
        if time.monotonic() >= deadline:
            log_debug(
                f"wait_for_subagent_in_herdr tid={child_tid} TIMEOUT after {(time.monotonic()-t0)*1000:.0f}ms"
            )
            return ls_data
        time.sleep(0.04)


def wait_for_pane_materialized(
    target_tid: str, timeout: float = 2.0
) -> tuple[str | None, str | None, str | None]:
    t0 = time.monotonic()
    deadline = t0 + timeout
    while True:
        ls_data = herdr_app_ls()
        loc = find_terminal_location(ls_data, target_tid)
        if loc[2]:
            log_debug(
                f"wait_for_pane_materialized tid={target_tid} pane={loc[2]} after {(time.monotonic()-t0)*1000:.0f}ms"
            )
            return loc
        if time.monotonic() >= deadline:
            log_debug(
                f"wait_for_pane_materialized tid={target_tid} TIMEOUT after {(time.monotonic()-t0)*1000:.0f}ms"
            )
            return loc
        time.sleep(0.04)


def wait_for_terminal_gone(target_tid: str, timeout: float = 1.0) -> tuple[bool, str | None]:
    t0 = time.monotonic()
    deadline = t0 + timeout
    last_pane: str | None = None
    while True:
        live = is_live_hc(target_tid)
        ls_data = herdr_app_ls()
        _, _, pane_id = find_terminal_location(ls_data, target_tid)
        last_pane = pane_id
        if not live and not pane_id:
            log_debug(
                f"wait_for_terminal_gone tid={target_tid} gone after {(time.monotonic()-t0)*1000:.0f}ms"
            )
            return True, None
        if time.monotonic() >= deadline:
            log_debug(
                f"wait_for_terminal_gone tid={target_tid} still live={live} pane={pane_id} after {(time.monotonic()-t0)*1000:.0f}ms"
            )
            return False, last_pane
        time.sleep(0.04)


def retry_herdr_do(args: list[str], retries: int = 10, delay: float = 0.08) -> bool:
    last_err = ""
    for attempt in range(retries):
        t0 = time.monotonic()
        try:
            proc = subprocess.run(
                [HERDR_APP, "do", *args],
                capture_output=True,
                text=True,
                timeout=5.0,
                check=False,
            )
            raw_out = proc.stdout.strip()
            raw_err = proc.stderr.strip()
            code = proc.returncode
        except (OSError, subprocess.SubprocessError) as exc:
            raw_out = ""
            raw_err = str(exc)
            code = 1
        data = None
        if raw_out:
            try:
                data = json.loads(raw_out)
            except json.JSONDecodeError:
                data = None
        ms = (time.monotonic() - t0) * 1000.0
        log_debug(
            f"herdr-app do {' '.join(args)} attempt={attempt+1}/{retries} rc={code} {ms:.0f}ms out={raw_out!r} err={raw_err!r}"
        )
        if code == 0 and not (isinstance(data, dict) and data.get("error")):
            return True
        if isinstance(data, dict) and data.get("error"):
            last_err = str(data.get("error"))
        else:
            last_err = raw_err or f"exit {code}"
        if attempt + 1 < retries:
            time.sleep(delay)
    if last_err:
        print(f"herdr-hook: herdr-app do {' '.join(args)} failed: {last_err}", file=sys.stderr)
    return False


def wait_for_pane_parked(target_tid: str, timeout: float = 1.0) -> bool:
    t0 = time.monotonic()
    deadline = t0 + timeout
    while True:
        ls_data = herdr_app_ls()
        _, _, pane_id = find_terminal_location(ls_data, target_tid)
        if not pane_id:
            log_debug(
                f"wait_for_pane_parked tid={target_tid} parked after {(time.monotonic()-t0)*1000:.0f}ms"
            )
            return True
        if time.monotonic() >= deadline:
            log_debug(
                f"wait_for_pane_parked tid={target_tid} TIMEOUT pane={pane_id} after {(time.monotonic()-t0)*1000:.0f}ms"
            )
            return False
        time.sleep(0.04)


def park_subagent_pane(
    tid: str,
    parent_pane: str | None,
    parent_tab: str | None,
) -> bool:
    log_debug(f"park_subagent_pane tid={tid} parent_pane={parent_pane} parent_tab={parent_tab}")
    if not retry_herdr_do(["terminal.park", "--terminal", tid], retries=3, delay=0.05):
        return False
    wait_for_pane_parked(tid, timeout=1.0)
    if parent_pane:
        status = herdr_app_status()
        active_tab = status.get("tab") if status else None
        if not parent_tab or not active_tab or active_tab == parent_tab:
            retry_herdr_do(["pane.focus", "--pane", parent_pane], retries=3, delay=0.05)
    return True


def place_subagent_pane(
    state: dict[str, dict[str, Any]],
    parent_tid: str,
    tid: str,
    restore_focus: bool,
) -> None:
    ls_data = wait_for_subagent_in_herdr(parent_tid, tid, timeout=2.0)
    _, parent_tab, parent_pane = find_terminal_location(ls_data, parent_tid)
    if not parent_tab or not parent_pane:
        log_debug(f"place_subagent_pane abort parent_tid={parent_tid} tab={parent_tab} pane={parent_pane}")
        return

    sibling_pane: str | None = None
    sibling_tid: str | None = None
    for k, entry in state.items():
        if k == "_meta" or not isinstance(entry, dict):
            continue
        if entry.get("parent") != parent_tid or entry.get("mode") != "subagent":
            continue
        other_tid = entry.get("tid")
        if not isinstance(other_tid, str) or other_tid == tid:
            continue
        _, other_tab, other_pane = find_terminal_location(ls_data, other_tid)
        if other_tab == parent_tab and other_pane:
            sibling_tid = other_tid
            sibling_pane = other_pane

    if sibling_pane:
        log_debug(
            f"place_subagent_pane tid={tid} stacking down from sibling_tid={sibling_tid} sibling_pane={sibling_pane}"
        )
        retry_herdr_do(["pane.focus", "--pane", sibling_pane], retries=3, delay=0.05)
        ok = retry_herdr_do(["terminal.keep", "--terminal", tid, "--place", "down"])
    else:
        log_debug(
            f"place_subagent_pane tid={tid} placing right of parent_tid={parent_tid} parent_pane={parent_pane}"
        )
        retry_herdr_do(["pane.focus", "--pane", parent_pane], retries=3, delay=0.05)
        ok = retry_herdr_do(["terminal.keep", "--terminal", tid, "--place", "right"])

    if ok:
        wait_for_pane_materialized(tid, timeout=2.0)
        if restore_focus:
            retry_herdr_do(["pane.focus", "--pane", parent_pane], retries=3, delay=0.05)


def current_hook_seq() -> int:
    raw = os.environ.get("EIXO_HOOK_SEQ", "").strip()
    if raw.isdigit():
        return int(raw)
    return 0


def _ended_seq_map(state: dict[str, dict[str, Any]]) -> dict[str, dict[str, Any]]:
    meta = state.get("_meta")
    if not isinstance(meta, dict):
        meta = {}
        state["_meta"] = meta
    ended = meta.get("ended_seq")
    if not isinstance(ended, dict):
        ended = {}
        meta["ended_seq"] = ended
    return ended


def prune_ended_seq(state: dict[str, dict[str, Any]], max_age_secs: float = 300.0) -> None:
    meta = state.get("_meta")
    if not isinstance(meta, dict):
        return
    ended = meta.get("ended_seq")
    if not isinstance(ended, dict):
        return
    now = time.time()
    stale = [
        k
        for k, v in ended.items()
        if not isinstance(v, dict) or (now - float(v.get("ts", 0.0))) > max_age_secs
    ]
    for k in stale:
        ended.pop(k, None)
    if not ended:
        meta.pop("ended_seq", None)
    if not meta:
        state.pop("_meta", None)


def record_ended_seq(state: dict[str, dict[str, Any]], key: str, seq: int) -> None:
    prune_ended_seq(state)
    if seq <= 0:
        return
    ended = _ended_seq_map(state)
    prev = ended.get(key)
    prev_seq = int(prev.get("seq", 0)) if isinstance(prev, dict) else 0
    if seq >= prev_seq:
        ended[key] = {"seq": seq, "ts": time.time()}


def is_stale_start_seq(state: dict[str, dict[str, Any]], key: str, seq: int) -> bool:
    if seq <= 0:
        return False
    meta = state.get("_meta")
    if not isinstance(meta, dict):
        return False
    ended = meta.get("ended_seq")
    if not isinstance(ended, dict):
        return False
    rec = ended.get(key)
    if not isinstance(rec, dict):
        return False
    return seq <= int(rec.get("seq", 0))


def prune_dead_state_entries(
    state: dict[str, dict[str, Any]], ls_data: dict[str, Any] | None
) -> None:
    prune_ended_seq(state)
    if not ls_data:
        return
    live_tids: set[str] = set()
    for space in ls_data.get("spaces") or []:
        for tab in space.get("tabs") or []:
            for term in tab.get("terminals") or []:
                t = term.get("terminal")
                if isinstance(t, str) and t:
                    live_tids.add(t)
                for sa in term.get("sub_agents") or []:
                    if isinstance(sa, str) and sa:
                        live_tids.add(sa)
    if not live_tids:
        return
    dead_keys: list[str] = []
    for k, entry in state.items():
        if k == "_meta" or not isinstance(entry, dict):
            continue
        parent = entry.get("parent")
        tid = entry.get("tid")
        if (
            isinstance(parent, str)
            and parent not in live_tids
            and isinstance(tid, str)
            and tid not in live_tids
        ):
            dead_keys.append(k)
    for k in dead_keys:
        state.pop(k, None)


def handle_subagent(action: str) -> int:
    parent_tid = os.environ.get("HC_TERMINAL_ID", "").strip()
    if not parent_tid:
        if action == "open":
            print("herdr-hook: HC_TERMINAL_ID is unset (not running inside herdr-core)", file=sys.stderr)
            return 1
        print("closed")
        return 0

    item_id = os.environ.get("EIXO_SUBAGENT_ID", "").strip() or os.environ.get("EIXO_BG_TASK_ID", "").strip()
    if not item_id:
        return 0
    log_file = os.environ.get("EIXO_SUBAGENT_LOG_FILE", "") or os.environ.get("EIXO_BG_LOG_FILE", "")
    title = os.environ.get("EIXO_SUBAGENT_TITLE", "") or os.environ.get("EIXO_BG_LABEL", "") or "subagent"
    driver = os.environ.get("EIXO_BG_DRIVER", "") or "eixo"
    cwd = os.environ.get("EIXO_BG_CWD", "")
    session_id = os.environ.get("EIXO_BG_SESSION_ID", "").strip()
    is_external = os.environ.get("EIXO_SUBAGENT_EXTERNAL", "").strip() == "1"
    ext_command = os.environ.get("EIXO_SUBAGENT_COMMAND", "").strip()
    # An executor of an eixo team: the command only shows it, so closing the pane ends nothing.
    is_viewer = os.environ.get("EIXO_SUBAGENT_VIEWER", "").strip() == "1"
    key = f"{parent_tid}:subagent:{item_id}"
    failure = f"unknown subagent action: {action}"

    seq = current_hook_seq()
    log_debug(f"subagent action={action} seq={seq} parent={parent_tid} item_id={item_id} title={title!r}")
    with state_lock() as state:
        existing = state.get(key)
        existing_tid = existing.get("tid", "") if isinstance(existing, dict) else ""
        if not (existing_tid and is_live_hc(existing_tid)):
            seed = f"{parent_tid}:{item_id}"
            expected_names = [make_hc_name("sa", title, seed)]
            if is_external and not is_viewer:
                expected_names.insert(0, item_id.strip())
            recovered_tid, recovered_name = recover_live_child(
                parent_tid, "sa", seed, expected_names
            )
            if recovered_tid:
                existing_tid = recovered_tid
                state[key] = {
                    "tid": recovered_tid,
                    "parent": parent_tid,
                    "mode": "subagent",
                    "name": recovered_name,
                    "log_file": log_file,
                }
                log_debug(f"subagent {action} recovered live tid={recovered_tid} name={recovered_name}")

        def spawn() -> str:
            if is_external and ext_command and not is_viewer:
                name = make_external_hc_name(item_id, parent_tid)
                argv = external_subagent_argv(parent_tid, session_id, item_id, ext_command)
                tid = spawn_child(parent_tid, name, cwd, argv, notify=True)
            else:
                name = make_hc_name("sa", title, f"{parent_tid}:{item_id}")
                if is_viewer and ext_command:
                    argv = ["sh", "-c", ext_command]
                else:
                    argv = viewer_argv("watch-subagent", log_file, title, driver)
                tid = spawn_child(parent_tid, name, cwd, argv)
            log_debug(f"subagent {action} spawned tid={tid} name={name} external={is_external}")
            state[key] = {
                "tid": tid,
                "parent": parent_tid,
                "mode": "subagent",
                "name": name,
                "log_file": log_file,
            }
            return tid

        if action == "ended":
            prev_entry = state.pop(key, None)
            record_ended_seq(state, key, seq)
            ls_before = herdr_app_ls()
            prune_dead_state_entries(state, ls_before)
            if existing_tid:
                _, parent_tab, parent_pane = find_terminal_location(ls_before, parent_tid)
                status = herdr_app_status()
                active_tab = status.get("tab") if status else None
                if not end_child(existing_tid, ls_before) and isinstance(prev_entry, dict):
                    state[key] = prev_entry
                if parent_pane and parent_tab and active_tab == parent_tab:
                    retry_herdr_do(["pane.focus", "--pane", parent_pane], retries=3, delay=0.05)
            print("closed")
            return 0

        if action == "started":
            if is_stale_start_seq(state, key, seq):
                log_debug(f"subagent started skipped (stale seq={seq}) key={key}")
                print("closed")
                return 0
            if existing_tid and is_live_hc(existing_tid):
                log_debug(f"subagent started skipped (already live) tid={existing_tid}")
                pane_id = find_terminal_location(herdr_app_ls(), existing_tid)[2]
                print("open" if pane_id else "closed")
                return 0
            tid = spawn()
            status = herdr_app_status()
            parent_tab = find_terminal_location(herdr_app_ls(), parent_tid)[1]
            active_tab = status.get("tab") if status else None
            if active_tab and parent_tab and active_tab == parent_tab:
                place_subagent_pane(state, parent_tid, tid, restore_focus=True)
                pane_id = find_terminal_location(herdr_app_ls(), tid)[2]
                print("open" if pane_id else "closed")
            else:
                log_debug(
                    f"subagent started NOT placing pane because active_tab={active_tab} != parent_tab={parent_tab}"
                )
                print("closed")
            return 0

        if action == "open":
            if existing_tid and is_live_hc(existing_tid):
                ls_before = herdr_app_ls()
                _, tid_tab, pane_id = find_terminal_location(ls_before, existing_tid)
                if pane_id:
                    _, parent_tab, parent_pane = find_terminal_location(ls_before, parent_tid)
                    if not parent_tab or tid_tab == parent_tab:
                        if park_subagent_pane(existing_tid, parent_pane, parent_tab):
                            print("closed")
                            return 0
                        return 1
                    if retry_herdr_do(["pane.focus", "--pane", pane_id], retries=3, delay=0.05):
                        print("open")
                        return 0
                    return 1
                tid = existing_tid
            else:
                tid = spawn()
            place_subagent_pane(state, parent_tid, tid, restore_focus=False)
            pane_id = find_terminal_location(herdr_app_ls(), tid)[2]
            if not pane_id:
                failure = "Herdr did not open a pane for it"
            elif retry_herdr_do(["pane.focus", "--pane", pane_id], retries=3, delay=0.05):
                print("open")
                return 0
            else:
                return 1

    print(f"herdr-hook: {failure}", file=sys.stderr)
    return 1


def handle_bg(action: str) -> int:
    if os.environ.get("EIXO_BG_KIND", "").strip() == "subagent":
        return 1 if action == "open" else 0

    parent_tid = os.environ.get("HC_TERMINAL_ID", "").strip()
    if not parent_tid:
        if action == "open":
            print("herdr-hook: HC_TERMINAL_ID is unset (not running inside herdr-core)", file=sys.stderr)
            return 1
        return 0

    task_id = os.environ.get("EIXO_BG_TASK_ID", "").strip()
    if not task_id:
        return 0
    log_file = os.environ.get("EIXO_BG_LOG_FILE", "")
    label = os.environ.get("EIXO_BG_LABEL", "") or "background task"
    command = os.environ.get("EIXO_BG_COMMAND", "")
    cwd = os.environ.get("EIXO_BG_CWD", "")
    key = f"{parent_tid}:bg:{task_id}"

    seq = current_hook_seq()
    log_debug(f"bg action={action} seq={seq} parent={parent_tid} task_id={task_id} label={label!r}")
    with state_lock() as state:
        existing = state.get(key)
        existing_tid = existing.get("tid", "") if isinstance(existing, dict) else ""
        if not (existing_tid and is_live_hc(existing_tid)):
            seed = f"{parent_tid}:{task_id}"
            expected_names = [make_hc_name("bg", label, seed)]
            recovered_tid, recovered_name = recover_live_child(
                parent_tid, "bg", seed, expected_names
            )
            if recovered_tid:
                existing_tid = recovered_tid
                state[key] = {
                    "tid": recovered_tid,
                    "parent": parent_tid,
                    "mode": "bg",
                    "name": recovered_name,
                    "log_file": log_file,
                }
                log_debug(f"bg {action} recovered live tid={recovered_tid} name={recovered_name}")

        # Hidden until it is opened, so there is no `terminal.keep` or `terminal.peek` here.
        def spawn() -> str:
            name = make_hc_name("bg", label, f"{parent_tid}:{task_id}")
            tid = spawn_child(parent_tid, name, cwd, viewer_argv("watch-bg", log_file, label, command))
            log_debug(f"bg {action} spawned tid={tid} name={name}")
            state[key] = {
                "tid": tid,
                "parent": parent_tid,
                "mode": "bg",
                "name": name,
                "log_file": log_file,
            }
            return tid

        if action == "ended":
            prev_entry = state.pop(key, None)
            record_ended_seq(state, key, seq)
            ls_before = herdr_app_ls()
            prune_dead_state_entries(state, ls_before)
            if existing_tid and not end_child(existing_tid, ls_before) and isinstance(prev_entry, dict):
                state[key] = prev_entry
            return 0

        if action == "started":
            if is_stale_start_seq(state, key, seq):
                log_debug(f"bg started skipped (stale seq={seq}) key={key}")
                return 0
            if existing_tid and is_live_hc(existing_tid):
                log_debug(f"bg started skipped (already live) tid={existing_tid}")
                return 0
            spawn()
            return 0

        if action == "open":
            tid = existing_tid
            if not (tid and is_live_hc(tid)):
                tid = spawn()
                wait_for_subagent_in_herdr(parent_tid, tid, timeout=1.5)
            return 0 if retry_herdr_do(["terminal.peek", "--terminal", tid]) else 1

    print(f"herdr-hook: unknown bg action: {action}", file=sys.stderr)
    return 1


def emit_osc7501(state: str, app: str = "", title: str = "") -> None:
    if state == "clear":
        sys.stdout.write("\x1b]7501;state=clear\x1b\\")
        sys.stdout.flush()
        return
    parts = [f"state={state}"]
    if app:
        clean_app = re.sub(r"[^a-zA-Z0-9._-]", "", app)
        if clean_app:
            parts.append(f"app={clean_app}")
    if title:
        clean_title = " ".join(title.splitlines()).strip()[:120]
        if clean_title:
            b64 = base64.b64encode(clean_title.encode("utf-8")).decode("ascii")
            parts.append(f"title={b64}")
    sys.stdout.write(f"\x1b]7501;{':'.join(parts)}\x1b\\")
    sys.stdout.flush()


@contextmanager
def readonly_tty() -> Iterator[bool]:
    if not sys.stdin.isatty():
        yield False
        return
    fd = sys.stdin.fileno()
    old = None
    try:
        old = termios.tcgetattr(fd)
        new = termios.tcgetattr(fd)
        new[3] = new[3] & ~(termios.ECHO | termios.ICANON)
        new[6][termios.VMIN] = 0
        new[6][termios.VTIME] = 0
        termios.tcsetattr(fd, termios.TCSADRAIN, new)
        yield True
    except termios.error:
        yield False
    finally:
        if old is not None:
            try:
                termios.tcsetattr(fd, termios.TCSADRAIN, old)
            except termios.error:
                pass


def quit_pressed(has_tty: bool) -> bool:
    if not has_tty:
        return False
    try:
        ready, _, _ = select.select([sys.stdin], [], [], 0)
        if not ready:
            return False
        data = os.read(sys.stdin.fileno(), 64)
        return b"q" in data or b"Q" in data
    except OSError:
        return False


def style_inline_markdown(text: str) -> str:
    text = re.sub(r"`([^`]+)`", lambda m: f"{CYAN}{m.group(1)}{RESET}", text)
    text = re.sub(r"\*\*([^*]+)\*\*", lambda m: f"{BOLD}{WHITE}{m.group(1)}{RESET}", text)
    return text


def format_subagent_ansi(raw: str, title: str) -> str:
    lines_out: list[str] = []
    if not raw.strip():
        lines_out.append(f"{BOLD}{MAGENTA}● {title}{RESET}")
        lines_out.append(f"{DIM}{ITALIC}  waiting for subagent output… (read-only · press q to close){RESET}")
        return "\n".join(lines_out) + "\n"

    for line in raw.splitlines():
        stripped = line.lstrip()
        if stripped.startswith("=== Subagent:") or stripped.startswith("● "):
            lines_out.append(f"{BOLD}{MAGENTA}{line}{RESET}")
        elif stripped.startswith("> ") or stripped.startswith("› "):
            lines_out.append(f"{DIM}{ITALIC}{line}{RESET}")
        elif stripped.startswith("├─ ") or stripped.startswith("└─ "):
            prefix = line[:3]
            rest = line[3:]
            if rest.startswith("◇ "):
                lines_out.append(f"{DIM}{prefix}{ITALIC}{rest}{RESET}")
            elif rest.startswith("✗ "):
                lines_out.append(f"{DIM}{prefix}{RESET}{BOLD}{RED}{rest}{RESET}")
            elif rest.startswith("⠋ "):
                lines_out.append(f"{DIM}{prefix}{RESET}{BOLD}{CYAN}{rest}{RESET}")
            elif rest.startswith("✓ "):
                lines_out.append(f"{DIM}{prefix}{RESET}{GREEN}{rest}{RESET}")
            else:
                lines_out.append(f"{DIM}{prefix}{RESET}{rest}")
        elif stripped.startswith("│"):
            lines_out.append(f"{DIM}{line}{RESET}")
        elif stripped.startswith("◇ "):
            lines_out.append(f"{DIM}{ITALIC}{line}{RESET}")
        elif stripped.startswith("✗ "):
            lines_out.append(f"{BOLD}{RED}{line}{RESET}")
        elif stripped.startswith("⠋ "):
            lines_out.append(f"{BOLD}{CYAN}{line}{RESET}")
        elif stripped.startswith("✓ "):
            lines_out.append(f"{GREEN}{line}{RESET}")
        elif re.match(r"^#{1,6}\s+", stripped):
            lines_out.append(f"{BOLD}{WHITE}{line}{RESET}")
        elif re.match(r"^[-*]\s+", stripped):
            indent = line[: len(line) - len(stripped)]
            body = stripped[2:]
            lines_out.append(f"{indent}{CYAN}•{RESET} {style_inline_markdown(body)}")
        else:
            lines_out.append(style_inline_markdown(line))

    return "\n".join(lines_out) + "\n"


def plain(text: str) -> str:
    """Without what would control the terminal, as an agent wrote this."""
    text = re.sub(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)", "", text)
    return re.sub(r"[\x00-\x08\x0b-\x1f\x7f-\x9f]", "", text)


@contextmanager
def until_quit() -> Iterator[Callable[[], bool]]:
    """Yields a function that says whether to stop: by a signal, or because the user pressed q."""
    stop = False

    def on_sig(_sig: int, _frame: Any) -> None:
        nonlocal stop
        stop = True

    signal.signal(signal.SIGTERM, on_sig)
    signal.signal(signal.SIGINT, on_sig)
    try:
        with readonly_tty() as has_tty:
            yield lambda: stop or quit_pressed(has_tty)
    finally:
        emit_osc7501("clear")


def watch_subagent(log_file: str = "", title: str = "subagent", driver: str = "eixo") -> int:
    title = plain(title)
    emit_osc7501("working", driver, title)
    last_content: str | None = None
    with until_quit() as is_over:
        while not is_over():
            try:
                raw = Path(log_file).read_text(encoding="utf-8", errors="replace")
            except OSError:
                raw = last_content or ""
            if raw != last_content:
                last_content = raw
                sys.stdout.write("\x1b[H\x1b[2J" + format_subagent_ansi(plain(raw), title))
                sys.stdout.flush()
            time.sleep(0.15)
    return 0


def format_bg_header(label: str, command: str) -> str:
    parts = [f"{BOLD}{CYAN}⌘ {label}{RESET} {DIM}(read-only · press q to close){RESET}"]
    if command.strip():
        parts.append(f"{YELLOW}${RESET} {DIM}{command.strip()}{RESET}")
    parts.append(f"{DIM}{'─' * 60}{RESET}")
    return "\n".join(parts) + "\n"


_NON_SGR_ESC = re.compile(
    rb"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)"
    rb"|\x1b[PX^_].*?\x1b\\"
    rb"|\x1b\[[0-9;?]*[A-LN-Za-ln-z]"
    rb"|\x1b[@-Z\\-_]",
    re.DOTALL,
)


def _strip_dangerous_escapes(chunk: bytes) -> bytes:
    return _NON_SGR_ESC.sub(b"", chunk)


def watch_bg(log_file: str = "", label: str = "background task", command: str = "") -> int:
    label, command = plain(label), plain(command)
    emit_osc7501("working", "eixo", label)
    header = ("\x1b[H\x1b[2J" + format_bg_header(label, command)).encode("utf-8", "replace")
    out = sys.stdout.buffer
    out.write(header)
    out.flush()
    offset = 0
    with until_quit() as is_over:
        while not is_over():
            try:
                if os.path.getsize(log_file) < offset:
                    offset = 0
                    out.write(header)
                with open(log_file, "rb") as fh:
                    fh.seek(offset)
                    # As bytes, as a character may only be half written yet.
                    while chunk := fh.read(1 << 20):
                        offset += len(chunk)
                        out.write(_strip_dangerous_escapes(chunk))
                out.flush()
            except OSError:
                pass
            time.sleep(0.12)
    return 0


def handle_open() -> int:
    tid = os.environ.get("HC_TERMINAL_ID", "").strip()
    if not tid:
        return 1

    kind = os.environ.get("EIXO_OPEN_KIND", "").strip().lower()
    path = os.environ.get("EIXO_OPEN_PATH", "").strip() or os.environ.get("EIXO_OPEN_TARGET", "").strip()
    title = os.environ.get("EIXO_OPEN_TITLE", "").strip()
    line_raw = os.environ.get("EIXO_OPEN_LINE", "").strip()
    before = os.environ.get("EIXO_OPEN_BEFORE", "").strip()
    after = os.environ.get("EIXO_OPEN_AFTER", "").strip()
    compare_mode = os.environ.get("EIXO_OPEN_COMPARE_MODE", "").strip().lower()

    supported_file_kinds = {"image", "video", "audio", "pdf", "html", "markdown", "text", "binary"}
    has_compare = bool(before and after and os.path.isfile(before) and os.path.isfile(after))
    if has_compare:
        req_kind = "compare"
    elif kind in supported_file_kinds and path and os.path.isfile(path):
        req_kind = kind
    else:
        log_debug(f"open declined kind={kind!r} path={path!r} (fallback to TUI modal)")
        return 1

    seq = time.time_ns() // 1_000_000
    payload: dict[str, Any] = {
        "seq": seq,
        "kind": req_kind,
        "path": path,
    }
    if title:
        payload["title"] = title
    if line_raw.isdigit() and int(line_raw) > 0:
        payload["line"] = int(line_raw)
    if has_compare:
        payload["before"] = before
        payload["after"] = after
        payload["mode"] = compare_mode if compare_mode in ("side", "before", "after") else "side"

    raw_json = json.dumps(payload, separators=(",", ":"))
    log_debug(f"open dispatch tid={tid} seq={seq} kind={req_kind} path={path!r}")

    status_before = herdr_app_status()
    local_awake = local_display_is_awake()
    local_focused = local_awake and is_local_terminal_focused(status_before, tid)
    had_local_overlay = bool(
        status_before
        and isinstance(status_before.get("overlays"), list)
        and VIEWER_MOD in status_before.get("overlays", [])
    )
    remote_machines = connected_remote_machines()
    core_id = local_core_id() if remote_machines else ""

    try:
        proc = subprocess.run(
            [HC, "label", tid, f"{OPEN_LABEL}={raw_json}"],
            capture_output=True,
            text=True,
            timeout=2.0,
            check=False,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        log_debug(f"open hc label error: {exc}")
        return 1
    if proc.returncode != 0:
        log_debug(f"open hc label rc={proc.returncode} err={proc.stderr.strip()!r}")
        return 1

    # Give any active layout watcher (local or remote over SSH) a brief window to open & ACK first
    # so we never race with `mod.open`'s toggle behavior. If none ACKs, open `eixo_viewer` directly
    # via `mod.open` on any focused Herdr client (local and/or connected remote peers) so it works
    # on every layout, including the shipped default `main` layout.
    trigger_delay: float | None = None
    if remote_machines:
        trigger_delay = 0.15
    elif local_focused:
        trigger_delay = 0.09

    t0 = time.monotonic()
    deadline = t0 + 0.75
    triggered_open = False
    remote_opened = False
    checked_local_fallback = False
    while True:
        code, data, _ = run_json([HC, "get", "--json", tid], timeout=1.0)
        if code == 0 and isinstance(data, dict):
            labels = data.get("labels") or {}
            if str(labels.get(ACK_LABEL, "")) == str(seq):
                if had_local_overlay and remote_machines and not triggered_open:
                    triggered_open = True
                    trigger_remote_viewers(remote_machines, core_id, tid)
                log_debug(f"open acked seq={seq} in {(time.monotonic() - t0) * 1000:.0f}ms")
                return 0

        elapsed = time.monotonic() - t0
        if (
            trigger_delay is not None
            and not triggered_open
            and elapsed >= trigger_delay
        ):
            triggered_open = True
            if remote_machines:
                remote_opened = trigger_remote_viewers(remote_machines, core_id, tid)
                if remote_opened:
                    deadline = max(deadline, t0 + 0.95)
            if local_focused:
                st = herdr_app_status()
                overlays = (
                    st.get("overlays")
                    if isinstance(st, dict) and isinstance(st.get("overlays"), list)
                    else []
                )
                if is_local_terminal_focused(st, tid):
                    if VIEWER_MOD not in overlays:
                        retry_herdr_do(["mod.open", "--name", VIEWER_MOD], retries=1, delay=0.03)
                    elif had_local_overlay:
                        # Modal was already open and did not reload in-place: close then reopen.
                        if retry_herdr_do(["mod.open", "--name", VIEWER_MOD], retries=1, delay=0.03):
                            retry_herdr_do(["mod.open", "--name", VIEWER_MOD], retries=1, delay=0.03)

        if not checked_local_fallback and elapsed >= 0.35 and not had_local_overlay and local_awake:
            checked_local_fallback = True
            st = herdr_app_status()
            if (
                st
                and is_local_terminal_focused(st, tid)
                and isinstance(st.get("overlays"), list)
                and VIEWER_MOD in st.get("overlays", [])
            ):
                log_debug(f"open confirmed via local overlay seq={seq} in {elapsed * 1000:.0f}ms")
                return 0

        if time.monotonic() >= deadline:
            break
        time.sleep(0.03)

    # No active Herdr client ACKed the request (e.g. mobile, plain SSH, or a sleeping peer
    # whose stale overlay never rendered): clear the open label so it doesn't fire later,
    # then exit 1 so eixo opens its built-in TUI modal.
    try:
        subprocess.run(
            [HC, "label", tid, f"{OPEN_LABEL}="],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=1.5,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        pass
    log_debug(
        f"open timeout seq={seq} remote_opened={remote_opened} after {(time.monotonic() - t0) * 1000:.0f}ms (fallback to TUI modal)"
    )
    return 1


def main(argv: list[str]) -> int:
    if len(argv) < 2:
        print(__doc__.strip(), file=sys.stderr)
        return 2
    sub = argv[1]
    if sub == "open":
        return handle_open()
    if sub == "play":
        if len(argv) < 3:
            print("usage: herdr-hook.py play <path> [start_secs]", file=sys.stderr)
            return 2
        return handle_play(argv[2], argv[3] if len(argv) > 3 else "0")
    if sub == "subagent":
        if len(argv) < 3:
            print("usage: herdr-hook.py subagent <started|open|ended>", file=sys.stderr)
            return 2
        return handle_subagent(argv[2])
    if sub == "bg":
        if len(argv) < 3:
            print("usage: herdr-hook.py bg <started|open|ended>", file=sys.stderr)
            return 2
        return handle_bg(argv[2])
    if sub == "watch-subagent":
        return watch_subagent(*argv[2:5])
    if sub == "watch-bg":
        return watch_bg(*argv[2:5])
    print(f"herdr-hook: unknown subcommand: {sub}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    try:
        raise SystemExit(main(sys.argv))
    except (OSError, RuntimeError) as exc:
        # eixo shows the first line.
        raise SystemExit(f"herdr-hook: {exc}")
