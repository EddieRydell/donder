import { test } from "node:test";
import assert from "node:assert/strict";
import { automationWindows } from "./automationWindows.ts";

test("automation controls follow the chosen name and current ordinal in timeline order", () => {
  const clip = (id, name, startSeconds) => ({ id, name, placement: { type: "timed", startSeconds, durationSeconds: 1 } });
  const first = { clipId: 3, window: { low: 0, high: 1 } };
  const second = { clipId: 1, window: { low: 1, high: 0 } };
  const clips = [clip(1, "late", 8), clip(2, "other", 0), clip(3, "early", 4)];
  const { active, options } = automationWindows([second, first], clips, null);
  assert.deepEqual(options.map((o) => o.value), ["early", "late"]);
  assert.equal(active.clipId, first.clipId);
  const selected = automationWindows([second, first], clips, "late").active;
  assert.equal(selected.clipId, second.clipId);
  assert.deepEqual(selected.window, second.window);
  const moved = { ...second, clipId: 2 };
  assert.equal(automationWindows([first, moved], [clip(2, "late", 8), clips[2]], "late").active.clipId, 2);
  assert.equal(automationWindows([first], clips, "late").active.clipId, first.clipId);
});
