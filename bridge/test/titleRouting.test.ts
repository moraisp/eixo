// Real Bridge title-routing regression tests with isolated scripted drivers.
import assert from "node:assert/strict";
import * as NodeFS from "node:fs";
import { join } from "node:path";
import test, { type TestContext } from "node:test";

import type { ModelSelection, ServerProviderModel } from "@t3tools/contracts";
import * as Effect from "effect/Effect";

import { BridgeFixture, FakeHarness, until } from "./fakeDriver.ts";

interface RecordedTitleCall {
  readonly cwd: string;
  readonly message: string;
  readonly modelSelection: ModelSelection;
}

class ScriptedTitleHarness extends FakeHarness {
  override models: ReadonlyArray<ServerProviderModel> = [];
  readonly titleCalls: Array<RecordedTitleCall> = [];

  override driver(): any {
    const base = super.driver();
    return {
      ...base,
      create: (input: any) =>
        Effect.map(base.create(input), (instance: any) => ({
          ...instance,
          snapshot: {
            ...instance.snapshot,
            getSnapshot: Effect.map(instance.snapshot.getSnapshot, (snap: any) => ({
              ...snap,
              models: this.models,
            })),
          },
          textGeneration: {
            generateThreadTitle: (req: RecordedTitleCall) =>
              Effect.sync(() => {
                this.titleCalls.push({
                  cwd: req.cwd,
                  message: req.message,
                  modelSelection: req.modelSelection,
                });
                return { title: "Local summary" };
              }),
          },
        })),
    };
  }
}

function createFixture(t: TestContext, kind: string, models: ReadonlyArray<ServerProviderModel> = []) {
  const harness = new ScriptedTitleHarness(kind);
  harness.models = models;
  const fx = new BridgeFixture(harness);
  t.after(() => fx.dispose());
  const cwd = join(fx.root, "workspace");
  NodeFS.mkdirSync(cwd, { recursive: true });
  return { harness, fx, bridge: fx.bridge, cwd };
}

test("OpenCode with empty live and cached catalog keeps automatic title generation on ollama/local", async (t) => {
  const { harness, fx, bridge, cwd } = createFixture(t, "opencode", []);
  const { sessionId } = await bridge.createSession({
    driver: "opencode",
    cwd,
    model: "ollama/local",
  });

  const prompt = "Summarize my private local architecture notes";
  await fx.turn(harness, sessionId, prompt);
  await until("generateThreadTitle called", () => harness.titleCalls.length === 1);

  assert.equal(harness.titleCalls.length, 1);
  assert.equal(harness.titleCalls[0]!.message, prompt);
  assert.equal(harness.titleCalls[0]!.modelSelection.model, "ollama/local");
  assert.notEqual(harness.titleCalls[0]!.modelSelection.model, "opencode/big-pickle");
  await until("session.title emitted", () => fx.of("session.title").some((p) => p.title === "Local summary"));
});

test("OpenCode with mismatched remote-only catalog keeps automatic title generation on ollama/local", async (t) => {
  const { harness, fx, bridge, cwd } = createFixture(t, "opencode", [
    { slug: "opencode/big-pickle", name: "Big Pickle", isCustom: false, capabilities: null },
    { slug: "openai/gpt-5-mini", name: "GPT-5 Mini", isCustom: false, capabilities: null },
  ]);
  const { sessionId } = await bridge.createSession({
    driver: "opencode",
    cwd,
    model: "ollama/local",
  });

  const prompt = "Inspect local-only secrets handling";
  await fx.turn(harness, sessionId, prompt);
  await until("generateThreadTitle called", () => harness.titleCalls.length === 1);

  assert.equal(harness.titleCalls.length, 1);
  assert.equal(harness.titleCalls[0]!.message, prompt);
  assert.equal(harness.titleCalls[0]!.modelSelection.model, "ollama/local");
});
