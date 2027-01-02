/**
 * What eixo can do, and which check shows that it works with a real harness. `node scripts/e2e.mjs
 * --list` prints it. Checks in one lane share sessions and turns, so selecting one also runs the
 * turns that it needs.
 */

/** `turns` is what a lane sends to a model, for a harness that can do everything. */
export const LANES = [
  {
    name: "startup",
    turns: 0,
    checks: {
      probe_auth: "installed, signed in, models listed (driver.probe, auth.status)",
      default_model: "a session without a model",
      skills_slash: "/skills, /skill:, the list behind / (skills.list, slash.list)",
      mcp_list_toggle: "/mcp (mcp.list, mcp.toggle)",
      harness_command: "//name runs the harness's own command",
      usage_summary: "/usage and the limits in the bar (usage.summary)",
    },
  },
  {
    name: "conversation",
    turns: 8,
    checks: {
      basic_stream: "a prompt, and the answer as it comes",
      team_view: "--view: a second client reads along (session.attach)",
      token_session_usage: "the size of the context and the totals",
      tools_read_shell_edit: "reading, running and editing",
      permission_edits: "the mode Edits",
      item_detail: "opening a tool (item.detail)",
      todos: "the list of tasks",
      context_hygiene: "what an interactive session sends besides the prompt",
      title_rename: "/rename",
      model_effort_switch: "/model, /effort (model.select)",
      runtime_mode_switch: "/mode, with the mode Auto (mode.set)",
      rewind: "/rewind, /undo (session.rewind)",
      rollback: "/rollback: files and conversation rollback (session.rollback)",
      permission_safety_check: "what still asks in the mode Bypass",
      fork: "/fork (session.fork)",
      native_resume: "/resume",
    },
  },
  {
    name: "tools of ours",
    turns: 2,
    checks: {
      mcp_show_media: "pictures and diagrams in the conversation",
      question_other: "questions, with an answer of one's own",
      secret_prompt: "commands that need a password (run_with_secret)",
      mcp_tool_call: "an MCP server that eixo hands to the harness",
      image_attachment: "/attach, a pasted picture",
    },
  },
  {
    name: "media for the model",
    turns: 1,
    checks: {
      lean_media: "small copies of images, audio and video for Antigravity (lean_agent_media)",
    },
  },
  {
    name: "subagent pro routing",
    turns: 1,
    checks: {
      subagent_pro_model: 'Antigravity PreToolUse rewrites invoke_subagent Model="pro" to explicit Neon',
    },
  },
  {
    name: "approvals",
    turns: 3,
    checks: {
      permission_ask: "the mode Ask: once, no, and for the session (request.respond)",
      permission_subagent: "a subagent has to ask, too, unless its parent need not",
      subagent: "subagents and what they do",
    },
  },
  { name: "plan", turns: 1, checks: { plan_mode: "/plan and the plan", permission_plan: "what the mode Plan refuses" } },
  {
    name: "running turn",
    turns: 1,
    checks: {
      active_steer: "a message into the running turn (turn.steer)",
      background_task: "/bg: output and stopping (background.stop)",
      context_headless: "what a session without a terminal is told",
    },
  },
  {
    name: "stopped turn",
    turns: 2,
    checks: {
      turn_resume: "/continue (turn.interrupt, turn.resume)",
      context_without_user: "what a session without pictures and user is told",
    },
  },
  {
    name: "whole daemon",
    turns: 4,
    checks: {
      rules: "/rules (rules.list, rules.toggle)",
      title_generated: "the title of a session",
      compact: "/compact (session.compact)",
      permission_bypass_all: "/bypass, the global one (permissions.set)",
    },
  },
  { name: "full context", turns: 3, checks: { auto_compact: "compaction when the context is full (session.setCompactionConfig)" } },
  {
    name: "switch",
    turns: 3,
    checks: {
      switch_harness: "/harness takes the conversation along (session.switchHarness)",
      switch_long: "the same when it is longer than some harnesses take in one prompt",
      switch_compacts: "the same when it is too long for the model",
    },
  },
  {
    name: "terminal",
    turns: 4,
    checks: {
      tui_trust: "the question whether to trust a project that brings hooks or MCP servers",
      tui_start: "the TUI starts, and its daemon with it",
      tui_overlays: "the overlays",
      tui_prompt: "typing a prompt and seeing the answer (session.warm)",
      tui_queue: "a prompt that waits for the turn",
      interrupt_recover: "taking a queued prompt back, Esc, and the next prompt",
      tui_reload: "/reload (daemon.reload)",
      tui_quit: "/exit leaves the terminal as it was",
      tui_resume: "-c",
      cli_headless: "-p",
    },
  },
  {
    name: "team",
    turns: 3,
    checks: {
      team_delegate: "/team, -p --executor: an executor in a worktree, and merging its work",
      team_message: "asking an executor",
      team_cross_harness: "an executor on another harness",
    },
  },
  { name: "team peers", turns: 3, checks: { team_peers: "executors that wait for each other" } },
  { name: "customize", turns: 1, checks: { customize_skill: "the skill for customizing eixo" } },
];

/** What has no check here, because a model adds nothing to it, and where it is tested. */
export const TESTED_ELSEWHERE = {
  "/login, /logout (auth.start, auth.cancel, auth.logout)":
    "/logout in bridge/test/bridge.test.ts, signing in only by hand: a check would sign the user out",
  "/skills: toggle, delete, dedup, update": "bridge/test/skillManager.test.ts, customizeSkill.test.ts. The skills are the user's",
  "retry after an error, and when a limit resets": "bridge/test/turnRecovery.test.ts",
  "eixo subagent, hooks for tasks and subagents": "bridge/test/bridge.test.ts, src/tui/tests.rs, src/tui/hooks.rs",
  "@ files (workspace.files), /attach of files, paste": "bridge/test/presenter.test.ts, src/ui/attachments.rs",
  "sudo and pkexec (secret.askpass, secret.pkexec)": "bridge/test/secrets.test.ts",
  "settings, shortcuts, themes, the bar, plugins": "src/tui/*_tests.rs, src/customize.rs, src/ui",
  "/copy, /export, /diff, /doc, /new, /clear, /fast": "src/tui/tests.rs, src/tui/flow_tests.rs",
  "--setup": "src/setup",
};

export const ALL_FEATURES = LANES.flatMap((lane) => Object.keys(lane.checks));

export function printFeatures() {
  for (const { name, turns, checks } of LANES) {
    console.log(`\n${name} (${turns} turns)`);
    for (const [check, what] of Object.entries(checks)) console.log(`  ${check.padEnd(24)} ${what}`);
  }
  console.log("\nTested without a model");
  for (const [what, where] of Object.entries(TESTED_ELSEWHERE)) console.log(`  ${what}\n    ${where}`);
}
