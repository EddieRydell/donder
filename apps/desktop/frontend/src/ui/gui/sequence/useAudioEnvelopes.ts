import { useEffect, useMemo } from "react";
import { commands } from "../../../api";
import { useAppStore } from "../../../store";
import type { SequenceCurvePoint } from "../../../types";
import type { SequenceClipLayout } from "./sequenceSelection";

/** Shared targets can appear on several rows. Fetch each visible automation once
 * per document revision, independent of selection, zoom or pointer movement. */
export function useAudioEnvelopes(visible: SequenceClipLayout[], requestPaint: () => void) {
  const request = useAppStore((s) => s.guiRequest);
  const entries = useMemo(() => new Map(visible.flatMap(({ clip }) =>
    clip.content.type === "automation" && clip.content.audio ? [[clip.id, clip.content.audio] as const] : []
  )), [visible]);
  const cache = useMemo(() => ({ request, points: new Map<number, SequenceCurvePoint[]>(), pending: new Set<number>() }), [request]);
  useEffect(() => {
    if (!cache.request) return;
    for (const [id, settings] of entries) {
      if (cache.points.has(id) || cache.pending.has(id)) continue;
      cache.pending.add(id);
      void commands.previewAudioCurve(cache.request, settings, id).then(
        (points) => { cache.points.set(id, points); },
        // Analysis failures are reported by the transport and inspector.
        () => { cache.points.set(id, []); }
      ).finally(() => {
        cache.pending.delete(id);
        if (useAppStore.getState().guiRequest === cache.request) requestPaint();
      });
    }
  }, [cache, entries, requestPaint]);
  return cache.points;
}
