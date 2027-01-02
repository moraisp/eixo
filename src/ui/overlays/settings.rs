//! The settings list and the shortcut editor.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingId {
    CompactThoughts,
    QuickReturnSecs,
    DoubleEscForceMs,
    VisibleWorkItems,
    CollapsedPromptLines,
    StickyPrompts,
    CollapsePasteLines,
    ResumeWindowTurns,
    MaxCachedImages,
    MediaMaxPngKb,
    MediaMaxEdgePx,
    AttachmentMaxEdgePx,
    VideoPreviewFps,
    VideoMaxFrameKb,
    MediaMinVisibleRows,
    MediaResyncDelayMs,
    MouseScrollLines,
    AutoCopyOnSelection,
    ToastDurationSecs,
    AutoDedupSkills,
    LeanAgentMedia,
    BackgroundTaskHook,
    BackgroundTaskHookAuto,
    BgTerminalMaxLines,
    SubagentHook,
    SubagentHookAuto,
    OpenTextInModal,
    OpenHook,
    OpenHookTimeoutMs,
    OpenFallback,
    BackgroundCompaction,
    AutoCompactPercent,
    IdleCompactionMode,
    TitleGenerationMode,
    AutoResumeOnError,
    AutoResumeMaxRetries,
    AutoResumeOnUsageLimit,
    DefaultModel,
    TeamExecutor,
    /// One of `TEAM_KNOBS`, `PERMISSION_KNOBS` or `SESSION_KNOBS`.
    Team(&'static str),
    SecretHook,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Bool,
    Number,
    Text,
}

#[derive(Debug, Clone, Copy)]
pub struct SettingSpec {
    pub id: SettingId,
    pub key: &'static str,
    pub label: &'static str,
    pub kind: SettingKind,
    pub description: &'static str,
}

pub const SETTINGS_ITEMS: &[SettingSpec] = &[
    SettingSpec {
        id: SettingId::Team("default_permission_mode"),
        key: "default_permission_mode",
        label: "Default permission mode",
        kind: SettingKind::Text,
        description: "What new sessions may do without asking. plan: read-only. ask: nothing that changes something. edits: edits inside the project, except of files that something runs by itself, as in .git or .vscode. auto: what the harness's reviewer lets through. bypass: everything. Shift+Tab changes only the open session.",
    },
    SettingSpec {
        id: SettingId::Team("permission_bypass_all"),
        key: "permission_bypass_all",
        label: "Always bypass permissions",
        kind: SettingKind::Bool,
        description: "Start with bypass on for all sessions and executors, whatever their mode. Only Plan stays read-only. /bypass switches it until eixo closes, without saving it.",
    },
    SettingSpec {
        id: SettingId::Team("bypass_safety_prompts"),
        key: "bypass_safety_prompts",
        label: "Safety checks in bypass",
        kind: SettingKind::Text,
        description: "Harnesses check some dangerous commands even in bypass. ask: show them to you. deny: refuse them at once.",
    },
    SettingSpec {
        id: SettingId::Team("mode_switch_debounce_ms"),
        key: "mode_switch_debounce_ms",
        label: "Mode switch delay",
        kind: SettingKind::Number,
        description: "Milliseconds after the last Shift+Tab until the mode takes effect (0-3000), so that passing by Bypass allows nothing.",
    },
    SettingSpec {
        id: SettingId::Team("request_card_click_guard_ms"),
        key: "request_card_click_guard_ms",
        label: "Request card delay",
        kind: SettingKind::Number,
        description: "Milliseconds in which a request that has just come up takes no click, and no key right after another answer (0-3000).",
    },
    SettingSpec {
        id: SettingId::SecretHook,
        key: "secret_hook",
        label: "Secret prompt hook",
        kind: SettingKind::Text,
        description: "Command that asks for passwords, tokens and keys in place of the built-in card. It gets the request as JSON on stdin and prints the secret. Exit code 1 = declined; any other failure shows the card. Empty = built-in.",
    },
    SettingSpec {
        id: SettingId::Team("secret_hook_timeout_secs"),
        key: "secret_hook_timeout_secs",
        label: "Secret hook timeout",
        kind: SettingKind::Number,
        description: "Seconds that the secret prompt hook may take before the built-in card asks instead (5-3600).",
    },
    SettingSpec {
        id: SettingId::CompactThoughts,
        key: "compact_thoughts",
        label: "Compact thoughts",
        kind: SettingKind::Bool,
        description: "Hide thoughts inside collapsible tool groups. When false (default), thoughts render inline in chat and split tool calls chronologically.",
    },
    SettingSpec {
        id: SettingId::QuickReturnSecs,
        key: "quick_return_secs",
        label: "Quick-return Esc window",
        kind: SettingKind::Number,
        description: "Pressing Esc once within this many seconds of sending immediately interrupts, cleans context, and restores your message & attachments to the composer (0 = Off).",
    },
    SettingSpec {
        id: SettingId::DoubleEscForceMs,
        key: "double_esc_force_ms",
        label: "Double-Esc force window",
        kind: SettingKind::Number,
        description: "Maximum interval between two Esc presses to force-stop a running turn (200ms–3000ms).",
    },
    SettingSpec {
        id: SettingId::VisibleWorkItems,
        key: "visible_work_items",
        label: "Visible work items",
        kind: SettingKind::Number,
        description: "Number of recent tool calls / thoughts shown inside a collapsed work group (1–25).",
    },
    SettingSpec {
        id: SettingId::CollapsedPromptLines,
        key: "collapsed_prompt_lines",
        label: "Fold long prompts after",
        kind: SettingKind::Number,
        description: "Lines shown for long user prompts before folding behind 'Show full message' (0 = never fold).",
    },
    SettingSpec {
        id: SettingId::StickyPrompts,
        key: "sticky_prompts",
        label: "Sticky prompt bars",
        kind: SettingKind::Bool,
        description: "Pin the active/next user prompt to the top and bottom viewport edges when scrolling up through long threads.",
    },
    SettingSpec {
        id: SettingId::CollapsePasteLines,
        key: "collapse_paste_lines",
        label: "Collapse pasted blocks",
        kind: SettingKind::Number,
        description: "Collapse multi-line pastes of at least N lines into an expandable chip in the composer (0 = never collapse).",
    },
    SettingSpec {
        id: SettingId::ResumeWindowTurns,
        key: "resume_window_turns",
        label: "In-memory turn window",
        kind: SettingKind::Number,
        description: "Active turns kept in memory (5–200). Older turns automatically offload to disk to save RAM and stream back seamlessly in the background as you scroll up.",
    },
    SettingSpec {
        id: SettingId::Team("max_saved_sessions"),
        key: "max_saved_sessions",
        label: "Saved sessions",
        kind: SettingKind::Number,
        description: "Sessions the resume list keeps, over all folders (0 = all, up to 10000). Past that the oldest leave the list for good; their files stay on disk. The list is rewritten after every turn, so thousands of sessions make that a little slower.",
    },
    SettingSpec {
        id: SettingId::Team("handoff_output_chars"),
        key: "handoff_output_chars",
        label: "Tool output handed over",
        kind: SettingKind::Number,
        description: "Characters of each tool output that go along when you switch harness (0-8000). Messages, commands and edits always go along in full. More costs more tokens in the first prompt; what the new model cannot hold is compacted.",
    },
    SettingSpec {
        id: SettingId::Team("rules_max_bytes"),
        key: "rules_max_bytes",
        label: "Size of all rules",
        kind: SettingKind::Number,
        description: "Bytes that the rules of a session may have together (2048-32000). 12000 are about 3,000 tokens. A rule that no longer fits is left out as a whole, and /rules says so. Counts from the next session.",
    },
    SettingSpec {
        id: SettingId::MaxCachedImages,
        key: "max_cached_images",
        label: "Cached terminal images",
        kind: SettingKind::Number,
        description: "How many images stay in memory, to show at once when you scroll back to them (2–64). The terminal only holds those on screen.",
    },
    SettingSpec {
        id: SettingId::MediaMaxPngKb,
        key: "media_max_png_kb",
        label: "Max image payload",
        kind: SettingKind::Number,
        description: "Compressed PNG cap (60–1500 KB) for inline Kitty image/PDF/compare previews so Retina/mobile displays stay crisp while SSH stays fast. Clicking Open always opens the original.",
    },
    SettingSpec {
        id: SettingId::MediaMaxEdgePx,
        key: "media_max_edge_px",
        label: "Max image resolution",
        kind: SettingKind::Number,
        description: "Maximum pixel edge (400–2048 px, default 1200 px) for inline Kitty images so high-DPI mobile/Retina screens render sharply without blurry upscaling.",
    },
    SettingSpec {
        id: SettingId::AttachmentMaxEdgePx,
        key: "attachment_max_edge_px",
        label: "Attached image max edge",
        kind: SettingKind::Number,
        description: "Downscale attached PNG/JPEG/WebP images above this edge (512–4096 px, default 2000 px, 0 = Off) to cut vision tokens and avoid Anthropic's >2000px >20-image limit.",
    },
    SettingSpec {
        id: SettingId::VideoPreviewFps,
        key: "video_preview_fps",
        label: "Video preview FPS",
        kind: SettingKind::Number,
        description: "Maximum playback & extraction frame rate (2–12 FPS) for inline terminal videos to avoid lag over SSH/Wi-Fi. Clicking Open plays the original video.",
    },
    SettingSpec {
        id: SettingId::VideoMaxFrameKb,
        key: "video_max_frame_kb",
        label: "Max video frame size",
        kind: SettingKind::Number,
        description: "Compressed PNG cap per inline video frame (24–180 KB) for low-bandwidth SSH/mobile streaming.",
    },
    SettingSpec {
        id: SettingId::MediaMinVisibleRows,
        key: "media_min_visible_rows",
        label: "Image scroll min rows",
        kind: SettingKind::Number,
        description: "Minimum visible rows required to keep a partially scrolled inline image cropped in view (1–8 rows; 1 = maximum scroll margin until completely off-screen).",
    },
    SettingSpec {
        id: SettingId::MediaResyncDelayMs,
        key: "media_resync_delay_ms",
        label: "SSH/mobile media resync",
        kind: SettingKind::Number,
        description: "Settle delay (60–1000 ms) after terminal resize or focus change before re-syncing Kitty textures for newly attached SSH / Herdr Mobile clients.",
    },
    SettingSpec {
        id: SettingId::MouseScrollLines,
        key: "mouse_scroll_lines",
        label: "Mouse scroll speed",
        kind: SettingKind::Number,
        description: "Number of lines scrolled per mouse wheel tick in the timeline and document viewer (1–12).",
    },
    SettingSpec {
        id: SettingId::AutoCopyOnSelection,
        key: "auto_copy_on_selection",
        label: "Auto-copy on selection",
        kind: SettingKind::Bool,
        description: "Automatically copy selected text to the clipboard when finishing a mouse selection in the timeline or composer.",
    },
    SettingSpec {
        id: SettingId::ToastDurationSecs,
        key: "toast_duration_secs",
        label: "Toast duration",
        kind: SettingKind::Number,
        description: "How many seconds status toast notifications remain visible (1s–15s).",
    },
    SettingSpec {
        id: SettingId::AutoDedupSkills,
        key: "auto_dedup_skills",
        label: "Auto-dedup duplicate skills",
        kind: SettingKind::Bool,
        description: "Automatically merge duplicate real-directory skill copies into .agents/skills while keeping symlinks intact.",
    },
    SettingSpec {
        id: SettingId::LeanAgentMedia,
        key: "lean_agent_media",
        label: "Small media for Antigravity",
        kind: SettingKind::Bool,
        description: "Give Antigravity small copies of large images, audio and video, at the detail its models can use. It sends them again with every request, so large files make each answer slower. Needs magick and ffmpeg. Originals stay as they are.",
    },
    SettingSpec {
        id: SettingId::BackgroundTaskHook,
        key: "background_task_hook",
        label: "Background task hook",
        kind: SettingKind::Text,
        description: "External shell command to view background tasks instead of the built-in bottom terminal (e.g. tmux, zellij, herdr-core). Placeholders: {log_file} {task_id} {label} {command} {cwd} {action} + EIXO_BG_* env vars. Empty = built-in.",
    },
    SettingSpec {
        id: SettingId::BackgroundTaskHookAuto,
        key: "background_task_hook_auto",
        label: "Auto-run bg task hook",
        kind: SettingKind::Bool,
        description: "When true and Background task hook is configured, also invoke the hook automatically on task start/end (EIXO_BG_ACTION=started|ended).",
    },
    SettingSpec {
        id: SettingId::BgTerminalMaxLines,
        key: "bg_terminal_max_lines",
        label: "Bg terminal height",
        kind: SettingKind::Number,
        description: "Maximum output rows shown inside the built-in bottom background terminal drawer (4–30).",
    },
    SettingSpec {
        id: SettingId::SubagentHook,
        key: "subagent_hook",
        label: "Subagent viewer hook",
        kind: SettingKind::Text,
        description: "External shell command to view subagents read-only instead of the built-in expanding viewer (e.g. tmux, zellij, herdr-core). Placeholders: {log_file} {subagent_id} {label} {model} {prompt} {cwd} {action} + EIXO_SUBAGENT_* / EIXO_BG_* env vars. Empty = built-in.",
    },
    SettingSpec {
        id: SettingId::SubagentHookAuto,
        key: "subagent_hook_auto",
        label: "Auto-run subagent hook",
        kind: SettingKind::Bool,
        description: "When true and Subagent viewer hook is configured, also invoke the hook automatically on subagent start/end (action=started|ended).",
    },
    SettingSpec {
        id: SettingId::OpenTextInModal,
        key: "open_text_in_modal",
        label: "Open text/md in TUI modal",
        kind: SettingKind::Bool,
        description: "Open local text, code, and Markdown links inside the built-in TUI viewer modal first (click [o Open] inside to hand off externally).",
    },
    SettingSpec {
        id: SettingId::OpenHook,
        key: "open_hook",
        label: "External open hook",
        kind: SettingKind::Text,
        description: "Optional host shell command to open URLs/files (e.g. local modal/viewer). Placeholders: {target} {kind} {url} {path} {line} {mime} {title} {remote} {cwd} {before} {after} {compare_mode} + EIXO_OPEN_* env vars. Falls back automatically if unavailable or non-zero exit.",
    },
    SettingSpec {
        id: SettingId::OpenHookTimeoutMs,
        key: "open_hook_timeout_ms",
        label: "Open hook wait timeout",
        kind: SettingKind::Number,
        description: "Milliseconds to wait for open_hook to report success/decline before detaching as a long-running viewer (100ms–10000ms).",
    },
    SettingSpec {
        id: SettingId::OpenFallback,
        key: "open_fallback",
        label: "Fallback when hook unset",
        kind: SettingKind::Number,
        description: "Behavior when no open hook handles a request: auto (TUI modal on SSH/multiplexers; host OS on local GUI), tui_modal (never host OS), or host_os.",
    },
    SettingSpec {
        id: SettingId::BackgroundCompaction,
        key: "background_compaction",
        label: "Background compaction",
        kind: SettingKind::Bool,
        description: "Configures native background compaction for harnesses that support it (Claude precompute, Codex async compaction, OpenCode 2), or prepared fallback on Pi/OpenCode 1 (synced with /context).",
    },
    SettingSpec {
        id: SettingId::AutoCompactPercent,
        key: "auto_compact_percent",
        label: "Auto-compact target",
        kind: SettingKind::Number,
        description: "Auto-compact target for the current harness: Auto (harness default) or 20%–95% (maps to Claude autoCompactWindow / Codex model_auto_compact_token_limit, or between-turn /compact on harnesses without a native knob).",
    },
    SettingSpec {
        id: SettingId::IdleCompactionMode,
        key: "idle_compaction_mode",
        label: "Cache-expiry idle compact",
        kind: SettingKind::Number,
        description: "Idle compaction for Claude sessions: on_return (warn in /context after cache expires; Claude idleCompaction off), before_cache_expires (enables Claude's native idleCompaction), or off.",
    },
    SettingSpec {
        id: SettingId::TitleGenerationMode,
        key: "title_generation_mode",
        label: "Fallback title generation",
        kind: SettingKind::Number,
        description: "How to title new sessions when a harness doesn't emit a native title: cheap (Haiku/mini at low effort) or heuristic (prompt first line, zero extra tokens).",
    },
    SettingSpec {
        id: SettingId::AutoResumeOnError,
        key: "auto_resume_on_error",
        label: "Auto-resume on network error",
        kind: SettingKind::Bool,
        description: "Automatically retry and resume turns interrupted by transient network or retryable provider errors (uses native resumeTurn when supported).",
    },
    SettingSpec {
        id: SettingId::AutoResumeMaxRetries,
        key: "auto_resume_max_retries",
        label: "Auto-resume max retries",
        kind: SettingKind::Number,
        description: "Maximum consecutive automatic retry attempts per turn on transient network/provider errors (0–120; 2s..60s backoff, 0 disables transient retries).",
    },
    SettingSpec {
        id: SettingId::AutoResumeOnUsageLimit,
        key: "auto_resume_on_usage_limit",
        label: "Auto-resume on quota reset",
        kind: SettingKind::Bool,
        description: "Configures native usage-limit auto-continue on Claude (autoContinueAtUsageLimit) and schedules fallback turn resume when a provider fails with a quota reset timer (Esc cancels while waiting).",
    },
    SettingSpec {
        id: SettingId::DefaultModel,
        key: "default_model",
        label: "Default model (harness)",
        kind: SettingKind::Number,
        description: "Startup model & reasoning for the current harness. Set from Model Picker (Alt+M -> ★ Default / Alt+D); press Enter/Left here to clear or save current.",
    },
    SettingSpec {
        id: SettingId::TeamExecutor,
        key: "team_executor",
        label: "Team executor",
        kind: SettingKind::Number,
        description: "Harness, model & effort of the agents that work for the orchestrator of a team. Set from the Team tab of the Model Picker (Alt+M, Tab); press Enter/Left here to clear.",
    },
    SettingSpec {
        id: SettingId::Team("team_default_on"),
        key: "team_default_on",
        label: "Start in team mode",
        kind: SettingKind::Bool,
        description: "New sessions start with team mode on, so that the agent can hand work to executors.",
    },
    SettingSpec {
        id: SettingId::Team("team_max_workers"),
        key: "team_max_workers",
        label: "Executors at the same time",
        kind: SettingKind::Number,
        description: "How many executors work at once (1-12). More of them wait until one is done.",
    },
    SettingSpec {
        id: SettingId::Team("team_auto_open_panes"),
        key: "team_auto_open_panes",
        label: "Executor panes opened",
        kind: SettingKind::Number,
        description: "How many executors subagent_hook shows in a pane of their own as they start (0-12). The others open with a click in the bar.",
    },
    SettingSpec {
        id: SettingId::Team("team_wake"),
        key: "team_wake",
        label: "Wake the orchestrator",
        kind: SettingKind::Text,
        description: "batch: once all executors are done, with one message. each: for every executor. Failures and questions always wake it at once.",
    },
    SettingSpec {
        id: SettingId::Team("team_report_max_chars"),
        key: "team_report_max_chars",
        label: "Report length",
        kind: SettingKind::Number,
        description: "Longest final message that an executor's report passes on to the orchestrator (500-20000 characters). It can read the rest.",
    },
    SettingSpec {
        id: SettingId::Team("team_inline_wait_secs"),
        key: "team_inline_wait_secs",
        label: "Wait for quick results",
        kind: SettingKind::Number,
        description: "Seconds that delegate and message wait for a result before the orchestrator ends its turn (0-50). A result in that time saves it a call.",
    },
    SettingSpec {
        id: SettingId::Team("team_peer_messages"),
        key: "team_peer_messages",
        label: "Messages between executors",
        kind: SettingKind::Number,
        description: "Executors see what the others do, write to them and wait for them. This is how many messages each may send per task (0-100). 0 keeps them apart.",
    },
    SettingSpec {
        id: SettingId::Team("team_worker_tools"),
        key: "team_worker_tools",
        label: "Executor tools",
        kind: SettingKind::Text,
        description: "core: files, commands and the web, which makes the first request of a Claude executor about four times smaller. all: everything its harness has. Other harnesses always have all.",
    },
    SettingSpec {
        id: SettingId::Team("team_worker_skills"),
        key: "team_worker_skills",
        label: "Executors get skills",
        kind: SettingKind::Bool,
        description: "Executors start with the skills of their harness. Off keeps their first request small. Only Claude, Codex and OpenCode can leave skills out.",
    },
    SettingSpec {
        id: SettingId::Team("team_worker_mcp"),
        key: "team_worker_mcp",
        label: "Executors get MCP servers",
        kind: SettingKind::Bool,
        description: "Executors start with the MCP servers of their harness. Off keeps their first request small.",
    },
    SettingSpec {
        id: SettingId::Team("team_claude_cache_ttl"),
        key: "team_claude_cache_ttl",
        label: "Claude executor cache",
        kind: SettingKind::Text,
        description: "How long Claude keeps the prompts of an executor cached. 5m costs less to write, 1h survives longer waits, inherit follows your Claude settings.",
    },
    SettingSpec {
        id: SettingId::Team("team_idle_close_mins"),
        key: "team_idle_close_mins",
        label: "Executors go to sleep after",
        kind: SettingKind::Number,
        description: "Minutes until an executor without work is closed (0 = never). It keeps its conversation, and a message opens it again.",
    },
    SettingSpec {
        id: SettingId::Team("team_headless_max_turns"),
        key: "team_headless_max_turns",
        label: "Executor turns with -p",
        kind: SettingKind::Number,
        description: "Most turns of one executor in a run without a user, `-p --team` (1-100). It ends a team that cannot get something right.",
    },
];

pub fn setting_value_display(app: &AppState, id: SettingId) -> (String, bool) {
    match id {
        SettingId::CompactThoughts => {
            let v = app.settings.compact_thoughts;
            ((if v { "true" } else { "false" }).into(), v)
        }
        SettingId::QuickReturnSecs => {
            let secs = clamp_quick_return_secs(app.settings.quick_return_secs);
            if secs == 0 {
                ("Off".into(), false)
            } else {
                (format!("{secs}s"), true)
            }
        }
        SettingId::DoubleEscForceMs => {
            let ms = clamp_double_esc_force_ms(app.settings.double_esc_force_ms);
            (format!("{ms}ms"), true)
        }
        SettingId::VisibleWorkItems => {
            let n = clamp_visible_work_items(app.settings.visible_work_items);
            (format!("{n}"), true)
        }
        SettingId::CollapsedPromptLines => {
            let n = clamp_collapsed_prompt_lines(app.settings.collapsed_prompt_lines);
            if n == 0 {
                ("Off".into(), false)
            } else {
                (format!("{n} lines"), true)
            }
        }
        SettingId::StickyPrompts => {
            let v = app.settings.sticky_prompts;
            ((if v { "true" } else { "false" }).into(), v)
        }
        SettingId::CollapsePasteLines => {
            let n = clamp_collapse_paste_lines(app.settings.collapse_paste_lines);
            if n == 0 {
                ("Off".into(), false)
            } else {
                (format!("{n} lines"), true)
            }
        }
        SettingId::ResumeWindowTurns => {
            let n = clamp_resume_window_turns(app.settings.resume_window_turns);
            (format!("{n} turns"), true)
        }
        SettingId::MaxCachedImages => {
            let n = clamp_max_cached_images(app.settings.max_cached_images);
            (format!("{n} imgs"), true)
        }
        SettingId::MediaMaxPngKb => {
            let kb = clamp_media_max_png_kb(app.settings.media_max_png_kb);
            (format!("{kb} KB"), true)
        }
        SettingId::MediaMaxEdgePx => {
            let px = clamp_media_max_edge_px(app.settings.media_max_edge_px);
            (format!("{px}px"), true)
        }
        SettingId::AttachmentMaxEdgePx => {
            let px = crate::state::settings::clamp_attachment_max_edge_px(
                app.settings.attachment_max_edge_px,
            );
            if px == 0 {
                ("Off".into(), false)
            } else {
                (format!("{px}px"), true)
            }
        }
        SettingId::VideoPreviewFps => {
            let fps = clamp_video_preview_fps(app.settings.video_preview_fps);
            (format!("{fps} fps"), true)
        }
        SettingId::VideoMaxFrameKb => {
            let kb = clamp_video_max_frame_kb(app.settings.video_max_frame_kb);
            (format!("{kb} KB"), true)
        }
        SettingId::MediaMinVisibleRows => {
            let r = clamp_media_min_visible_rows(app.settings.media_min_visible_rows);
            (format!("{r} {}", if r == 1 { "row" } else { "rows" }), true)
        }
        SettingId::MediaResyncDelayMs => {
            let ms = clamp_media_resync_delay_ms(app.settings.media_resync_delay_ms);
            (format!("{ms}ms"), true)
        }
        SettingId::MouseScrollLines => {
            let n = clamp_mouse_scroll_lines(app.settings.mouse_scroll_lines);
            (format!("{n} lines"), true)
        }
        SettingId::AutoCopyOnSelection => {
            let v = app.settings.auto_copy_on_selection;
            ((if v { "true" } else { "false" }).into(), v)
        }
        SettingId::ToastDurationSecs => {
            let secs = clamp_toast_duration_secs(app.settings.toast_duration_secs);
            (format!("{secs}s"), true)
        }
        SettingId::AutoDedupSkills => {
            let v = app.settings.auto_dedup_skills;
            ((if v { "true" } else { "false" }).into(), v)
        }
        SettingId::LeanAgentMedia => {
            let v = app.settings.lean_agent_media;
            ((if v { "true" } else { "false" }).into(), v)
        }
        SettingId::BackgroundTaskHook => {
            let hook = app.settings.background_task_hook.trim();
            if hook.is_empty() {
                ("Built-in".into(), false)
            } else {
                (truncate_display(hook, 26), true)
            }
        }
        SettingId::BackgroundTaskHookAuto => {
            let v = app.settings.background_task_hook_auto;
            ((if v { "true" } else { "false" }).into(), v)
        }
        SettingId::BgTerminalMaxLines => {
            let n = clamp_bg_terminal_max_lines(app.settings.bg_terminal_max_lines);
            (format!("{n} lines"), true)
        }
        SettingId::SubagentHook => {
            let hook = app.settings.subagent_hook.trim();
            if hook.is_empty() {
                ("Built-in".into(), false)
            } else {
                (truncate_display(hook, 26), true)
            }
        }
        SettingId::SubagentHookAuto => {
            let v = app.settings.subagent_hook_auto;
            ((if v { "true" } else { "false" }).into(), v)
        }
        SettingId::OpenTextInModal => {
            let v = app.settings.open_text_in_modal;
            ((if v { "true" } else { "false" }).into(), v)
        }
        SettingId::OpenHook => {
            let hook = app.settings.open_hook.trim();
            if hook.is_empty() {
                ("Built-in".into(), false)
            } else {
                (truncate_display(hook, 26), true)
            }
        }
        SettingId::SecretHook => {
            let hook = app.settings.secret_hook.trim();
            if hook.is_empty() {
                ("Built-in".into(), false)
            } else {
                (truncate_display(hook, 26), true)
            }
        }
        SettingId::OpenHookTimeoutMs => {
            let ms = crate::state::settings::clamp_open_hook_timeout_ms(
                app.settings.open_hook_timeout_ms,
            );
            (format!("{ms}ms"), true)
        }
        SettingId::OpenFallback => {
            let fb = crate::state::settings::normalize_open_fallback(&app.settings.open_fallback);
            (fb, true)
        }
        SettingId::BackgroundCompaction => {
            let v = app.current_compaction_config().background_compaction;
            ((if v { "ON" } else { "OFF" }).into(), v)
        }
        SettingId::AutoCompactPercent => match app.current_compaction_config().auto_compact_percent
        {
            Some(pct) => (format!("{pct}%"), true),
            None => ("Auto".into(), true),
        },
        SettingId::IdleCompactionMode => {
            let mode = crate::state::settings::normalize_idle_compaction_mode(
                &app.settings.idle_compaction_mode,
            );
            let active = mode != "off";
            (mode, active)
        }
        SettingId::TitleGenerationMode => {
            let mode = crate::state::settings::normalize_title_generation_mode(
                &app.settings.title_generation_mode,
            );
            (mode.clone(), mode == "cheap")
        }
        SettingId::AutoResumeOnError => {
            let v = app.settings.auto_resume_on_error;
            ((if v { "true" } else { "false" }).into(), v)
        }
        SettingId::AutoResumeMaxRetries => {
            let n = crate::state::settings::clamp_auto_resume_max_retries(
                app.settings.auto_resume_max_retries,
            );
            if n == 0 {
                ("Off".into(), false)
            } else {
                let total_secs: u64 = (0..n).map(|i| (2u64 << i.min(8)).min(60)).sum();
                let dur = if total_secs >= 3600 {
                    let h = total_secs / 3600;
                    let m = (total_secs % 3600) / 60;
                    if m > 0 {
                        format!("{h}h {m}m")
                    } else {
                        format!("{h}h")
                    }
                } else if total_secs >= 60 {
                    format!("{}m", total_secs / 60)
                } else {
                    format!("{total_secs}s")
                };
                (format!("{n} (~{dur})"), true)
            }
        }
        SettingId::AutoResumeOnUsageLimit => {
            let v = app.settings.auto_resume_on_usage_limit;
            ((if v { "true" } else { "false" }).into(), v)
        }
        SettingId::DefaultModel => {
            if let Some(def) = app
                .settings
                .default_model_for(&app.driver, app.acp_agent_id.as_deref())
            {
                let mut label = app.model_display_name(&def.model);
                if let Some(ref eff) = def.effort {
                    label.push_str(&format!(" · {eff}"));
                }
                if let Some(ref spd) = def.speed {
                    label.push_str(&format!(" · {spd}"));
                }
                (label, true)
            } else {
                ("Provider default".into(), false)
            }
        }
        SettingId::TeamExecutor => {
            let executor = app.settings.team_executor.as_ref();
            (team_executor_label(app, executor), executor.is_some())
        }
        SettingId::Team(key) => app
            .settings
            .clone()
            .knob(key)
            .map(TeamKnob::display)
            .unwrap_or_default(),
    }
}

pub fn filtered_settings(query: &str) -> Vec<SettingSpec> {
    let q = query.trim().to_lowercase();
    SETTINGS_ITEMS
        .iter()
        .copied()
        .filter(|item| {
            q.is_empty()
                || item.key.to_lowercase().contains(&q)
                || item.label.to_lowercase().contains(&q)
                || item.description.to_lowercase().contains(&q)
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutRow {
    pub id: String,
    pub label: String,
    pub description: String,
    pub slash_cmd: Option<String>,
    pub combo: Option<String>,
    pub default_combo: Option<String>,
    pub customized: bool,
}

pub fn build_shortcut_rows(app: &AppState) -> Vec<ShortcutRow> {
    let mut rows = Vec::new();
    let mut seen_slashes = std::collections::HashSet::<String>::new();

    // 1. Built-in TUI actions (including those with a slash equivalent like /harness, /model, ...).
    for spec in BUILTIN_SHORTCUTS {
        if let Some(slash) = spec.slash_cmd {
            seen_slashes.insert(slash.to_string());
        }
        let combo =
            resolve_shortcut_for_target(spec.id, &app.settings.shortcuts, &app.plugins.commands);
        let default_combo =
            (!spec.default_combo.is_empty()).then(|| spec.default_combo.to_string());
        let desc = match spec.slash_cmd {
            Some(slash) => format!("{} ({slash})", spec.label),
            None => spec.label.to_string(),
        };
        rows.push(ShortcutRow {
            id: spec.id.to_string(),
            label: spec.label.to_string(),
            description: desc,
            slash_cmd: spec.slash_cmd.map(String::from),
            combo,
            default_combo,
            customized: is_shortcut_customized(spec.id, &app.settings.shortcuts),
        });
    }

    // 2. All remaining TUI built-in /commands.
    for &(cmd, desc) in BINDABLE_SLASH_COMMANDS {
        if !seen_slashes.insert(cmd.to_string()) {
            continue;
        }
        let combo =
            resolve_shortcut_for_target(cmd, &app.settings.shortcuts, &app.plugins.commands);
        rows.push(ShortcutRow {
            id: cmd.to_string(),
            label: cmd.to_string(),
            description: desc.to_string(),
            slash_cmd: Some(cmd.to_string()),
            combo,
            default_combo: None,
            customized: is_shortcut_customized(cmd, &app.settings.shortcuts),
        });
    }

    // 3. Commands of plugins.
    for command in &app.plugins.commands {
        let cmd = &command.name;
        if !seen_slashes.insert(cmd.clone()) {
            continue;
        }
        let shortcuts = &app.settings.shortcuts;
        rows.push(ShortcutRow {
            id: cmd.clone(),
            label: cmd.clone(),
            description: match command.description.as_str() {
                "" => format!("Command of the plugin {}", command.plugin),
                description => description.into(),
            },
            slash_cmd: Some(cmd.clone()),
            combo: resolve_shortcut_for_target(cmd, shortcuts, &app.plugins.commands),
            default_combo: Some(command.shortcut.clone()).filter(|keys| !keys.is_empty()),
            customized: is_shortcut_customized(cmd, shortcuts),
        });
    }

    // 4. Dynamic provider /commands from the active harness.
    for sc in &app.slash_commands {
        let bare = sc.name.trim().trim_start_matches('/');
        if bare.is_empty() {
            continue;
        }
        let cmd = format!("/{}", bare.to_ascii_lowercase());
        if !seen_slashes.insert(cmd.clone()) {
            continue;
        }
        let combo =
            resolve_shortcut_for_target(&cmd, &app.settings.shortcuts, &app.plugins.commands);
        let desc = sc
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("Provider command {cmd}"));
        rows.push(ShortcutRow {
            id: cmd.clone(),
            label: cmd.clone(),
            description: desc,
            slash_cmd: Some(cmd.clone()),
            combo,
            default_combo: None,
            customized: is_shortcut_customized(&cmd, &app.settings.shortcuts),
        });
    }

    // 5. Any previously bound custom /command not currently advertised by the active provider.
    for (target_id, val) in &app.settings.shortcuts {
        if !target_id.starts_with('/')
            || val.trim().is_empty()
            || !seen_slashes.insert(target_id.clone())
        {
            continue;
        }
        rows.push(ShortcutRow {
            id: target_id.clone(),
            label: target_id.clone(),
            description: format!("Custom slash command {target_id}"),
            slash_cmd: Some(target_id.clone()),
            combo: Some(val.trim().to_string()),
            default_combo: None,
            customized: true,
        });
    }

    rows
}

pub fn filtered_shortcut_entries(app: &AppState, query: &str) -> Vec<ShortcutRow> {
    let q = query.trim().to_lowercase();
    build_shortcut_rows(app)
        .into_iter()
        .filter(|row| {
            q.is_empty()
                || row.id.to_lowercase().contains(&q)
                || row.label.to_lowercase().contains(&q)
                || row.description.to_lowercase().contains(&q)
                || row
                    .slash_cmd
                    .as_deref()
                    .is_some_and(|s| s.to_lowercase().contains(&q))
                || row
                    .combo
                    .as_deref()
                    .is_some_and(|c| c.to_lowercase().contains(&q))
        })
        .collect()
}

/// The strip of tabs, in the widest form that fits, and the columns it takes.
pub(super) fn settings_tabs(
    area: Rect,
    current: SettingsTab,
    hits: &mut Vec<HitRegion>,
    t: &Theme,
) -> (Vec<Span<'static>>, usize) {
    let label = |tab: SettingsTab, short: bool| match tab {
        SettingsTab::General => "General",
        SettingsTab::Shortcuts if short => "Keys",
        SettingsTab::Shortcuts => "Shortcuts",
        SettingsTab::Bar => "Bar",
        SettingsTab::Colors => "Colors",
        SettingsTab::Plugins => "Plugins",
    };
    let words = |short| SettingsTab::ALL.map(|tab| label(tab, short).width());
    let count = SettingsTab::ALL.len();
    let room = usize::from(area.width);
    let loose = 1 + words(false).iter().sum::<usize>() + 3 * count <= room;
    let short = !loose && 1 + words(false).iter().sum::<usize>() + count > room;

    let mut spans = Vec::new();
    let mut used = 0;
    // In the tight form two tabs share the space between them, and the current one gets it.
    let mut spaced = false;
    for tab in SettingsTab::ALL {
        let is_current = tab == current;
        if loose || !(is_current || spaced) {
            spans.push(Span::raw(" "));
            used += 1;
        }
        let text = match loose || is_current {
            true => format!(" {} ", label(tab, short)),
            false => label(tab, short).to_string(),
        };
        spaced = !loose && is_current;
        let place = Rect::new(area.x + used as u16, area.y, text.width() as u16, 1);
        push_clamped_hit(hits, area, place, UiHit::OverlaySettingsTab(tab));
        used += text.width();
        let style = match is_current {
            true => Style::default()
                .fg(t.accent_fg)
                .bg(t.accent)
                .add_modifier(Modifier::BOLD),
            false => Style::default().fg(t.muted),
        };
        spans.push(Span::styled(text, style));
    }
    (spans, used)
}

pub(super) fn render_settings(frame: &mut Frame, full: Rect, app: &AppState) -> OverlayLayout {
    let t = &app.theme;
    let title = " Settings (/settings) ";
    let tab = app.settings_tab;
    if tab.is_look() {
        return render_look(frame, full, app);
    }
    let capturing_id = app.settings_capturing_shortcut.as_deref();
    let editing_text = app.settings_editing_text.as_ref();

    let (full_hint, desc_text, list_len, max_row_w) = match tab {
        SettingsTab::General => {
            let entries = filtered_settings(&app.overlay_query);
            let natural_label_w = entries
                .iter()
                .map(|item| item.label.width())
                .max()
                .unwrap_or(18)
                .clamp(14, 30);
            let row_w = if entries.is_empty() {
                "  No matching settings.".width()
            } else {
                27 + natural_label_w
            };
            let selected = entries
                .get(app.overlay_selected.min(entries.len().saturating_sub(1)))
                .copied();
            let desc = if let Some((edit_key, _)) = editing_text {
                SETTINGS_ITEMS
                    .iter()
                    .find(|s| s.key == edit_key)
                    .map(|s| format!("{}  ({})", s.description, s.key))
            } else {
                selected.map(|s| {
                    if s.id == SettingId::BackgroundTaskHook
                        && !app.settings.background_task_hook.trim().is_empty()
                    {
                        format!(
                            "Active hook: {} — {}",
                            app.settings.background_task_hook.trim(),
                            s.description
                        )
                    } else if s.id == SettingId::SubagentHook
                        && !app.settings.subagent_hook.trim().is_empty()
                    {
                        format!(
                            "Active hook: {} — {}",
                            app.settings.subagent_hook.trim(),
                            s.description
                        )
                    } else if s.id == SettingId::OpenHook
                        && !app.settings.open_hook.trim().is_empty()
                    {
                        format!(
                            "Active hook: {} — {}",
                            app.settings.open_hook.trim(),
                            s.description
                        )
                    } else {
                        format!("{}  ({})", s.description, s.key)
                    }
                })
            };
            let hint = if editing_text.is_some() {
                " Type command · Enter save · Ctrl+U clear (built-in) · Esc cancel"
            } else {
                " Tab switch · ↑↓ select · ←→/Click/Enter change · Esc close"
            };
            (hint, desc, entries.len(), row_w)
        }
        _ => {
            let entries = filtered_shortcut_entries(app, &app.overlay_query);
            let row_w = entries
                .iter()
                .map(|r| 2 + r.label.width().min(32) + 2 + 16)
                .max()
                .unwrap_or("  No matching shortcuts.".width());
            let selected = entries
                .get(app.overlay_selected.min(entries.len().saturating_sub(1)))
                .cloned();
            let desc = if let Some(cap_id) = capturing_id {
                Some(format!(
                    "Press the key combo for '{cap_id}' (Ctrl+…, Alt+…, Shift+Tab, F1–F12). Backspace/Del unbinds · Esc cancels."
                ))
            } else {
                selected.map(|r| {
                    let def = r
                        .default_combo
                        .as_deref()
                        .map(|d| format!(" · default: {d}"))
                        .unwrap_or_default();
                    format!("{}{def}", r.description)
                })
            };
            let hint = if capturing_id.is_some() {
                " Press shortcut · Backspace unbind · Esc cancel"
            } else {
                " Tab switch · Click/Enter bind · Del unbind · Ctrl+R reset · Esc"
            };
            (hint, desc, entries.len(), row_w)
        }
    };

    let content_w = title.width().max(full_hint.width()).max(max_row_w);
    let w = compact_modal_width(full, content_w, 46, 68);
    let inner_w = w.saturating_sub(2) as usize;

    let desc_rows = desc_text
        .as_deref()
        .map(|s| wrapped_line_rows(s, inner_w.saturating_sub(1)).clamp(1, 10))
        .unwrap_or(0);
    let spacer_rows = usize::from(desc_rows > 0);
    let max_visible_rows = match tab {
        SettingsTab::General => 12,
        _ => 14,
    };
    let list_rows = list_len.clamp(1, max_visible_rows);
    let max_h = (((full.height as u32) * 78 / 100) as u16).max(10);
    // 1 tab bar + 1 filter bar + list_rows + spacer + desc + 1 footer
    let border_color = if capturing_id.is_some() || editing_text.is_some() {
        t.yellow
    } else {
        t.accent
    };
    let h = compact_modal_height(
        full,
        2 + 1 + list_rows + spacer_rows + desc_rows + 1 + 1,
        8,
        max_h,
    );
    let area = centered_fixed_rect(full, w, h);

    let shell = render_modal_shell(
        frame,
        area,
        ModalShellSpec {
            title: "Settings",
            badge: Some(("/settings", t.muted)),
            border_color,
            header_rows: 2,
            footer_rows: 1,
            dividers: true,
        },
        t,
    );

    let mut hits = Vec::new();
    let mut win_start = 0usize;
    let mut win_end = 0usize;

    // Header: Row 0 = Tab bar, Row 1 = Filter bar (or live capture banner)
    if let Some(hdr) = shell.header {
        let tab_rect = Rect {
            x: hdr.x,
            y: hdr.y,
            width: hdr.width,
            height: 1,
        };
        let (mut tab_spans, used) = settings_tabs(tab_rect, tab, &mut hits, t);
        if tab == SettingsTab::Shortcuts
            && !app.settings.shortcuts.is_empty()
            && capturing_id.is_none()
        {
            let reset_lbl = "[Reset defaults]";
            let avail = tab_rect.width as usize;
            if avail > used + reset_lbl.width() + 2 {
                let pad = avail - used - reset_lbl.width() - 1;
                let rx = tab_rect.x.saturating_add((used + pad) as u16);
                push_clamped_hit(
                    &mut hits,
                    tab_rect,
                    Rect {
                        x: rx,
                        y: tab_rect.y,
                        width: reset_lbl.width() as u16,
                        height: 1,
                    },
                    UiHit::OverlayResetShortcuts,
                );
                tab_spans.push(Span::raw(" ".repeat(pad)));
                tab_spans.push(Span::styled(
                    reset_lbl,
                    Style::default()
                        .fg(t.yellow)
                        .add_modifier(Modifier::UNDERLINED),
                ));
            }
        }
        frame.render_widget(Paragraph::new(Line::from(tab_spans)), tab_rect);

        if hdr.height >= 2 {
            let filter_rect = Rect {
                x: hdr.x,
                y: hdr.y.saturating_add(1),
                width: hdr.width,
                height: 1,
            };
            if let Some(cap_id) = capturing_id {
                frame.render_widget(
                    Paragraph::new(Line::from(vec![
                        Span::styled(
                            " ⌨ Recording shortcut for ",
                            Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            cap_id.to_string(),
                            Style::default()
                                .fg(t.fg_bright)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(" …", Style::default().fg(t.yellow)),
                    ])),
                    filter_rect,
                );
            } else if let Some((edit_key, draft)) = editing_text {
                let prefix = " ✎ ";
                let max_text_w = (filter_rect.width as usize)
                    .saturating_sub(prefix.width() + 2)
                    .max(4);
                let shown = if draft.width() > max_text_w {
                    format!("…{}", crate::ui::text::end_that_fits(draft, max_text_w - 1))
                } else {
                    draft.clone()
                };
                let mut spans = vec![Span::styled(
                    prefix,
                    Style::default().fg(t.yellow).add_modifier(Modifier::BOLD),
                )];
                if shown.is_empty() {
                    let placeholder = match edit_key.as_str() {
                        "open_hook" => "Built-in viewer (type shell command or press Enter)",
                        "subagent_hook" => "Built-in subagent panel (type command or press Enter)",
                        "secret_hook" => "Built-in card (type shell command or press Enter)",
                        _ => "Built-in bottom terminal (type command or press Enter)",
                    };
                    spans.push(Span::styled(
                        placeholder,
                        Style::default().fg(t.muted).add_modifier(Modifier::ITALIC),
                    ));
                } else {
                    spans.push(Span::styled(shown, Style::default().fg(t.fg_bright)));
                }
                spans.push(Span::styled("▏", Style::default().fg(t.yellow)));
                frame.render_widget(Paragraph::new(Line::from(spans)), filter_rect);
            } else {
                let ph = match tab {
                    SettingsTab::General => "Filter settings…",
                    _ => "Filter shortcuts or /commands…",
                };
                render_modal_search(frame, filter_rect, &app.overlay_query, ph, t);
            }
        }
    }

    // Body: Active tab list + optional description block
    let room = shell.body.height as usize;
    // On a narrow screen a long description leaves some of the list.
    let avail_for_desc = room.saturating_sub(6).max(room.saturating_sub(2).min(4));
    let shown_desc_h = desc_rows.min(avail_for_desc) as u16;
    let shown_spacer_h = u16::from(shown_desc_h > 0 && shell.body.height >= shown_desc_h + 2);
    let body_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(shown_spacer_h),
            Constraint::Length(shown_desc_h),
        ])
        .split(shell.body);
    let list_area = body_chunks[0];

    match tab {
        SettingsTab::General => {
            let entries = filtered_settings(&app.overlay_query);
            if entries.is_empty() {
                render_modal_empty(frame, list_area, "No matching settings.", t);
            } else {
                let sel_idx = app.overlay_selected.min(entries.len().saturating_sub(1));
                let (start, end) = window_slice(entries.len(), sel_idx, list_area.height as usize);
                win_start = start;
                win_end = end;
                push_list_row_hits(&mut hits, list_area, start, end);
                let natural_label_w = entries
                    .iter()
                    .map(|item| item.label.width())
                    .max()
                    .unwrap_or(18)
                    .clamp(14, 30);
                let max_fit_label = (list_area.width as usize).saturating_sub(20).max(8);
                let label_w = natural_label_w.min(max_fit_label);
                for (offset, item) in entries[start..end].iter().enumerate() {
                    let i = start + offset;
                    let row_y = list_area.y.saturating_add(offset as u16);
                    let is_sel = i == sel_idx;
                    let (val_str, active) = setting_value_display(app, item.id);
                    let chrome = modal_row_chrome(is_sel, active, t.accent, t);
                    let (prefix, val_badge) = match item.kind {
                        SettingKind::Bool => (checkbox(active), format!("[{val_str}]")),
                        SettingKind::Number => ("·  ", format!("‹ {val_str} ›")),
                        SettingKind::Text => {
                            let is_ed = editing_text.is_some_and(|(k, _)| k == item.key);
                            if is_ed {
                                ("✎  ", "[Editing…]".to_string())
                            } else {
                                ("⌘  ", format!("[{val_str}]"))
                            }
                        }
                    };
                    let label_txt = truncate_display(item.label, label_w);
                    let label_pad = label_w.saturating_sub(label_txt.width());
                    let val_color = if active { t.green } else { t.muted };
                    let prefix_color = match item.kind {
                        SettingKind::Bool => val_color,
                        SettingKind::Number => t.cyan,
                        SettingKind::Text => {
                            if active {
                                t.cyan
                            } else {
                                t.muted
                            }
                        }
                    };
                    let label_style = if is_sel {
                        Style::default()
                            .fg(t.fg_bright)
                            .bg(chrome.bg)
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default().fg(t.fg).bg(chrome.bg)
                    };
                    let spans = highlight_modal_spans(
                        vec![
                            chrome.rail,
                            Span::styled(
                                prefix,
                                Style::default()
                                    .fg(prefix_color)
                                    .bg(chrome.bg)
                                    .add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(
                                format!("{label_txt}{}  ", " ".repeat(label_pad)),
                                label_style,
                            ),
                            Span::styled(
                                val_badge,
                                Style::default()
                                    .fg(if is_sel { t.cyan } else { val_color })
                                    .bg(chrome.bg)
                                    .add_modifier(if is_sel {
                                        Modifier::BOLD
                                    } else {
                                        Modifier::empty()
                                    }),
                            ),
                        ],
                        2,
                        &app.overlay_query,
                        t,
                    );
                    render_padded_row(
                        frame,
                        Rect {
                            x: list_area.x,
                            y: row_y,
                            width: list_area.width,
                            height: 1,
                        },
                        spans,
                        chrome.bg,
                    );
                }
            }
        }
        _ => {
            let entries = filtered_shortcut_entries(app, &app.overlay_query);
            if entries.is_empty() {
                render_modal_empty(frame, list_area, "No matching shortcuts or /commands.", t);
            } else {
                let sel_idx = app.overlay_selected.min(entries.len().saturating_sub(1));
                let (start, end) = window_slice(entries.len(), sel_idx, list_area.height as usize);
                win_start = start;
                win_end = end;
                push_list_row_hits(&mut hits, list_area, start, end);
                let row_total_w = list_area.width as usize;
                let badge_col_w = 15usize.min(row_total_w.saturating_sub(14));
                let label_col_w = row_total_w.saturating_sub(badge_col_w + 5).max(10);
                for (offset, row) in entries[start..end].iter().enumerate() {
                    let i = start + offset;
                    let row_y = list_area.y.saturating_add(offset as u16);
                    let is_capturing = capturing_id == Some(row.id.as_str());
                    let is_selected = i == sel_idx;
                    let rail_accent = if is_capturing { t.yellow } else { t.accent };
                    let chrome =
                        modal_row_chrome(is_selected || is_capturing, false, rail_accent, t);
                    let badge = if is_capturing {
                        "[Press key…]".to_string()
                    } else if let Some(ref c) = row.combo {
                        if row.customized {
                            format!("[{c}*]")
                        } else {
                            format!("[{c}]")
                        }
                    } else if row.customized {
                        "[unbound*]".to_string()
                    } else {
                        "—".to_string()
                    };
                    let display_label = if row.label.starts_with('/') {
                        let desc_short = row.description.trim();
                        if desc_short.is_empty() || desc_short == row.label {
                            row.label.clone()
                        } else {
                            format!("{}  {}", row.label, desc_short)
                        }
                    } else if let Some(ref slash) = row.slash_cmd {
                        format!("{} ({slash})", row.label)
                    } else {
                        row.label.clone()
                    };
                    let label_txt = truncate_display(&display_label, label_col_w);
                    let label_pad = label_col_w.saturating_sub(label_txt.width());
                    let badge_color = if is_capturing || row.customized {
                        t.yellow
                    } else if row.combo.is_some() {
                        t.cyan
                    } else {
                        t.muted
                    };
                    let label_style = if is_capturing {
                        Style::default()
                            .fg(t.yellow)
                            .bg(chrome.bg)
                            .add_modifier(Modifier::BOLD)
                    } else if is_selected {
                        Style::default()
                            .fg(t.fg_bright)
                            .bg(chrome.bg)
                            .add_modifier(Modifier::BOLD)
                    } else if row.label.starts_with('/') {
                        Style::default().fg(t.fg_bright).bg(chrome.bg)
                    } else {
                        Style::default().fg(t.fg).bg(chrome.bg)
                    };
                    let spans = highlight_modal_spans(
                        vec![
                            chrome.rail,
                            Span::styled(
                                format!("{label_txt}{} ", " ".repeat(label_pad)),
                                label_style,
                            ),
                            Span::styled(
                                format!("{badge:>badge_col_w$}"),
                                Style::default().fg(badge_color).bg(chrome.bg).add_modifier(
                                    if is_capturing || row.combo.is_some() {
                                        Modifier::BOLD
                                    } else {
                                        Modifier::empty()
                                    },
                                ),
                            ),
                        ],
                        1,
                        &app.overlay_query,
                        t,
                    );
                    render_padded_row(
                        frame,
                        Rect {
                            x: list_area.x,
                            y: row_y,
                            width: list_area.width,
                            height: 1,
                        },
                        spans,
                        chrome.bg,
                    );
                }
            }
        }
    }

    if shown_spacer_h > 0 {
        render_modal_divider(frame, body_chunks[1], t);
    }
    if shown_desc_h > 0 {
        if let Some(ref d) = desc_text {
            let desc = Paragraph::new(Line::from(Span::styled(
                d.clone(),
                Style::default().fg(if capturing_id.is_some() {
                    t.yellow
                } else {
                    t.fg_soft
                }),
            )))
            .wrap(Wrap { trim: true });
            let place = Rect {
                x: body_chunks[2].x + 1,
                width: body_chunks[2].width.saturating_sub(1),
                ..body_chunks[2]
            };
            frame.render_widget(desc, place);
        }
    }

    if let Some(foot) = shell.footer {
        let hint = if (foot.width as usize) < full_hint.width() {
            match (tab, capturing_id.is_some()) {
                (_, true) => " Press shortcut · Del unbind · Esc cancel",
                (SettingsTab::General, false) => " Tab · ←→/Enter change · Esc",
                (_, false) => " Tab · Enter/Click bind · Del · Esc",
            }
        } else {
            full_hint
        };
        if capturing_id.is_some() {
            render_modal_footer_spans(
                frame,
                foot,
                vec![Span::styled(
                    hint.to_string(),
                    Style::default().fg(t.yellow),
                )],
                None,
                t,
            );
        } else {
            render_modal_footer_hint(
                frame,
                foot,
                hint,
                ModalScrollPos::from_window(app.overlay_selected, list_len, win_start, win_end),
                t,
            );
        }
    }

    OverlayLayout {
        modal: shell.modal,
        hits,
        media: Vec::new(),
    }
}
