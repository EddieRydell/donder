import assert from "node:assert/strict";
import { test } from "node:test";
import { audioPreview, fromCurveAxis, toCurveAxis } from "./curveEditing.ts";

test("editing a different point preserves f32 values through the parameter axis", () => {
  const first = { time: 0, value: Math.fround(0.12345678) };
  for (const range of [null, { min: 0, max: 1 }, { min: 2, max: 2 }, { min: -3, max: -2.9999 }]) {
    const points = toCurveAxis([first, { time: 1, value: 1 }], range);
    points[1].time = 0.9;
    const result = fromCurveAxis(points, range);
    assert.equal(Math.fround(result[0].value), first.value);
    assert.deepEqual(result[1], { time: 0.9, value: 1 });
  }
});

test("only a current successful preview supplies the level for Hold and points for Bake", () => {
  const points = [{ time: 0, value: 0 }, { time: 1, value: 0.5 }];
  const preview = { key: "current", points, error: null };
  assert.deepEqual(audioPreview(preview, "current", true, false), { points, level: 0 });
  assert.deepEqual(audioPreview(preview, "current", true, true), { points, level: undefined });
  for (const result of [
    audioPreview(null, "current", true, false),
    audioPreview(preview, "next", true, false),
    audioPreview(preview, "current", false, false),
    audioPreview({ ...preview, error: "Analysis failed" }, "current", true, false),
    audioPreview({ ...preview, points: [] }, "current", true, false)
  ]) assert.deepEqual(result, { points: [], level: undefined });
});
