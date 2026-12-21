import { useEffect, useEffectEvent, useState } from "react";
import { commands, errorMessage } from "../../../api";
import { useAppStore } from "../../../store";
import type { SequenceGuiDocument } from "../../../types";
import type { SequenceClipLayout } from "./sequenceSelection";

type Raster = OffscreenCanvas;
type Loaded = { revision: string; rasters: Map<number, Raster> };

export function drawClipRaster(ctx: CanvasRenderingContext2D, raster: Raster, rect: SequenceClipLayout["rect"]) {
  ctx.drawImage(raster, rect.x, rect.y, rect.width, rect.height);
}

export function useSequenceClipRasters(document: SequenceGuiDocument, visible: SequenceClipLayout[]) {
  const projectRevision = useAppStore((store) => store.snapshot?.projectRevision ?? null);
  const preparing = useAppStore((store) => store.snapshot?.preparing ?? true);
  const maxRows = useAppStore((store) => store.snapshot?.settings.clipRaster.maxRows);
  const failed = useAppStore((store) => store.snapshot?.renderError !== null);
  const reportFailure = useAppStore((store) => store.reportFailure);
  const [loaded, setLoaded] = useState<Loaded | null>(null);
  const { path, objectKey } = document.sourceRef;
  const revision = JSON.stringify([projectRevision, path, objectKey]);
  // A shared fixture may occupy several lanes. Sample it once at the largest displayed size.
  const requested = new Map<number, { id: number; width: number; height: number }>();
  for (const { clip, rect } of visible) {
    const old = requested.get(clip.id);
    requested.set(clip.id, {
      id: clip.id,
      width: Math.max(old?.width ?? 0, Math.ceil(rect.width)),
      height: Math.min(maxRows ?? 0, Math.max(old?.height ?? 0, Math.ceil(rect.height)))
    });
  }
  const key = JSON.stringify([...requested.values()]);
  const requests = useEffectEvent(() => [...requested.values()]);
  useEffect(() => {
    if (preparing || failed || projectRevision === null || key === "[]") return;
    let cancelled = false;
    const frame = window.requestAnimationFrame(() => {
      void commands.sequenceClipRasters({ path, objectKey, projectRevision }, requests()).then((clips) => {
        if (cancelled) return;
        const rasters = new Map<number, Raster>();
        for (const { id, rgba, width, height } of clips) {
          const target = new OffscreenCanvas(width, height);
          const ctx = target.getContext("2d");
          if (ctx === null) throw new Error("Cannot draw clip thumbnails.");
          ctx.putImageData(new ImageData(new Uint8ClampedArray(rgba), width, height), 0, 0);
          rasters.set(id, target);
        }
        setLoaded({ revision, rasters });
      }).catch((error: unknown) => {
        if (!cancelled) reportFailure("command", errorMessage(error));
      });
    });
    return () => { cancelled = true; window.cancelAnimationFrame(frame); };
  }, [key, path, objectKey, projectRevision, preparing, failed, revision, reportFailure]);
  return { raster: (id: number) => loaded?.revision === revision ? loaded.rasters.get(id) : undefined };
}
