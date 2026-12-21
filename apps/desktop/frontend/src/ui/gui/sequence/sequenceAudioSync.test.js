import { test } from "node:test";
import assert from "node:assert/strict";
import { SequenceAudioSync, sequenceAudioKey } from "../../../sequenceAudioSync.ts";

function source(name, revision) {
  const request = { path: "sequence.data.donder", objectKey: name, projectRevision: revision };
  return { key: sequenceAudioKey("one", request, null, 20, 100), request };
}

test("clip edits retain the playhead while new recordings and unloads are serialized", async () => {
  const calls = [];
  const sync = new SequenceAudioSync((request) => {
    calls.push(request?.objectKey ?? null);
    return Promise.resolve(true);
  });
  await sync.synchronize(source("demo", "a"));
  await sync.synchronize(source("demo", "b"));
  await sync.synchronize(source("next", "b"));
  await sync.synchronize(null);
  assert.deepEqual(calls, ["demo", "next", null]);
});

test("a superseded request cannot start playback on the next tab", async () => {
  const calls = [];
  const sync = new SequenceAudioSync((request) => {
    calls.push(request?.objectKey ?? null);
    return Promise.resolve(true);
  });
  const first = sync.synchronize(source("a", "1"));
  const second = sync.synchronize(source("b", "2"));
  await assert.rejects(first, /changed/);
  await second;
  assert.deepEqual(calls, ["b"]);
});

test("a stale response leaves the current recording eligible for retry", async () => {
  let count = 0;
  const sync = new SequenceAudioSync(() => Promise.resolve(++count > 1));
  await assert.rejects(sync.synchronize(source("a", "1")), /revision/);
  await sync.synchronize(source("a", "2"));
  assert.equal(count, 2);
});

test("returning to a tab reloads an audio source the host cleared in between", async () => {
  const calls = [];
  const sync = new SequenceAudioSync((request) => {
    calls.push(request.objectKey);
    return Promise.resolve(true);
  });
  await sync.synchronize(source("demo", "a"), true);
  await sync.synchronize(source("demo", "b"), true);
  await sync.synchronize(source("demo", "c"), false);
  assert.deepEqual(calls, ["demo", "demo"]);
});
