import assert from "node:assert/strict";
import { test } from "node:test";
import { setImmediate } from "node:timers/promises";
import { PerformKeys } from "../../../performKeys.ts";

test("slow IPC preserves order, suppresses repeated presses and releases on blur", async () => {
  const calls = [];
  const first = Promise.withResolvers();
  const keys = new PerformKeys({
    performKey(generation, code, down) {
      calls.push([generation, code, down]);
      return first.promise;
    },
    releasePerformKeys(generation) {
      calls.push([generation]);
      return Promise.resolve();
    }
  }, assert.fail);
  keys.press(1, "KeyA");
  keys.press(1, "KeyA");
  assert.equal(keys.release("KeyA"), true);
  keys.press(1, "KeyB");
  keys.blur(1);
  assert.equal(keys.release("KeyB"), false);
  await setImmediate();
  assert.deepEqual(calls, [[1, "KeyA", true]]);
  first.resolve();
  await setImmediate();
  assert.deepEqual(calls, [[1, "KeyA", true], [1, "KeyA", false], [1, "KeyB", true], [1]]);
});

test("a rejected command cannot block the next performance", async () => {
  const calls = [];
  const keys = new PerformKeys({
    performKey(generation, code, down) {
      calls.push([generation, code, down]);
      if (generation === 1) return Promise.reject("stopped");
      return Promise.resolve();
    },
    releasePerformKeys: assert.fail
  }, (error) => calls.push(error));
  keys.press(1, "KeyA");
  keys.press(2, "KeyA");
  keys.release("KeyA");
  keys.blur(undefined);
  await setImmediate();
  assert.deepEqual(calls, [[1, "KeyA", true], "stopped", [2, "KeyA", true], [2, "KeyA", false]]);
});
