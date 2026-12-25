import assert from "node:assert/strict";
import test from "node:test";

import {
  formatSubagentTranscript,
  projectSubagentTurnItem,
  unescapeTruncatedJsonString,
} from "../src/subagentTranscript.ts";

test("projectSubagentTurnItem and formatSubagentTranscript render readonly live subagent work", () => {
  const reasoning = projectSubagentTurnItem({
    id: "r1",
    type: "reasoning",
    status: "completed",
    text: "Checking bridge event routing\nMore internal thought lines",
  } as never);
  assert.equal(reasoning?.entry.kind, "reasoning");
  assert.equal(reasoning?.isStep, false);
  assert.equal(reasoning?.entry.summary, "Checking bridge event routing");
  assert.match(reasoning?.activity ?? "", /Thinking/);

  const grepCmd = projectSubagentTurnItem({
    id: "c-grep",
    type: "command_execution",
    status: "completed",
    input: "grep -n subagent src/tui.rs",
    output: "1:\n2:\n3:\n4:\n5:noisy raw stdout line",
  } as never);
  assert.equal(grepCmd?.entry.kind, "command");
  assert.equal(grepCmd?.entry.actionKind, "search");
  assert.equal(grepCmd?.isStep, true);

  const cmd = projectSubagentTurnItem({
    id: "c1",
    type: "command_execution",
    status: "running",
    input: "cargo test --quiet",
    output: "running 98 tests\nok",
  } as never);
  assert.equal(cmd?.entry.kind, "command");
  assert.equal(cmd?.entry.actionKind, "command");
  assert.equal(cmd?.isStep, true);
  assert.equal(cmd?.activity, "Running cargo test --quiet");

  const readTool = projectSubagentTurnItem({
    id: "t-read",
    type: "dynamic_tool",
    status: "completed",
    toolName: "read_file",
    input: { Path: "/repo/src/state/settings.rs" },
  } as never);
  assert.equal(readTool?.entry.actionKind, "read");
  assert.equal(readTool?.entry.filePath, "/repo/src/state/settings.rs");

  const report = projectSubagentTurnItem({
    id: "t-msg",
    type: "dynamic_tool",
    status: "completed",
    toolName: "send_message",
    input: { Message: "**Audit complete**\n- All subagent hooks are wired." },
  } as never);
  assert.equal(report?.entry.kind, "report");
  assert.equal(report?.entry.actionKind, "report");
  assert.equal(report?.entry.title, "Sent report");

  const ack = projectSubagentTurnItem({
    id: "a1",
    type: "assistant_message",
    status: "completed",
    text: "Audit summary sent to caller agent.",
  } as never);
  assert.equal(ack?.entry.kind, "assistant");

  const log = formatSubagentTranscript({
    title: "Codebase Researcher",
    model: "gemini-4-neon",
    prompt: "Inspect subagent projection",
    status: "running",
    summary: null,
    entries: [
      reasoning!.entry,
      readTool!.entry,
      grepCmd!.entry,
      cmd!.entry,
      report!.entry,
      ack!.entry,
    ],
  });
  assert.match(log, /● Codebase Researcher \(gemini-4-neon\) · running/);
  assert.match(log, /› Inspect subagent projection/);
  assert.match(log, /├─ ◇ Thought: Checking bridge event routing/);
  assert.ok(!log.includes("More internal thought lines"), "thought must stay 1 line");
  assert.match(log, /├─ ✓ Read state\/settings\.rs/);
  assert.match(log, /├─ ✓ Searched grep -n subagent src\/tui\.rs/);
  assert.ok(!log.includes("noisy raw stdout line"), "finished grep stdout must not dump");
  assert.match(log, /├─ ⠋ Running cargo test --quiet/);
  assert.match(log, /└─ ✓ Sent report/);
  assert.match(log, /\*\*Audit complete\*\*/);
  assert.ok(!log.includes("Audit summary sent to caller agent."), "redundant meta-ack must be skipped");
});

test("unescapeTruncatedJsonString decodes valid and truncated JSON-escaped reports and leaves plain text intact", () => {
  const truncatedPayload =
    '"- **Structured entry projection**\\n- **Plain-text**: `kind: \\"report\\"`\n<truncated 493 bytes>';
  const decoded = unescapeTruncatedJsonString(truncatedPayload);
  assert.equal(
    decoded,
    '- **Structured entry projection**\n- **Plain-text**: `kind: "report"`\n\n*(… truncated)*',
  );

  assert.equal(
    unescapeTruncatedJsonString('"line 1\\nline 2\\t\\"quoted\\" \\u2713"'),
    'line 1\nline 2\t"quoted" ✓',
  );
  assert.equal(
    unescapeTruncatedJsonString('"trailing escape\\'),
    "trailing escape",
  );
  assert.equal(
    unescapeTruncatedJsonString("**Plain markdown**\n- item 1"),
    "**Plain markdown**\n- item 1",
  );

  const report = projectSubagentTurnItem({
    id: "t-msg-trunc",
    type: "dynamic_tool",
    status: "completed",
    toolName: "send_message",
    input: { Message: truncatedPayload },
  } as never);
  assert.equal(report?.entry.kind, "report");
  assert.ok(report?.entry.text.includes('\n- **Plain-text**: `kind: "report"`'));
  assert.ok(!report?.entry.text.includes("\\n"));
  assert.ok(!report?.entry.text.includes("<truncated 493 bytes>"));
});
