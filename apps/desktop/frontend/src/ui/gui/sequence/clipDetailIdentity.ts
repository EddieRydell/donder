import type { SequenceClipDetails, SequenceGuiDocument } from "../../../types";

export type ClipSummary = Pick<SequenceGuiDocument, "sourceRef" | "clips" | "markCollections">;

/** Clip, automation and marks ordinals are local to a single projection.
 * Keep controls mounted across ordinary edits only while their targets still match. */
export function sameDetailTargets(before: ClipSummary, after: ClipSummary, details: Map<number, SequenceClipDetails>) {
  if (before === after) return true;
  if (before.sourceRef.path !== after.sourceRef.path || before.sourceRef.objectKey !== after.sourceRef.objectKey) return false;
  for (const [id, { params }] of details) {
    const old = before.clips[id - 1];
    const next = after.clips[id - 1];
    if (old?.id !== id || next?.id !== id || old.name !== next.name || old.content.type !== next.content.type) return false;
    if (old.content.type === "effect" && next.content.type === "effect" &&
        (old.content.effect.path !== next.content.effect.path || old.content.effect.objectKey !== next.content.effect.objectKey)) return false;
    for (const param of params) {
      for (const { clipId } of param.automations) {
        const automation = after.clips[clipId - 1];
        if (automation?.content.type !== "automation" || automation.name !== before.clips[clipId - 1]?.name) return false;
      }
    }
  }
  return before.markCollections.every((collection, index) => after.markCollections[index]?.name === collection.name);
}
