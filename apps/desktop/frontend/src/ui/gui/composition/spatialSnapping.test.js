import assert from "node:assert/strict";
import { test } from "node:test";
import { constrainedMove, snapPoint } from "./spatialSnapping.ts";

const point = (xMeters, yMeters, zMeters = 0) => ({ xMeters, yMeters, zMeters });
const settings = { enabled: true, spacingMeters: 0.1, unit: "centimeters" };
const plain = { altKey: false, shiftKey: false };
const shift = { ...plain, shiftKey: true };
const alt = { ...plain, altKey: true };
const origin = point(0.03, 0.02, 2);

test("stationary selections stay off grid and moving anchors snap in world coordinates", () => {
  const move = (delta, modifiers) => constrainedMove(origin, delta, settings, modifiers, [], [], 0.05);
  assert.deepEqual(move(point(0, 0), plain), point(0, 0));
  assert.deepEqual(move(point(0.43, 0.07), plain), point(0.47, 0.08));
  assert.deepEqual(move(point(0.43, 0.07), shift), point(0.4, 0));
  assert.deepEqual(move(point(0.43, 0.07), alt), point(0.43, 0.07));
  assert.deepEqual(move(point(0.43, 0.07), { ...shift, altKey: true }), point(0.43, 0));
});

test("Shift preserves all eight drag directions about an off-grid anchor", () => {
  for (const x of [-1, 0, 1]) {
    for (const y of [-1, 0, 1]) {
      const raw = point(x * 0.32, y * 0.31);
      assert.deepEqual(constrainedMove(origin, raw, settings, shift, [], [], 0.05), point(x * 0.3, y * 0.3));
    }
  }
});

test("a compatible endpoint beats the guide and Alt bypasses both", () => {
  const targets = [{ owner: 5, position: point(0.34, 0.33, 7) }];
  const guides = [{ axis: "x", positionMeters: 0.32 }];
  const move = (modifiers) => constrainedMove(origin, point(0.29, 0.29), settings, modifiers, targets, guides, 0.05);
  assert.deepEqual(move(shift), point(0.31, 0.31));
  assert.deepEqual(move(alt), point(0.29, 0.29));
  // An endpoint off the diagonal leaves Shift free to follow the guide.
  targets[0].position = point(0.32, 0.3);
  assert.deepEqual(move(shift), point(0.29, 0.29));
});

test("fixture grid draws a square while a line uses the closest angle, retaining depth", () => {
  const end = point(-0.48, 0.1, 2);
  assert.deepEqual(snapPoint(end, settings, shift, [], [], 0.05, origin, true), point(-0.27, 0.32, 2));
  assert.deepEqual(snapPoint(end, settings, shift, [], [], 0.05, origin), point(-0.47, 0.02, 2));
});
