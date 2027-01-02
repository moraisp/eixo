import { View, div, image, svg } from "gpui-kit";
import { h_flex, v_flex, Editor, EditorState, TextView } from "gpui-base";
import {
  appHome,
  checking,
  closeOverlay,
  exec,
  focused,
  hc,
  notify,
  props,
  settings,
  terminals,
  theme,
  window,
} from "herdr";

const FETCHER = `${appHome()}/mods/eixo_viewer/fetch.py`;
const OPEN_LABEL = "eixo.open";
const ACK_LABEL = "eixo.ack";
const SPEEDS = [1.0, 0.5, 0.25];
const AUDIO_SPEEDS = [1.0, 1.25, 1.5, 2.0, 0.75, 0.5];

function fmtBytes(n) {
  if (!n || n <= 0) return "";
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

function fmtSec(s) {
  const v = Math.max(0, Number(s || 0));
  return `${v.toFixed(1)}s`;
}

function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}

function dirnamePosix(p) {
  if (!p) return "";
  const idx = p.lastIndexOf("/");
  if (idx <= 0) return "/";
  return p.slice(0, idx);
}

function basenamePosix(p) {
  if (!p) return "";
  const clean = p.replace(/\/+$/, "");
  const idx = clean.lastIndexOf("/");
  return idx >= 0 ? clean.slice(idx + 1) : clean;
}

function resolvePosixPath(baseFile, rel) {
  let clean = rel;
  if (clean.startsWith("file://")) {
    clean = decodeURIComponent(clean.slice("file://".length));
  }
  let line = null;
  const hashIdx = clean.indexOf("#");
  if (hashIdx >= 0) {
    const frag = clean.slice(hashIdx + 1);
    clean = clean.slice(0, hashIdx);
    const m = /^L(\d+)/i.exec(frag);
    if (m) line = Number(m[1]) || null;
  }
  if (!clean) return { path: baseFile, line };
  if (clean.startsWith("/") || clean.startsWith("~/")) return { path: clean, line };
  const dir = dirnamePosix(baseFile);
  const parts = `${dir}/${clean}`.split("/");
  const norm = [];
  for (const part of parts) {
    if (!part || part === ".") continue;
    if (part === "..") norm.pop();
    else norm.push(part);
  }
  return { path: `/${norm.join("/")}`, line };
}

function frameRel(asset, idx) {
  if (!asset?.frames_rel_dir) return asset?.rel || "";
  const n = Math.max(1, idx + 1);
  return `${asset.frames_rel_dir}/f_${String(n).padStart(5, "0")}.jpg`;
}

function parseTerminalRequest(term, fallbackAddr = "") {
  const raw = term?.labels?.[OPEN_LABEL];
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw);
    const rawAddr = term.address || "";
    const a = rawAddr && (rawAddr.includes("/") || !fallbackAddr.includes("/"))
      ? rawAddr
      : (fallbackAddr || rawAddr);
    const machine = a.includes("/") ? a.split("/")[0] : null;
    const ack = term?.labels?.[ACK_LABEL] ?? "";
    return { ...parsed, terminal: a, machine, _ack: String(ack) };
  } catch {
    return null;
  }
}

function isAlreadyAcked(req) {
  return Boolean(req && req.seq && req._ack && String(req.seq) === String(req._ack));
}

function readFocusedRequest() {
  const all = terminals();
  const addr = focused()?.terminal;
  if (addr) {
    const exact = parseTerminalRequest(all.find((t) => t.address === addr), addr);
    if (exact) return exact;
  }
  let best = null;
  for (const term of all) {
    const req = parseTerminalRequest(term);
    if (req && (!best || Number(req.seq || 0) > Number(best.seq || 0))) best = req;
  }
  return best;
}

export default class EixoViewer extends View {
  init(initialProps, cx) {
    this.handle = cx.focus_handle();
    const hasExplicit = Boolean(initialProps?.path || initialProps?.before || initialProps?.after);
    const focusedAddr = focused()?.terminal || null;
    const snapshot = hasExplicit ? null : readFocusedRequest();
    const needsLiveCheck = !hasExplicit && Boolean(focusedAddr) && (
      !snapshot || snapshot.terminal !== focusedAddr || isAlreadyAcked(snapshot)
    );
    const src = hasExplicit
      ? initialProps
      : (needsLiveCheck ? (initialProps || {}) : { ...(snapshot || {}), ...(initialProps || {}) });

    this.overlayId = src?.overlay ?? null;
    this.terminal = needsLiveCheck ? focusedAddr : null;
    this.resolvingInitial = false;
    this.closed = false;
    this.takeRequest(src);

    this.asset = null;
    this.editor = null;
    this.softWrap = true;
    this.viewMode = "rendered"; // markdown: "rendered"|"source"; html: "preview"|"source"
    this.loading = true;
    this.pageLoading = false;
    this.error = null;
    this.statusMsg = "";
    this.loadSeq = 0;

    // Video playback state
    this.playing = true;
    this.speedIdx = 0;
    this.frameIdx = 0;
    this.prevFrameIdx = 0;
    this.readyFrames = 1;
    this.estFrames = 1;
    this.videoDone = true;
    this.playTimer = null;
    this.playGen = 0;
    this.pollTimer = null;
    this.pollGen = 0;
    this.pollingStatus = false;
    this.scrubDrag = null;
    this.scrubW = 240;

    // Audio playback state
    this.audioPlaying = false;
    this.audioPos = 0;
    this.audioStartedAt = 0;
    this.audioStartOffset = 0;
    this.audioPid = null;
    this.audioRepeat = false;
    this.audioSpeedIdx = 0;
    this.audioTimer = null;
    this.audioGen = 0;
    this.audioTickCount = 0;
    this.audioChecking = false;
    this.audioScrubW = 260;
    this.audioWaveW = 640;
    this.audioScrubDrag = null;

    // Viewport / zoom / pan state (for images, videos, PDF pages, HTML snapshots)
    this.viewW = 960;
    this.viewH = 640;
    this.hasSized = false;
    this.scale = 1.0;
    this.panX = 0;
    this.panY = 0;
    this.fitPending = true;
    this.drag = null;

    if (checking()) return;

    this.handle.focus();
    if (needsLiveCheck) {
      this.resolvingInitial = true;
      this.resolveInitialRequest(focusedAddr, snapshot, initialProps, cx);
      return;
    }

    this.acknowledge(src);
    if (!this.path && !this.before && !this.after) {
      this.loading = false;
      this.error = "No file selected — open a file or media item from eixo.";
      return;
    }
    this.loadAsset(cx, { notify: false });
  }

  notifyView(cx) {
    if (!this.closed && cx?.phase?.() !== "render") {
      cx.notify();
    }
  }

  resolveInitialRequest(focusedAddr, snapshot, initialProps, cx) {
    cx.spawn(async (cx) => {
      let fresh = null;
      try {
        const res = await hc(["get", "--json", String(focusedAddr)]);
        const raw = (res?.stdout || "").trim();
        if (raw) {
          fresh = parseTerminalRequest(JSON.parse(raw), focusedAddr);
        }
      } catch {}
      if (this.closed || !this.resolvingInitial) return;
      this.resolvingInitial = false;

      const base = fresh || snapshot;
      const chosen = base ? { ...base, ...(initialProps || {}) } : (initialProps || {});
      this.takeRequest(chosen);
      this.acknowledge(chosen);
      if (!this.path && !this.before && !this.after) {
        this.loading = false;
        this.error = "No file selected — open a file or media item from eixo.";
        this.notifyView(cx);
        return;
      }
      this.loadAsset(cx);
    });
  }

  takeRequest(src) {
    this.terminal = src?.terminal || this.terminal;
    this.requestSeq = Number(src?.seq || 0);
    this.machine = src?.machine || null;
    this.kind = src?.kind || "";
    this.title = src?.title || "";
    this.path = src?.path || "";
    this.before = src?.before || "";
    this.after = src?.after || "";
    this.line = Number(src?.line || 0) || null;
    this.page = Number(src?.page || 1) || 1;
    this.mode = src?.mode || (this.before && this.after ? "side" : "single");
    this.history = [];
  }

  /** Tells the hook that the file is on screen, or eixo would show it itself. */
  acknowledge(src) {
    if (src?.terminal && src?.seq) {
      hc(["label", String(src.terminal), `${ACK_LABEL}=${src.seq}`]).catch(() => {});
    }
  }

  applyLiveRequest(src, cx) {
    this.resolvingInitial = false;
    this.takeRequest(src);
    this.acknowledge(src);
    // Called from render(cx): update state for this pass without calling cx.notify() during render.
    this.loadAsset(cx, { notify: false });
  }

  close() {
    this.closed = true;
    this.resolvingInitial = false;
    this.stopAudio();
    this.stopTimers();
    this.releaseEditor();
  }

  releaseEditor() {
    if (this.editor) {
      try {
        this.editor.release();
      } catch {}
      this.editor = null;
    }
  }

  buildEditor(text, language, targetLine = null) {
    this.releaseEditor();
    const t = theme();
    const s = settings();
    const editor = EditorState.new({
      language: language || "txt",
      readonly: true,
      soft_wrap: this.softWrap,
      line_numbers: true,
      folding: true,
      font_family: s?.font_family || undefined,
      font_size: s?.font_size || 13,
      value: text || "",
      syntax: {
        keyword: t.ansi5,
        string: t.ansi2,
        comment: t.dim,
        function: t.ansi4,
        type: t.ansi3,
        number: t.ansi1,
        constant: t.ansi6,
        heading: t.accent ?? t.ansi4,
        strong: t.foreground,
        emphasis: t.ansi3,
        code: t.ansi2,
        quote: t.muted,
        list: t.ansi6,
        link: t.accent ?? t.ansi4,
      },
    });
    if (targetLine && targetLine > 1 && text) {
      const lines = text.split("\n");
      const idx = Math.min(lines.length - 1, Math.max(0, targetLine - 1));
      let offset = 0;
      for (let i = 0; i < idx; i++) offset += lines[i].length + 1;
      const end = offset + (lines[idx]?.length || 0);
      try {
        editor.set_selected_range({ start: offset, end });
      } catch {}
    }
    this.editor = editor;
  }

  stopPlayTimer() {
    this.playGen++;
    this.playTimer?.cancel?.();
    this.playTimer = null;
  }

  stopPollTimer() {
    this.pollGen++;
    this.pollTimer?.cancel?.();
    this.pollTimer = null;
  }

  stopAudioTimer() {
    this.audioTimer?.cancel?.();
    this.audioTimer = null;
  }

  stopTimers() {
    this.stopPlayTimer();
    this.stopPollTimer();
    this.stopAudioTimer();
  }

  docKind() {
    return this.asset?.doc_kind || "image";
  }

  hasCompare() {
    return Boolean(this.before && this.after && this.kind === "compare");
  }

  isVideo() {
    return this.docKind() === "video";
  }

  isAudio() {
    return this.docKind() === "audio";
  }

  isPdf() {
    return this.docKind() === "pdf";
  }

  isHtml() {
    return this.docKind() === "html";
  }

  isMarkdown() {
    return this.docKind() === "markdown";
  }

  isCode() {
    return this.docKind() === "code";
  }

  isBinary() {
    return this.docKind() === "binary";
  }

  showsImageCanvas() {
    if (!this.asset) return false;
    const dk = this.docKind();
    if (dk === "image" || dk === "video" || dk === "pdf") return true;
    if (dk === "html") return this.viewMode === "preview" && Boolean(this.asset.has_preview && this.asset.rel);
    return false;
  }

  showsEditor() {
    if (!this.asset) return false;
    const dk = this.docKind();
    if (dk === "code") return true;
    if (dk === "markdown" && this.viewMode === "source") return true;
    if (dk === "html" && (this.viewMode === "source" || !this.asset.has_preview)) return true;
    return false;
  }

  fitScale() {
    const w = this.asset?.width || 0;
    const h = this.asset?.height || 0;
    if (!w || !h || this.viewW <= 24 || this.viewH <= 24) return 1.0;
    // Fill the modal viewport cleanly (matching eixo's full-modal fit), while 1:1 shows exact native pixels.
    return Math.min(4.0, (this.viewW - 24) / w, (this.viewH - 24) / h);
  }

  applyFit() {
    this.scale = this.fitScale();
    this.panX = 0;
    this.panY = 0;
    this.fitPending = false;
  }

  applyZoom(factor, anchorX = null, anchorY = null) {
    const fit = this.fitScale();
    const minScale = Math.min(0.1, fit * 0.5);
    const next = clamp(this.scale * factor, minScale, 16.0);
    if (Math.abs(next - this.scale) < 1e-5) return;
    const k = next / this.scale;
    const ax = anchorX ?? this.viewW / 2;
    const ay = anchorY ?? this.viewH / 2;
    const dx = ax - (this.viewW / 2 + this.panX);
    const dy = ay - (this.viewH / 2 + this.panY);
    this.panX -= dx * (k - 1);
    this.panY -= dy * (k - 1);
    this.scale = next;
    this.fitPending = false;
  }

  setExactScale(targetScale, anchorX = null, anchorY = null) {
    if (!this.scale) {
      this.scale = targetScale;
      return;
    }
    this.applyZoom(targetScale / this.scale, anchorX, anchorY);
  }

  startPlayTimer(cx) {
    this.stopPlayTimer();
    if (!this.isVideo() || !this.playing) return;
    const gen = this.playGen;
    const fps = Math.max(1, Number(this.asset?.fps || 24));
    const speed = SPEEDS[this.speedIdx] || 1.0;
    const intervalMs = Math.max(16, Math.round(1000 / (fps * speed)));
    this.playTimer = cx.timer.every(intervalMs, (cx) => {
      if (gen !== this.playGen) return;
      if (window()?.visible === false) {
        this.stopPlayTimer();
        return;
      }
      if (!this.playing || !this.isVideo() || this.scrubDrag) return;
      if (this.readyFrames <= 1) return;
      const next = this.frameIdx + 1;
      if (next < this.readyFrames) {
        this.prevFrameIdx = this.frameIdx;
        this.frameIdx = next;
        cx.notify();
      } else if (this.videoDone) {
        this.prevFrameIdx = this.frameIdx;
        this.frameIdx = 0;
        cx.notify();
      }
    });
  }

  startVideoPoll(cx) {
    this.stopPollTimer();
    if (!this.isVideo() || this.videoDone || !this.asset?.vid_dir) return;
    const vidDir = this.asset.vid_dir;
    const seq = this.loadSeq;
    const gen = this.pollGen;
    this.pollTimer = cx.timer.every(200, (cx) => {
      if (gen !== this.pollGen || this.videoDone || seq !== this.loadSeq) {
        this.stopPollTimer();
        return;
      }
      if (this.pollingStatus) return;
      this.pollingStatus = true;
      cx.spawn(async (cx) => {
        try {
          const res = await exec("python3", [FETCHER, "video-status", "--dir", vidDir], { timeout: 5000 });
          if (seq !== this.loadSeq || gen !== this.pollGen) return;
          const data = JSON.parse((res.stdout || "{}").trim());
          if (data.ok) {
            this.readyFrames = Math.max(1, Number(data.ready_frames || 1));
            this.estFrames = Math.max(this.estFrames, this.readyFrames);
            if (data.done) {
              this.videoDone = true;
              this.estFrames = this.readyFrames;
              this.stopPollTimer();
            }
            cx.notify();
          }
        } catch {
        } finally {
          this.pollingStatus = false;
        }
      });
    });
  }

  togglePlay(cx) {
    if (!this.isVideo()) return;
    this.playing = !this.playing;
    if (this.playing) this.startPlayTimer(cx);
    else this.stopPlayTimer();
    cx.notify();
  }

  cycleSpeed(cx) {
    if (!this.isVideo()) return;
    this.speedIdx = (this.speedIdx + 1) % SPEEDS.length;
    if (this.playing) this.startPlayTimer(cx);
    cx.notify();
  }

  stepFrame(delta, cx) {
    if (!this.isVideo() || this.readyFrames <= 1) return;
    this.prevFrameIdx = this.frameIdx;
    const step = this.playing ? Math.max(1, Math.round((this.asset?.fps || 12) * 1.0)) : 1;
    this.frameIdx = (this.frameIdx + delta * step + this.readyFrames * 100) % this.readyFrames;
    cx.notify();
  }

  seekToFraction(frac, cx) {
    if (!this.isVideo() || this.readyFrames <= 1) return;
    const clamped = clamp(frac, 0, 1);
    const target = Math.min(this.readyFrames - 1, Math.round(clamped * (this.readyFrames - 1)));
    if (target !== this.frameIdx) {
      this.prevFrameIdx = this.frameIdx;
      this.frameIdx = target;
      cx.notify();
    }
  }

  audioCurrentSecs() {
    const dur = Number(this.asset?.duration || 0);
    let raw = this.audioPos;
    if (this.audioPlaying && !this.audioScrubDrag && this.audioStartedAt > 0) {
      const speed = AUDIO_SPEEDS[this.audioSpeedIdx] || 1.0;
      const elapsed = Math.max(0, (Date.now() - this.audioStartedAt) / 1000) * speed;
      raw = this.audioStartOffset + elapsed;
    }
    return dur > 0 ? clamp(raw, 0, dur) : Math.max(0, raw);
  }

  stopAudio({ resetPos = false } = {}) {
    this.audioGen++;
    this.stopAudioTimer();
    this.audioChecking = false;
    this.audioPos = resetPos ? 0 : this.audioCurrentSecs();
    this.audioStartOffset = this.audioPos;
    this.audioStartedAt = 0;
    this.audioPlaying = false;
    const pid = this.audioPid;
    this.audioPid = null;
    if (pid) {
      exec("python3", [FETCHER, "audio-stop", "--pid", String(pid)], { timeout: 5000 }).catch(() => {});
    }
  }

  startAudioTimer(cx, gen) {
    this.stopAudioTimer();
    this.audioTickCount = 0;
    this.audioTimer = cx.timer.every(80, (cx) => {
      if (this.closed || gen !== this.audioGen || !this.audioPlaying || !this.isAudio()) {
        this.stopAudioTimer();
        return;
      }
      if (this.audioScrubDrag) return;
      const dur = Number(this.asset?.duration || 0);
      const cur = this.audioCurrentSecs();
      // Let audio-status (`!data.alive`) end playback naturally so buffering latency doesn't clip
      // the tail; only force-stop as a safety net well past the reported duration.
      if (dur > 0 && cur >= dur + 2.0) {
        if (this.audioRepeat) {
          this.startAudioAt(0, cx);
        } else {
          this.stopAudio({ resetPos: true });
          this.notifyView(cx);
        }
        return;
      }
      this.audioTickCount++;
      if (this.audioPid && !this.audioChecking && this.audioTickCount % 5 === 0) {
        const pid = this.audioPid;
        this.audioChecking = true;
        cx.spawn(async (cx) => {
          try {
            const res = await exec("python3", [FETCHER, "audio-status", "--pid", String(pid)], { timeout: 4000 });
            if (this.closed || gen !== this.audioGen) return;
            const data = this.parseFetchResult(res, "");
            if (data.ok && !data.alive) {
              this.audioPid = null;
              if (this.audioRepeat) {
                this.startAudioAt(0, cx);
              } else {
                this.audioPlaying = false;
                this.audioPos = 0;
                this.audioStartOffset = 0;
                this.audioStartedAt = 0;
                this.stopAudioTimer();
                this.notifyView(cx);
              }
            }
          } catch {
          } finally {
            this.audioChecking = false;
          }
        });
      }
      this.notifyView(cx);
    });
  }

  startAudioAt(posSecs, cx) {
    if (!this.isAudio()) return;
    const src = this.asset?.audio_local || this.asset?.orig_abs;
    if (!src) return;
    const dur = Number(this.asset?.duration || 0);
    const startPos = dur > 0 ? clamp(posSecs, 0, Math.max(0, dur - 0.05)) : Math.max(0, posSecs);
    const speed = AUDIO_SPEEDS[this.audioSpeedIdx] || 1.0;

    this.audioPid = null;
    this.stopAudioTimer();
    this.audioChecking = false;
    const gen = ++this.audioGen;
    this.audioPos = startPos;
    this.audioStartOffset = startPos;
    this.audioStartedAt = Date.now();
    this.audioPlaying = true;
    this.statusMsg = "";
    this.notifyView(cx);

    const args = [
      FETCHER,
      "audio-play",
      `--src=${src}`,
      `--start=${startPos.toFixed(2)}`,
      `--speed=${speed.toFixed(2)}`,
    ];
    if (this.path) args.push(`--path=${this.path}`);
    if (this.machine) args.push(`--machine=${this.machine}`);
    // `fetch.py audio-play` stops any prior player under lock before spawning the new one.
    cx.spawn(async (cx) => {
      try {
        const res = await exec("python3", args, { timeout: 10000 });
        const data = this.parseFetchResult(res, "Audio playback failed");
        if (this.closed || gen !== this.audioGen) {
          if (data?.pid) {
            exec("python3", [FETCHER, "audio-stop", "--pid", String(data.pid)], { timeout: 5000 }).catch(() => {});
          }
          return;
        }
        if (!data.ok || !data.pid) {
          this.audioPlaying = false;
          this.audioStartedAt = 0;
          this.statusMsg = data.error || "Audio playback unavailable";
          this.notifyView(cx);
          return;
        }
        this.audioPid = data.pid;
        this.audioStartedAt = Date.now();
        this.startAudioTimer(cx, gen);
        this.notifyView(cx);
      } catch (err) {
        if (this.closed || gen !== this.audioGen) return;
        this.audioPlaying = false;
        this.audioStartedAt = 0;
        this.statusMsg = String(err?.message || err);
        this.notifyView(cx);
      }
    });
  }

  toggleAudioPlay(cx) {
    if (!this.isAudio()) return;
    if (this.audioPlaying) {
      this.stopAudio();
      this.notifyView(cx);
    } else {
      const dur = Number(this.asset?.duration || 0);
      const start = dur > 0 && this.audioPos >= dur - 0.1 ? 0 : this.audioPos;
      this.startAudioAt(start, cx);
    }
  }

  seekAudioBy(deltaSecs, cx) {
    if (!this.isAudio()) return;
    const dur = Number(this.asset?.duration || 0);
    const cur = this.audioCurrentSecs();
    const next = dur > 0 ? clamp(cur + deltaSecs, 0, dur) : Math.max(0, cur + deltaSecs);
    this.audioPos = next;
    this.audioStartOffset = next;
    if (this.audioPlaying) {
      this.startAudioAt(next, cx);
    } else {
      this.notifyView(cx);
    }
  }

  toggleAudioRepeat(cx) {
    if (!this.isAudio()) return;
    this.audioRepeat = !this.audioRepeat;
    this.notifyView(cx);
  }

  cycleAudioSpeed(cx) {
    if (!this.isAudio()) return;
    const cur = this.audioCurrentSecs();
    this.audioSpeedIdx = (this.audioSpeedIdx + 1) % AUDIO_SPEEDS.length;
    if (this.audioPlaying) {
      this.startAudioAt(cur, cx);
    } else {
      this.notifyView(cx);
    }
  }

  goToPdfPage(targetPage, cx) {
    if (!this.isPdf() || this.pageLoading || !this.asset?.pdf_local) return;
    const total = Math.max(1, Number(this.asset.page_count || 1));
    const next = clamp(Math.round(targetPage), 1, total);
    if (next === Number(this.asset.page || 1)) return;
    const seq = this.loadSeq;
    this.pageLoading = true;
    this.statusMsg = `Rendering page ${next}/${total}…`;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const res = await exec(
          "python3",
          [FETCHER, "pdf-page", "--src", this.asset.pdf_local, "--page", String(next), "--page-count", String(total)],
          { timeout: 30000 }
        );
        if (seq !== this.loadSeq) return;
        const data = JSON.parse((res.stdout || "{}").trim());
        if (data.ok) {
          this.asset = { ...this.asset, ...data };
          this.page = data.page;
          this.statusMsg = "";
          this.fitPending = true;
          if (this.hasSized) this.applyFit();
        } else {
          this.statusMsg = data.error || "Page render failed";
        }
      } catch (err) {
        if (seq !== this.loadSeq) return;
        this.statusMsg = String(err?.message || err);
      } finally {
        if (seq === this.loadSeq) {
          this.pageLoading = false;
          cx.notify();
        }
      }
    });
  }

  setViewMode(nextMode, cx) {
    if (this.viewMode === nextMode) return;
    this.viewMode = nextMode;
    if (this.showsEditor() && !this.editor && this.asset) {
      this.buildEditor(this.asset.text || "", this.asset.language || "txt", this.line);
    }
    if (this.showsImageCanvas() && this.hasSized) {
      this.applyFit();
    }
    cx.notify();
  }

  toggleSoftWrap(cx) {
    this.softWrap = !this.softWrap;
    if (this.editor) {
      try {
        this.editor.set_soft_wrap(this.softWrap);
      } catch {}
    }
    cx.notify();
  }

  navigateToPath(targetPath, line, cx) {
    this.history.push({
      kind: this.kind,
      title: this.title,
      path: this.path,
      before: this.before,
      after: this.after,
      mode: this.mode,
      line: this.line,
      page: this.page,
    });
    this.kind = "";
    this.title = "";
    this.path = targetPath;
    this.before = "";
    this.after = "";
    this.mode = "single";
    this.line = line || null;
    this.page = 1;
    this.loadAsset(cx);
  }

  goBack(cx) {
    const prev = this.history.pop();
    if (!prev) return;
    this.kind = prev.kind;
    this.title = prev.title;
    this.path = prev.path;
    this.before = prev.before;
    this.after = prev.after;
    this.mode = prev.mode;
    this.line = prev.line;
    this.page = prev.page || 1;
    this.loadAsset(cx);
  }

  handleMarkdownLink(url, cx) {
    if (!url) return;
    if (/^(https?|mailto):/i.test(url)) {
      this.statusMsg = "Opening link…";
      cx.notify();
      cx.spawn(async (cx) => {
        try {
          const res = await exec("python3", [FETCHER, "open-native", "--src", url], { timeout: 10000 });
          const data = JSON.parse((res.stdout || "{}").trim());
          this.statusMsg = data.ok ? "Opened link in browser" : (data.error || "Open failed");
        } catch (err) {
          this.statusMsg = String(err?.message || err);
        }
        cx.notify();
      });
      return;
    }
    const resolved = resolvePosixPath(this.path, url);
    if (resolved.path) {
      this.navigateToPath(resolved.path, resolved.line, cx);
    }
  }

  loadAsset(cx, { notify = true } = {}) {
    const seq = ++this.loadSeq;
    this.stopAudio({ resetPos: true });
    this.stopTimers();
    this.releaseEditor();
    this.asset = null;
    this.loading = true;
    this.pageLoading = false;
    this.error = null;
    this.statusMsg = "";
    this.fitPending = true;
    this.frameIdx = 0;
    this.prevFrameIdx = 0;
    this.readyFrames = 1;
    this.estFrames = 1;
    this.videoDone = true;
    this.audioPos = 0;
    this.audioStartOffset = 0;
    this.audioStartedAt = 0;
    this.audioPlaying = false;
    if (notify) this.notifyView(cx);

    if (!this.path && !this.before && !this.after) {
      this.loading = false;
      this.error = "No file selected — open a file or media item from eixo.";
      if (notify) this.notifyView(cx);
      return;
    }

    const args = [FETCHER, "prepare", "--mode", this.mode];
    if (this.kind) args.push("--kind", this.kind);
    if (this.path) args.push("--path", this.path);
    if (this.machine) args.push("--machine", this.machine);
    if (this.before) args.push("--before", this.before);
    if (this.after) args.push("--after", this.after);
    if (this.page > 1) args.push("--page", String(this.page));

    cx.spawn(async (cx) => {
      try {
        const res = await exec("python3", args, { timeout: 60000 });
        if (this.closed || seq !== this.loadSeq) return;
        const raw = (res.stdout || "").trim();
        const data = raw ? JSON.parse(raw) : { ok: false, error: res.stderr?.trim() || "fetch failed" };
        if (!data.ok) {
          this.error = data.error || "Could not load file";
          this.loading = false;
          this.notifyView(cx);
          return;
        }
        this.asset = data;
        this.loading = false;
        const dk = this.docKind();
        if (dk === "html") {
          this.viewMode = data.has_preview ? "preview" : "source";
          if (!data.has_preview) {
            this.buildEditor(data.text || "", "html", this.line);
          }
        } else if (dk === "markdown") {
          this.viewMode = "rendered";
        } else if (dk === "code") {
          this.buildEditor(data.text || "", data.language || "txt", this.line);
        } else if (dk === "pdf") {
          this.page = Number(data.page || 1);
        } else if (dk === "video") {
          this.readyFrames = Math.max(1, Number(data.ready_frames || 1));
          this.estFrames = Math.max(this.readyFrames, Number(data.est_frames || this.readyFrames));
          this.videoDone = Boolean(data.done);
          this.playing = true;
          this.startPlayTimer(cx);
          if (!this.videoDone) this.startVideoPoll(cx);
        } else if (dk === "audio") {
          this.startAudioAt(0, cx);
        }
        if (this.showsImageCanvas() && this.hasSized) this.applyFit();
        this.notifyView(cx);
      } catch (err) {
        if (this.closed || seq !== this.loadSeq) return;
        this.error = String(err?.message || err);
        this.loading = false;
        this.notifyView(cx);
      }
    });
  }

  switchMode(mode, cx) {
    if (this.mode === mode || !this.hasCompare()) return;
    this.mode = mode;
    this.loadAsset(cx);
  }

  parseFetchResult(res, fallbackErr) {
    const raw = (res?.stdout || "").trim();
    if (raw) {
      try {
        return JSON.parse(raw);
      } catch {}
    }
    const err = (res?.stderr || "").trim() || raw || fallbackErr;
    return { ok: false, error: err };
  }

  download(cx) {
    const src = this.asset?.orig_abs || this.asset?.abs;
    if (!src) return;
    this.statusMsg = "Saving…";
    this.notifyView(cx);
    cx.spawn(async (cx) => {
      try {
        const args = [FETCHER, "download", `--src=${src}`];
        if (this.asset?.name) args.push(`--name=${this.asset.name}`);
        if (this.path) args.push(`--path=${this.path}`);
        if (this.machine) args.push(`--machine=${this.machine}`);
        const res = await exec("python3", args, { timeout: 20000 });
        const data = this.parseFetchResult(res, "Download failed");
        if (data.ok) {
          this.statusMsg = `Saved ~/Downloads/${data.name}`;
          notify({ title: "Downloaded", body: data.dest, level: "success", timeout: 3500 });
        } else {
          this.statusMsg = data.error || "Download failed";
        }
      } catch (err) {
        this.statusMsg = String(err?.message || err);
      }
      this.notifyView(cx);
    });
  }

  openNative(cx) {
    const src = this.asset?.orig_abs || this.asset?.abs;
    if (!src) return;
    this.statusMsg = "Opening…";
    this.notifyView(cx);
    cx.spawn(async (cx) => {
      try {
        const args = [FETCHER, "open-native", `--src=${src}`];
        if (this.path) args.push(`--path=${this.path}`);
        if (this.machine) args.push(`--machine=${this.machine}`);
        const res = await exec("python3", args, { timeout: 10000 });
        const data = this.parseFetchResult(res, "Open failed");
        this.statusMsg = data.ok ? "Opened in native app" : (data.error || "Open failed");
      } catch (err) {
        this.statusMsg = String(err?.message || err);
      }
      this.notifyView(cx);
    });
  }

  closeSelf() {
    this.closed = true;
    this.stopAudio();
    this.stopTimers();
    this.releaseEditor();
    const id = this.overlayId ?? props()?.overlay;
    if (id) closeOverlay(id);
  }

  localPoint(e) {
    const z = settings()?.zoom || 1;
    if (e.local_position) return { x: e.local_position.x / z, y: e.local_position.y / z };
    if (e.position && e.bounds) return { x: (e.position.x - e.bounds.x) / z, y: (e.position.y - e.bounds.y) / z };
    return { x: this.viewW / 2, y: this.viewH / 2 };
  }

  onWheel(e, cx) {
    if (!this.asset || !this.showsImageCanvas()) return;
    cx.stop_propagation();
    const pt = this.localPoint(e);
    let factor = 1.0;
    if (e.delta_lines && e.delta_lines.y) {
      factor = Math.pow(1.16, e.delta_lines.y);
    } else if (e.delta && e.delta.y) {
      factor = Math.exp(clamp(e.delta.y, -240, 240) * 0.0045);
    }
    if (factor !== 1.0) {
      this.applyZoom(factor, pt.x, pt.y);
      cx.notify();
    }
  }

  onPinch(e, cx) {
    if (!this.asset || !this.showsImageCanvas() || !e.delta) return;
    cx.stop_propagation();
    const pt = this.localPoint(e);
    this.applyZoom(clamp(1 + e.delta, 0.5, 2.0), pt.x, pt.y);
    cx.notify();
  }

  onKeyDown(e, cx) {
    const k = e.key || e.keystroke || "";
    if (k === "escape") {
      cx.stop_propagation();
      this.closeSelf();
      return;
    }
    if (k === "v" && this.isMarkdown()) {
      this.setViewMode(this.viewMode === "rendered" ? "source" : "rendered", cx);
      return;
    }
    if (k === "v" && this.isHtml() && this.asset?.has_preview) {
      this.setViewMode(this.viewMode === "preview" ? "source" : "preview", cx);
      return;
    }
    if (k === "w" && this.showsEditor()) {
      this.toggleSoftWrap(cx);
      return;
    }
    const plainKey = !e.modifiers?.control && !e.modifiers?.platform && !e.modifiers?.alt;
    if (k === "d" && plainKey) {
      this.download(cx);
      return;
    }
    if (k === "o" && plainKey) {
      this.openNative(cx);
      return;
    }
    if (this.isAudio()) {
      if (k === "space") {
        cx.stop_propagation();
        this.toggleAudioPlay(cx);
        return;
      }
      if (k === "left" || k === "h") {
        cx.stop_propagation();
        this.seekAudioBy(-5, cx);
        return;
      }
      if (k === "right" || k === "l") {
        cx.stop_propagation();
        this.seekAudioBy(+5, cx);
        return;
      }
      if (k === "r" && plainKey) {
        this.toggleAudioRepeat(cx);
        return;
      }
      if (k === "0") {
        this.startAudioAt(0, cx);
        return;
      }
      return;
    }
    if (this.isPdf()) {
      if (k === "pageup" || k === "[" || k === "p") {
        this.goToPdfPage((this.asset?.page || 1) - 1, cx);
        return;
      }
      if (k === "pagedown" || k === "]" || k === "n") {
        this.goToPdfPage((this.asset?.page || 1) + 1, cx);
        return;
      }
    }
    if (!this.showsImageCanvas()) return;

    if (k === "space" && this.isVideo()) {
      cx.stop_propagation();
      this.togglePlay(cx);
    } else if ((k === "," || k === "[") && this.isVideo()) {
      this.stepFrame(-1, cx);
    } else if ((k === "." || k === "]") && this.isVideo()) {
      this.stepFrame(+1, cx);
    } else if (k === "+" || k === "=" || e.keystroke === "cmd-=" || e.keystroke === "ctrl-=") {
      this.applyZoom(1.25);
      cx.notify();
    } else if (k === "-" || e.keystroke === "cmd--" || e.keystroke === "ctrl--") {
      this.applyZoom(1 / 1.25);
      cx.notify();
    } else if (k === "0") {
      this.applyFit();
      cx.notify();
    } else if (k === "1") {
      this.setExactScale(1.0);
      this.panX = 0;
      this.panY = 0;
      cx.notify();
    } else if (k === "left" || k === "h") {
      if (this.isPdf() && Math.abs(this.scale - this.fitScale()) < 0.04) {
        this.goToPdfPage((this.asset?.page || 1) - 1, cx);
      } else {
        this.panX += 60;
        cx.notify();
      }
    } else if (k === "right" || k === "l") {
      if (this.isPdf() && Math.abs(this.scale - this.fitScale()) < 0.04) {
        this.goToPdfPage((this.asset?.page || 1) + 1, cx);
      } else {
        this.panX -= 60;
        cx.notify();
      }
    } else if (k === "up" || k === "k") {
      this.panY += 60;
      cx.notify();
    } else if (k === "down" || k === "j") {
      this.panY -= 60;
      cx.notify();
    } else if (k === "s" && this.hasCompare()) {
      this.switchMode("side", cx);
    } else if (k === "b" && this.hasCompare()) {
      this.switchMode("before", cx);
    } else if (k === "a" && this.hasCompare()) {
      this.switchMode("after", cx);
    }
  }

  renderVideoBar(t, btn) {
    const fps = Math.max(1, Number(this.asset?.fps || 24));
    const dur = Number(this.asset?.duration || 0);
    const curSec = Math.min(dur || 9999, this.frameIdx / fps);
    const total = Math.max(1, this.estFrames);
    const denom = Math.max(1, this.readyFrames - 1);
    const playFrac = this.readyFrames > 1 ? clamp(this.frameIdx / denom, 0, 1) : 0;
    const bufFrac = clamp(this.readyFrames / total, 0, 1);
    const fillW = Math.max(0, Math.round(this.scrubW * playFrac));
    const bufW = Math.max(fillW, Math.round(this.scrubW * bufFrac));
    const knobX = clamp(fillW - 5, 0, Math.max(0, this.scrubW - 10));
    const speed = SPEEDS[this.speedIdx] || 1.0;

    return h_flex()
      .items_center()
      .gap(8)
      .px(14)
      .py(7)
      .border_t_1()
      .border_color(t.border)
      .bg(t.surface ?? t.chrome)
      .child(btn("eixo-viewer-vid-play", this.playing ? "|| Pause" : "> Play", (_e, cx) => this.togglePlay(cx), { active: !this.playing }))
      .child(btn("eixo-viewer-vid-prev", "<", (_e, cx) => this.stepFrame(-1, cx)))
      .child(btn("eixo-viewer-vid-next", ">", (_e, cx) => this.stepFrame(+1, cx)))
      .child(
        div()
          .id("eixo-viewer-scrub")
          .relative()
          .flex_1()
          .min_w(80)
          .h(20)
          .flex()
          .items_center()
          .cursor_pointer()
          .on_size_change((size, cx) => {
            const z = settings()?.zoom || 1;
            const w = Math.max(60, Math.round(size.width / z));
            if (Math.abs(w - this.scrubW) > 2) {
              this.scrubW = w;
              cx.notify();
            }
          })
          .on_mouse_down("left", (e, cx) => {
            cx.stop_propagation();
            this.handle.focus();
            const z = settings()?.zoom || 1;
            const barX = e.bounds ? e.bounds.x / z : 0;
            const barW = e.bounds ? Math.max(1, e.bounds.width / z) : this.scrubW;
            this.scrubDrag = { barX, barW };
            const frac = (e.position.x / z - barX) / barW;
            this.seekToFraction(frac, cx);
          })
          .child(
            div()
              .relative()
              .w_full()
              .h(6)
              .rounded(3)
              .bg(t.raised)
              .overflow_hidden()
              .child(div().absolute().left(0).top(0).h(6).w(bufW).bg(t.hover ?? t.border))
              .child(div().absolute().left(0).top(0).h(6).w(fillW).bg(t.accent ?? "#89b4fa"))
          )
          .child(
            div()
              .absolute()
              .left(knobX)
              .top(5)
              .size(10)
              .rounded(5)
              .bg(t.foreground)
          )
      )
      .child(
        div()
          .text_xs()
          .text_color(t.muted)
          .flex_none()
          .child(
            `${fmtSec(curSec)}/${fmtSec(dur)} · f${this.frameIdx + 1}/${this.readyFrames}${this.videoDone ? "" : "…"} · ${Math.round(fps)}fps`
          )
      )
      .child(btn("eixo-viewer-vid-speed", `${speed}×`, (_e, cx) => this.cycleSpeed(cx)));
  }

  renderAudioBar(t, btn) {
    const dur = Number(this.asset?.duration || 0);
    const cur = this.audioCurrentSecs();
    const frac = dur > 0 ? clamp(cur / dur, 0, 1) : 0;
    const fillW = Math.max(0, Math.round(this.audioScrubW * frac));
    const knobX = clamp(fillW - 5, 0, Math.max(0, this.audioScrubW - 10));
    const speed = AUDIO_SPEEDS[this.audioSpeedIdx] || 1.0;

    return h_flex()
      .items_center()
      .gap(8)
      .px(14)
      .py(7)
      .border_t_1()
      .border_color(t.border)
      .bg(t.surface ?? t.chrome)
      .child(btn("eixo-viewer-aud-play", this.audioPlaying ? "|| Pause" : "> Play", (_e, cx) => this.toggleAudioPlay(cx), { primary: !this.audioPlaying }))
      .child(btn("eixo-viewer-aud-back", "-5s", (_e, cx) => this.seekAudioBy(-5, cx)))
      .child(btn("eixo-viewer-aud-fwd", "+5s", (_e, cx) => this.seekAudioBy(+5, cx)))
      .child(
        div()
          .id("eixo-viewer-aud-scrub")
          .relative()
          .flex_1()
          .min_w(80)
          .h(20)
          .flex()
          .items_center()
          .cursor_pointer()
          .on_size_change((size, cx) => {
            const z = settings()?.zoom || 1;
            const w = Math.max(60, Math.round(size.width / z));
            if (Math.abs(w - this.audioScrubW) > 2) {
              this.audioScrubW = w;
              cx.notify();
            }
          })
          .on_mouse_down("left", (e, cx) => {
            cx.stop_propagation();
            this.handle.focus();
            if (dur <= 0) return;
            const z = settings()?.zoom || 1;
            const barX = e.bounds ? e.bounds.x / z : 0;
            const barW = e.bounds ? Math.max(1, e.bounds.width / z) : this.audioScrubW;
            const nextFrac = clamp((e.position.x / z - barX) / barW, 0, 1);
            const nextPos = nextFrac * dur;
            this.audioScrubDrag = { barX, barW, wasPlaying: this.audioPlaying };
            this.audioPos = nextPos;
            this.audioStartOffset = nextPos;
            cx.notify();
          })
          .child(
            div()
              .relative()
              .w_full()
              .h(6)
              .rounded(3)
              .bg(t.raised)
              .overflow_hidden()
              .child(div().absolute().left(0).top(0).h(6).w(fillW).bg(t.accent ?? "#89b4fa"))
          )
          .child(
            div()
              .absolute()
              .left(knobX)
              .top(5)
              .size(10)
              .rounded(5)
              .bg(t.foreground)
          )
      )
      .child(
        div()
          .text_xs()
          .text_color(t.muted)
          .flex_none()
          .child(dur > 0 ? `${fmtSec(cur)} / ${fmtSec(dur)}` : fmtSec(cur))
      )
      .child(btn("eixo-viewer-aud-loop", this.audioRepeat ? "Loop: On" : "Loop", (_e, cx) => this.toggleAudioRepeat(cx), { active: this.audioRepeat }))
      .child(btn("eixo-viewer-aud-speed", `${speed}×`, (_e, cx) => this.cycleAudioSpeed(cx)));
  }

  renderPdfBar(t, btn) {
    const cur = Number(this.asset?.page || 1);
    const total = Math.max(1, Number(this.asset?.page_count || 1));
    return h_flex()
      .items_center()
      .justify_center()
      .gap(10)
      .px(14)
      .py(7)
      .border_t_1()
      .border_color(t.border)
      .bg(t.surface ?? t.chrome)
      .child(btn("eixo-viewer-pdf-first", "|<", (_e, cx) => this.goToPdfPage(1, cx), { disabled: this.pageLoading || cur <= 1 }))
      .child(btn("eixo-viewer-pdf-prev", "< Prev", (_e, cx) => this.goToPdfPage(cur - 1, cx), { disabled: this.pageLoading || cur <= 1 }))
      .child(
        div()
          .px(10)
          .py(3)
          .rounded(5)
          .bg(t.raised)
          .text_xs()
          .text_color(t.foreground)
          .child(`Page ${cur} / ${total}`)
      )
      .child(btn("eixo-viewer-pdf-next", "Next >", (_e, cx) => this.goToPdfPage(cur + 1, cx), { disabled: this.pageLoading || cur >= total }))
      .child(btn("eixo-viewer-pdf-last", ">|", (_e, cx) => this.goToPdfPage(total, cx), { disabled: this.pageLoading || cur >= total }));
  }

  renderBody(t) {
    const s = settings();
    if (this.loading) {
      return h_flex()
        .flex_1()
        .min_h(0)
        .items_center()
        .justify_center()
        .gap(8)
        .bg(t.background)
        .child(svg("mods/workspace-chrome/spinner.svg").size(16).text_color(t.accent ?? t.foreground).spin(900))
        .child(
          div()
            .text_sm()
            .text_color(t.muted)
            .child(this.machine ? `Fetching from ${this.machine}…` : "Loading…")
        );
    }

    if (this.error) {
      return v_flex()
        .flex_1()
        .min_h(0)
        .items_center()
        .justify_center()
        .gap(8)
        .p(24)
        .bg(t.background)
        .child(div().text_sm().font_semibold().text_color(t.blocked ?? "#f38ba8").child("Could not open file"))
        .child(div().text_xs().text_color(t.muted).child(this.error));
    }

    if (this.isAudio()) {
      const dur = Number(this.asset?.duration || 0);
      const cur = this.audioCurrentSecs();
      const frac = dur > 0 ? clamp(cur / dur, 0, 1) : 0;
      const playheadX = Math.max(0, Math.round(this.audioWaveW * frac));
      const codec = (this.asset?.codec || "").toUpperCase();
      const sr = this.asset?.sample_rate ? `${(this.asset.sample_rate / 1000).toFixed(1)} kHz` : "";
      const ch = this.asset?.channels === 1 ? "Mono" : this.asset?.channels === 2 ? "Stereo" : this.asset?.channels ? `${this.asset.channels}ch` : "";
      const br = this.asset?.bit_rate ? `${Math.round(this.asset.bit_rate / 1000)} kbps` : "";
      const details = [codec, sr, ch, br, dur > 0 ? fmtSec(dur) : "", fmtBytes(this.asset?.size)].filter(Boolean).join(" · ");

      return v_flex()
        .flex_1()
        .min_h(0)
        .items_center()
        .justify_center()
        .gap(16)
        .p(28)
        .bg(t.background)
        .child(
          v_flex()
            .w_full()
            .max_w(880)
            .gap(12)
            .p(20)
            .rounded(12)
            .border_1()
            .border_color(t.border)
            .bg(t.surface ?? t.chrome ?? t.background)
            .child(
              h_flex()
                .items_center()
                .justify_between()
                .gap(8)
                .child(div().text_sm().font_semibold().text_color(t.foreground).truncate().child(this.title || this.asset?.name || "Audio"))
                .child(
                  div()
                    .px(7)
                    .py(2)
                    .rounded(4)
                    .bg(t.raised)
                    .text_xs()
                    .text_color(this.audioPlaying ? (t.done ?? t.accent ?? t.foreground) : t.muted)
                    .flex_none()
                    .child(this.audioPlaying ? "Playing" : "Paused")
                )
            )
            .when(Boolean(this.asset?.rel), (el) =>
              el.child(
                div()
                  .id("eixo-viewer-aud-wave")
                  .relative()
                  .w_full()
                  .h(180)
                  .rounded(8)
                  .border_1()
                  .border_color(t.border)
                  .overflow_hidden()
                  .cursor_pointer()
                  .on_size_change((size, cx) => {
                    const z = settings()?.zoom || 1;
                    const w = Math.max(80, Math.round(size.width / z));
                    if (Math.abs(w - this.audioWaveW) > 2) {
                      this.audioWaveW = w;
                      cx.notify();
                    }
                  })
                  .on_mouse_down("left", (e, cx) => {
                    cx.stop_propagation();
                    this.handle.focus();
                    if (dur <= 0) return;
                    const z = settings()?.zoom || 1;
                    const barX = e.bounds ? e.bounds.x / z : 0;
                    const barW = e.bounds ? Math.max(1, e.bounds.width / z) : this.audioWaveW;
                    const nextFrac = clamp((e.position.x / z - barX) / barW, 0, 1);
                    const nextPos = nextFrac * dur;
                    this.audioScrubDrag = { barX, barW, wasPlaying: this.audioPlaying };
                    this.audioPos = nextPos;
                    this.audioStartOffset = nextPos;
                    cx.notify();
                  })
                  .child(image(this.asset.rel).absolute().inset_0().w_full().h_full())
                  .when(playheadX > 0, (wbox) =>
                    wbox.child(div().absolute().left(0).top(0).bottom(0).w(playheadX).bg(t.accent ?? "#89b4fa").opacity(0.14))
                  )
                  .child(div().absolute().left(clamp(playheadX, 0, Math.max(0, this.audioWaveW - 2))).top(0).bottom(0).w(2).bg(t.accent ?? "#89b4fa"))
              )
            )
            .child(div().text_xs().text_color(t.muted).child(details))
        );
    }

    if (this.isBinary()) {
      return v_flex()
        .flex_1()
        .min_h(0)
        .items_center()
        .justify_center()
        .gap(10)
        .p(24)
        .bg(t.background)
        .child(div().text_sm().font_semibold().text_color(t.foreground).child(this.asset?.name || "Binary file"))
        .child(
          div()
            .text_xs()
            .text_color(t.muted)
            .child([this.asset?.mime || "application/octet-stream", fmtBytes(this.asset?.size)].filter(Boolean).join(" · "))
        )
        .child(
          div()
            .text_xs()
            .text_color(t.dim)
            .child("Binary file — use Download or Open Native below.")
        );
    }

    if (this.isMarkdown() && this.viewMode === "rendered") {
      const mdText = this.asset?.text || "";
      const mdId = `eixo-viewer-md-${this.loadSeq}-${this.asset?.name || "doc"}`;
      const segs = Array.isArray(this.asset?.md_segments) ? this.asset.md_segments : null;
      if (segs && segs.some((seg) => seg.type === "mermaid")) {
        const monoFont = s?.font_family || undefined;
        const monoSize = Math.max(11, (s?.font_size || 13) - 1);
        const uiSize = s?.ui_font_size || 14;
        const toneColor = (tone) => {
          switch (tone) {
            case "magenta": return t.ansi5 ?? t.accent ?? t.foreground;
            case "green": return t.ansi2 ?? t.foreground;
            case "blue": return t.ansi4 ?? t.accent ?? t.foreground;
            case "orange": return t.ansi1 ?? t.ansi3 ?? t.accent ?? t.foreground;
            case "yellow": return t.ansi3 ?? t.foreground;
            case "cyan": return t.ansi6 ?? t.accent ?? t.foreground;
            case "accent": return t.accent ?? t.ansi4 ?? t.foreground;
            case "border": return t.border ?? t.muted ?? t.foreground;
            case "muted": return t.muted ?? t.dim ?? t.foreground;
            case "none": return t.foreground;
            default: return t.foreground;
          }
        };
        const contrastOn = (hex) => {
          if (typeof hex !== "string" || !/^#[0-9a-fA-F]{6}$/.test(hex)) return t.foreground;
          const r = parseInt(hex.slice(1, 3), 16);
          const g = parseInt(hex.slice(3, 5), 16);
          const b = parseInt(hex.slice(5, 7), 16);
          return (r * 299 + g * 587 + b * 114) / 1000 >= 128 ? "#10121c" : "#f5f5fa";
        };
        const children = segs.map((seg, idx) => {
          if (seg.type === "mermaid" && Array.isArray(seg.rows)) {
            const label = seg.kind ? `mermaid · ${seg.kind}` : "mermaid";
            const rowEls = seg.rows.map((row) =>
              h_flex()
                .flex_shrink_0()
                .children(
                  row.length === 0
                    ? [div().when(Boolean(monoFont), (el) => el.font_family(monoFont)).text_size(monoSize).child(" ")]
                    : row.map((sp) => {
                        let el = div()
                          .flex_shrink_0()
                          .whitespace_nowrap()
                          .when(Boolean(monoFont), (el) => el.font_family(monoFont))
                          .text_size(monoSize)
                          .text_color(sp.fg || (sp.bg ? contrastOn(sp.bg) : toneColor(sp.tone)));
                        if (sp.bg) el = el.bg(sp.bg);
                        if (sp.bold) el = el.font_bold();
                        if (sp.italic) el = el.italic();
                        return el.child(sp.text);
                      })
                )
            );
            return div()
              .flex_shrink_0()
              .rounded(8)
              .bg(t.surface ?? t.chrome ?? t.background)
              .border_1()
              .border_color(t.border)
              .overflow_hidden()
              .child(
                div()
                  .px(12)
                  .py(6)
                  .border_b_1()
                  .border_color(t.border)
                  .text_xs()
                  .text_color(t.muted)
                  .child(label)
              )
              .child(
                div()
                  .id(`eixo-viewer-mmd-${this.loadSeq}-${idx}`)
                  .overflow_x_scrollbar()
                  .p(14)
                  .child(v_flex().gap(0).children(rowEls))
              );
          }
          const chunk = (seg.text || "").trim();
          if (!chunk) return null;
          return div()
            .flex_shrink_0()
            .w_full()
            .child(
              TextView.markdown(`${mdId}-seg-${idx}`, chunk)
                .selectable(true)
                .on_link_click((url, cx) => this.handleMarkdownLink(url, cx))
                .text_color(t.foreground)
                .text_size(uiSize)
            );
        }).filter(Boolean);

        return v_flex()
          .id("eixo-viewer-md-scroll")
          .flex_1()
          .min_w(0)
          .min_h(0)
          .bg(t.background)
          .overflow_y_scrollbar()
          .gap(16)
          .p(24)
          .children(children);
      }
      return div()
        .id("eixo-viewer-md-scroll")
        .flex_1()
        .min_w(0)
        .min_h(0)
        .bg(t.background)
        .p(24)
        .child(
          TextView.markdown(mdId, mdText)
            .selectable(true)
            .scrollable(true)
            .on_link_click((url, cx) => this.handleMarkdownLink(url, cx))
            .size_full()
            .text_color(t.foreground)
            .text_size(s?.ui_font_size || 14)
        );
    }

    if (this.showsEditor()) {
      if (!this.editor && this.asset) {
        this.buildEditor(this.asset.text || "", this.asset.language || "txt", this.line);
      }
      return div()
        .id("eixo-viewer-editor-wrap")
        .flex_1()
        .min_w(0)
        .min_h(0)
        .bg(t.background)
        .child(
          this.editor
            ? Editor.new(this.editor)
                .font_family(s?.font_family || undefined)
                .text_size(s?.font_size || 13)
                .size_full()
            : div().p(16).text_xs().text_color(t.dim).child("Loading source…")
        );
    }

    // Image / Video / PDF Page / HTML Snapshot zoomable & pannable canvas
    const drawW = this.asset?.width ? Math.max(1, this.asset.width * this.scale) : 0;
    const drawH = this.asset?.height ? Math.max(1, this.asset.height * this.scale) : 0;
    const imgLeft = this.viewW / 2 + this.panX - drawW / 2;
    const imgTop = this.viewH / 2 + this.panY - drawH / 2;
    const curRel = this.isVideo() ? frameRel(this.asset, this.frameIdx) : this.asset?.rel;
    const prevRel = this.isVideo() ? frameRel(this.asset, this.prevFrameIdx) : null;
    const prewarmRels = [];
    if (this.isVideo() && this.readyFrames > 2) {
      for (const off of [1, 2]) {
        const idx = this.frameIdx + off;
        if (idx < this.readyFrames) prewarmRels.push(frameRel(this.asset, idx));
        else if (this.videoDone) prewarmRels.push(frameRel(this.asset, idx % this.readyFrames));
      }
    }

    return div()
      .id("eixo-viewer-canvas")
      .relative()
      .flex_1()
      .min_w(0)
      .min_h(0)
      .overflow_hidden()
      .bg(t.background)
      .when(Boolean(this.asset) && !this.drag, (el) => el.cursor_grab())
      .when(Boolean(this.drag), (el) => el.cursor_grabbing())
      .on_size_change((size, cx) => {
        const z = settings()?.zoom || 1;
        const w = Math.max(64, size.width / z);
        const h = Math.max(64, size.height / z);
        const changed = Math.abs(w - this.viewW) > 1 || Math.abs(h - this.viewH) > 1;
        this.viewW = w;
        this.viewH = h;
        this.hasSized = true;
        if (this.fitPending && this.asset) {
          this.applyFit();
          cx.notify();
        } else if (changed) {
          cx.notify();
        }
      })
      .on_scroll_wheel((e, cx) => this.onWheel(e, cx))
      .on_pinch((e, cx) => this.onPinch(e, cx))
      .on_mouse_down("left", (e, cx) => {
        cx.stop_propagation();
        this.handle.focus();
        if (!this.asset) return;
        if (e.click_count === 2) {
          const fit = this.fitScale();
          const pt = this.localPoint(e);
          if (Math.abs(this.scale - fit) < 0.03) {
            this.setExactScale(Math.abs(fit - 1.0) > 0.05 ? 1.0 : 2.0, pt.x, pt.y);
          } else {
            this.applyFit();
          }
          cx.notify();
          return;
        }
        const z = settings()?.zoom || 1;
        this.drag = {
          startX: e.position.x / z,
          startY: e.position.y / z,
          origPanX: this.panX,
          origPanY: this.panY,
        };
        cx.notify();
      })
      .when(Boolean(curRel) && drawW > 0 && drawH > 0, (el) =>
        el.child(
          div()
            .absolute()
            .left(imgLeft)
            .top(imgTop)
            .w(drawW)
            .h(drawH)
            .border_1()
            .border_color(t.border)
            .children(
              prewarmRels.map((rel) => image(rel).absolute().left(0).top(0).w(1).h(1).opacity(0.001))
            )
            .when(Boolean(prevRel) && prevRel !== curRel, (box) =>
              box.child(image(prevRel).absolute().inset_0().w(drawW).h(drawH))
            )
            .child(image(curRel).absolute().inset_0().w(drawW).h(drawH))
        )
      );
  }

  render(cx) {
    if (!checking()) {
      const latest = readFocusedRequest();
      const nextSeq = Number(latest?.seq || 0);
      const sameTerminal = !this.terminal || latest?.terminal === this.terminal;
      if (latest && sameTerminal) {
        if (this.resolvingInitial && !isAlreadyAcked(latest)) {
          this.applyLiveRequest(latest, cx);
        } else if (!this.resolvingInitial && nextSeq > this.requestSeq) {
          this.applyLiveRequest(latest, cx);
        }
      }
      if (this.isVideo() && this.playing && !this.playTimer && window()?.visible !== false) {
        this.startPlayTimer(cx);
      }
    }

    const t = theme();
    const stop = (_e, cx) => cx.stop_propagation();
    const btn = (id, label, onClick, { primary = false, active = false, disabled = false } = {}) =>
      div()
        .id(id)
        .px(10)
        .py(5)
        .rounded(6)
        .text_xs()
        .font_medium()
        .flex_none()
        .when(!disabled, (el) => el.cursor_pointer())
        .when(disabled, (el) => el.opacity(0.45))
        .bg(primary ? (t.accent ?? "#89b4fa") : active ? (t.selected ?? t.raised) : (t.raised ?? t.surface))
        .text_color(primary ? (t.accent_foreground ?? "#11111b") : active ? t.foreground : t.muted)
        .when(!disabled, (el) =>
          el.hover((s) => (primary ? s.opacity(0.9) : s.bg(t.hover).text_color(t.foreground)))
        )
        .on_mouse_down("left", stop)
        .when(!disabled, (el) => el.on_click(onClick))
        .child(label);

    const modeLabel = this.isVideo()
      ? "Video"
      : this.isAudio()
      ? "Audio"
      : this.isPdf()
      ? `PDF · ${this.asset?.page || 1}/${this.asset?.page_count || 1}`
      : this.isHtml()
      ? this.viewMode === "preview" && this.asset?.has_preview ? "HTML" : "HTML Source"
      : this.isMarkdown()
      ? this.viewMode === "rendered" ? "Markdown" : "Markdown Source"
      : this.isCode()
      ? (this.asset?.language || "Text").toUpperCase()
      : this.isBinary()
      ? "Binary"
      : this.mode === "before"
      ? "Before"
      : this.mode === "after"
      ? "After"
      : this.mode === "side"
      ? "Side-by-Side"
      : "";

    const baseHeading = this.title || this.asset?.name || basenamePosix(this.path) || "Eixo Viewer";
    const heading = this.line && (this.isCode() || this.isMarkdown() || this.isHtml())
      ? `${baseHeading}:L${this.line}`
      : baseHeading;

    const pct = Math.round(this.scale * 100);
    const dispW = this.asset?.orig_width || this.asset?.width || 0;
    const dispH = this.asset?.orig_height || this.asset?.height || 0;
    const dims = this.showsImageCanvas() && dispW && dispH ? `${dispW}×${dispH}` : "";
    const lineMeta = (this.isCode() || this.isMarkdown() || this.isHtml()) && this.asset?.line_count
      ? `${this.asset.line_count} lines${this.asset.truncated ? " (truncated)" : ""}`
      : "";
    const fsize = fmtBytes(this.asset?.size);
    const metaParts = [
      this.asset?.name,
      dims,
      lineMeta,
      fsize,
      this.showsImageCanvas() && this.asset ? `${pct}%` : "",
    ].filter(Boolean);

    const hintText = this.isVideo()
      ? "Space play/pause · ,/. step · Scroll zoom · Drag pan"
      : this.isAudio()
      ? "Space play/pause · ←/→ seek ±5s · r loop · d download · o open native"
      : this.isPdf()
      ? "PgUp/PgDn pages · Scroll zoom · Drag pan · 0 Fit · 1 1:1"
      : this.isHtml()
      ? "v toggle Preview/Source · Scroll zoom · Drag pan"
      : this.isMarkdown()
      ? "v toggle Rendered/Source · Click links · Drag to select"
      : this.isCode()
      ? "w toggle wrap · Drag to select & copy · Esc close"
      : this.isBinary()
      ? "d Download · o Open Native · Esc close"
      : "Scroll to zoom · Drag to pan · Double-click Fit/1:1";

    return v_flex()
      .id("eixo-viewer-root")
      .size_full()
      .rounded(10)
      .border_1()
      .border_color(t.border)
      .bg(t.popover ?? t.surface ?? t.background)
      .text_color(t.foreground)
      .overflow_hidden()
      .track_focus(this.handle)
      .on_key_down((e, cx) => this.onKeyDown(e, cx))
      .on_window_mouse_move((e, cx) => {
        const z = settings()?.zoom || 1;
        if (this.audioScrubDrag) {
          if (e.pressed_button !== "left") {
            const wasPlaying = this.audioScrubDrag.wasPlaying;
            this.audioScrubDrag = null;
            if (wasPlaying) this.startAudioAt(this.audioPos, cx);
            else cx.notify();
            return;
          }
          const dur = Number(this.asset?.duration || 0);
          if (dur > 0) {
            const frac = clamp((e.position.x / z - this.audioScrubDrag.barX) / this.audioScrubDrag.barW, 0, 1);
            this.audioPos = frac * dur;
            this.audioStartOffset = this.audioPos;
            cx.notify();
          }
          return;
        }
        if (this.scrubDrag) {
          if (e.pressed_button !== "left") {
            this.scrubDrag = null;
            cx.notify();
            return;
          }
          const frac = (e.position.x / z - this.scrubDrag.barX) / this.scrubDrag.barW;
          this.seekToFraction(frac, cx);
          return;
        }
        if (!this.drag) return;
        if (e.pressed_button !== "left") {
          this.drag = null;
          cx.notify();
          return;
        }
        this.panX = this.drag.origPanX + (e.position.x / z - this.drag.startX);
        this.panY = this.drag.origPanY + (e.position.y / z - this.drag.startY);
        cx.notify();
      })
      .on_window_mouse_up("left", (_e, cx) => {
        if (this.audioScrubDrag) {
          const wasPlaying = this.audioScrubDrag.wasPlaying;
          this.audioScrubDrag = null;
          if (wasPlaying) this.startAudioAt(this.audioPos, cx);
          else cx.notify();
          return;
        }
        if (this.drag || this.scrubDrag) {
          this.drag = null;
          this.scrubDrag = null;
          cx.notify();
        }
      })
      // Header bar
      .child(
        h_flex()
          .items_center()
          .justify_between()
          .gap(10)
          .px(14)
          .py(9)
          .border_b_1()
          .border_color(t.border)
          .bg(t.chrome ?? t.surface)
          .child(
            h_flex()
              .items_center()
              .gap(8)
              .flex_1()
              .min_w(0)
              .when(this.history.length > 0, (el) =>
                el.child(btn("eixo-viewer-back", "← Back", (_e, cx) => this.goBack(cx)))
              )
              .child(div().text_sm().font_semibold().text_color(t.foreground).truncate().child(heading))
              .when(Boolean(modeLabel), (el) =>
                el.child(
                  div()
                    .px(6)
                    .py(2)
                    .rounded(4)
                    .bg(t.selected ?? t.raised)
                    .text_xs()
                    .text_color(t.foreground)
                    .flex_none()
                    .child(modeLabel)
                )
              )
              .when(Boolean(this.machine), (el) =>
                el.child(
                  div()
                    .px(6)
                    .py(2)
                    .rounded(4)
                    .bg(t.raised)
                    .text_xs()
                    .text_color(t.accent ?? t.foreground)
                    .flex_none()
                    .child(`SSH · ${this.machine}`)
                )
              )
          )
          .child(
            h_flex()
              .items_center()
              .gap(6)
              .flex_none()
              .when(this.hasCompare(), (el) =>
                el
                  .child(btn("eixo-viewer-mode-side", "Side-by-Side", (_e, cx) => this.switchMode("side", cx), { active: this.mode === "side" }))
                  .child(btn("eixo-viewer-mode-before", "Before", (_e, cx) => this.switchMode("before", cx), { active: this.mode === "before" }))
                  .child(btn("eixo-viewer-mode-after", "After", (_e, cx) => this.switchMode("after", cx), { active: this.mode === "after" }))
              )
              .when(!this.loading && this.isHtml() && Boolean(this.asset?.has_preview), (el) =>
                el
                  .child(btn("eixo-viewer-html-preview", "Preview", (_e, cx) => this.setViewMode("preview", cx), { active: this.viewMode === "preview" }))
                  .child(btn("eixo-viewer-html-source", "Source", (_e, cx) => this.setViewMode("source", cx), { active: this.viewMode === "source" }))
              )
              .when(!this.loading && this.isMarkdown(), (el) =>
                el
                  .child(btn("eixo-viewer-md-rendered", "Rendered", (_e, cx) => this.setViewMode("rendered", cx), { active: this.viewMode === "rendered" }))
                  .child(btn("eixo-viewer-md-source", "Source", (_e, cx) => this.setViewMode("source", cx), { active: this.viewMode === "source" }))
              )
              .when(!this.loading && this.showsEditor(), (el) =>
                el.child(btn("eixo-viewer-wrap", this.softWrap ? "Wrap: On" : "Wrap: Off", (_e, cx) => this.toggleSoftWrap(cx), { active: this.softWrap }))
              )
              .child(btn("eixo-viewer-close", "✕", () => this.closeSelf()))
          )
      )
      // Main body (Image / Video / PDF / HTML / Markdown / Code / Binary)
      .child(this.renderBody(t))
      // Video playback bar
      .when(!this.loading && !this.error && this.isVideo(), (el) => el.child(this.renderVideoBar(t, btn)))
      // Audio playback bar
      .when(!this.loading && !this.error && this.isAudio(), (el) => el.child(this.renderAudioBar(t, btn)))
      // PDF pagination bar (when multi-page)
      .when(!this.loading && !this.error && this.isPdf() && Number(this.asset?.page_count || 1) > 1, (el) =>
        el.child(this.renderPdfBar(t, btn))
      )
      // Bottom toolbar: info + zoom controls (when canvas) + Download + Open Native
      .child(
        h_flex()
          .items_center()
          .justify_between()
          .gap(10)
          .px(14)
          .py(9)
          .border_t_1()
          .border_color(t.border)
          .bg(t.chrome ?? t.surface)
          .child(
            h_flex()
              .items_center()
              .gap(8)
              .flex_1()
              .min_w(0)
              .child(div().text_xs().text_color(t.muted).truncate().child(metaParts.join(" · ")))
              .when(Boolean(this.statusMsg), (el) =>
                el.child(
                  div()
                    .px(7)
                    .py(2)
                    .rounded(4)
                    .bg(t.raised)
                    .text_xs()
                    .text_color(t.done ?? t.accent ?? t.foreground)
                    .flex_none()
                    .child(this.statusMsg)
                )
              )
              .when(!this.statusMsg && Boolean(this.asset), (el) =>
                el.child(div().text_xs().text_color(t.dim).flex_none().child(hintText))
              )
          )
          .child(
            h_flex()
              .items_center()
              .gap(6)
              .flex_none()
              .when(this.showsImageCanvas(), (el) =>
                el
                  .child(btn("eixo-viewer-zoom-out", "−", (_e, cx) => { this.applyZoom(1 / 1.25); cx.notify(); }, { disabled: !this.asset }))
                  .child(btn("eixo-viewer-zoom-fit", "Fit", (_e, cx) => { this.applyFit(); cx.notify(); }, { disabled: !this.asset }))
                  .child(btn("eixo-viewer-zoom-100", "1:1", (_e, cx) => { this.setExactScale(1.0); this.panX = 0; this.panY = 0; cx.notify(); }, { disabled: !this.asset, active: Boolean(this.asset) && Math.abs(this.scale - 1.0) < 0.02 }))
                  .child(btn("eixo-viewer-zoom-in", "+", (_e, cx) => { this.applyZoom(1.25); cx.notify(); }, { disabled: !this.asset }))
                  .child(div().w(1).h(18).bg(t.border))
              )
              .child(btn("eixo-viewer-download", "Download", (_e, cx) => this.download(cx), { disabled: !this.asset }))
              .child(btn("eixo-viewer-open-native", "Open Native", (_e, cx) => this.openNative(cx), { primary: true, disabled: !this.asset }))
          )
      );
  }
}
