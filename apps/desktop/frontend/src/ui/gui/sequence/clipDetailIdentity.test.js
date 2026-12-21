import { test } from "node:test";
import assert from "node:assert/strict";
import { sameDetailTargets } from "./clipDetailIdentity.ts";

const details = new Map([[1, { id: 1, params: [{ name: "speed", automations: [{ clipId: 2 }] }] }]]);
function document() {
  return {
    sourceRef: { path: "show.data.donder", objectKey: "first" },
    clips: [
      { id: 1, name: "opening", content: { type: "effect", effect: { path: "wash.donder", objectKey: "Wash" } } },
      { id: 2, name: "rise", content: { type: "automation" } }
    ],
    markCollections: [{ id: 1, name: "beats" }]
  };
}

test("ordinary edits can keep the inspector mounted during refresh", () => {
  const next = document();
  next.clips[0].description = "Updated";
  next.clips.push({ id: 3, name: "ending", content: { type: "automation" } });
  assert.equal(sameDetailTargets(document(), next, details), true);
});

test("details do not transfer across documents, effect changes or recycled ordinals", () => {
  for (const change of [
    (next) => { next.sourceRef.path = "other.data.donder"; },
    (next) => { next.sourceRef.objectKey = "next"; },
    (next) => { next.clips[0].name = "second"; },
    (next) => { next.clips[0].content.effect.path = "other.donder"; },
    (next) => { next.clips[0].content.effect.objectKey = "Flicker"; },
    (next) => { next.clips[0].content.type = "automation"; },
    (next) => { next.clips[1].name = "different"; },
    (next) => { next.clips.pop(); },
    (next) => { next.markCollections[0].name = "chorus"; }
  ]) {
    const next = document();
    change(next);
    assert.equal(sameDetailTargets(document(), next, details), false);
  }
});
