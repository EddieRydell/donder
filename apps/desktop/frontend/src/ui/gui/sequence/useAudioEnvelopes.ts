import { useEffect, useEffectEvent, useState } from "react";
import { commands, errorMessage } from "../../../api";
import { useAppStore } from "../../../store";
import type { SequenceCurvePoint } from "../../../types";
import { automationOf } from "../shared";
import type { SequenceClipLayout } from "./sequenceSelection";

type Envelopes = Map<number, SequenceCurvePoint[]>;

export function useAudioEnvelopes(visible: SequenceClipLayout[], requestPaint: () => void) {
  const request = useAppStore((store) => store.guiRequest);
  const hasRecording = useAppStore((store) => store.guiDocument?.type === "sequence" && store.guiDocument.document.audio?.exists === true);
  const reportFailure = useAppStore((store) => store.reportFailure);
  const [loaded, setLoaded] = useState<{ key: string; points: Envelopes } | null>(null);
  const ids = [...new Set(visible.filter(({ clip }) => (automationOf(clip)?.audio ?? null) !== null).map(({ clip }) => clip.id))];
  const key = JSON.stringify([request, ids]);
  const jobs = useEffectEvent(() => {
    if (request === null) return [];
    return ids.flatMap((id) => {
      const layout = visible.find(({ clip }) => clip.id === id);
      if (layout === undefined) return [];
      const settings = automationOf(layout.clip)?.audio;
      return settings === undefined || settings === null ? [] : [{ request, id, settings }];
    });
  });
  useEffect(() => {
    if (!hasRecording) return;
    const todo = jobs();
    if (todo.length === 0) return;
    let cancelled = false;
    const read = async () => {
      const points: Envelopes = new Map();
      for (const { request, id, settings } of todo) {
        if (cancelled) return;
        points.set(id, await commands.previewAudioCurve(request, settings, id));
      }
      if (!cancelled) {
        setLoaded({ key, points });
        requestPaint();
      }
    };
    void read().catch((error: unknown) => {
      if (!cancelled) reportFailure("command", errorMessage(error));
    });
    return () => { cancelled = true; };
  }, [key, hasRecording, requestPaint, reportFailure]);
  return loaded?.key === key ? loaded.points : new Map<number, SequenceCurvePoint[]>();
}
