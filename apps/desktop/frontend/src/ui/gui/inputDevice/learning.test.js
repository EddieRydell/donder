import assert from "node:assert/strict";
import { test } from "node:test";
import { inputKeys, learnAccepts, learnControl } from "./learning.ts";

const limits = { maxChannel: 16, maxControlChange: 119, maxNote: 127, maxOscArgument: 255 };
const pad = {
  id: 1, name: "pad", description: null, kind: "button",
  input: { type: "notes", low: 36, high: 48, channel: null }
};

test("MIDI learning requests all channels only when the heard input is free", () => {
  const heard = { kind: "button", input: { type: "notes", low: 45, high: 45, channel: 10 } };
  const claimed = new Set(inputKeys({ ...pad.input, channel: 1 }, limits));
  assert.equal(learnControl(pad, "input", heard, new Set(), limits).input.channel, null);
  assert.deepEqual(learnControl(pad, "input", heard, claimed, limits).input, heard.input);
  assert.equal(learnAccepts(heard.input, "number"), false);
  const input = { ...heard.input, low: 24, high: 24 };
  assert.deepEqual(learnControl(pad, "high", { ...heard, input }, claimed, limits).input,
    { type: "notes", low: 24, high: 24, channel: null });
});

test("relearning an OSC control keeps its selected argument and calibration", () => {
  const input = { type: "addressRange", path: "/tempo", argument: 2, low: 60, high: 180 };
  const source = { ...pad, kind: "axis", input };
  const heard = { kind: "axis", input: { type: "addressRange", path: "/bpm", argument: 0, low: 0, high: 1 } };
  const changed = learnControl(source, "input", heard, new Set(), limits);
  assert.deepEqual(changed.input, { ...input, path: "/bpm" });
  assert.equal(source.input.path, "/tempo");
});
