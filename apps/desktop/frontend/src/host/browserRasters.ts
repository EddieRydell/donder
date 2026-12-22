import type { Commands } from "./contract";
import type { BrowserEngine } from "./engine";
import type { SequenceClipRaster } from "../generated/bindings";

// The timeline already asks for visible clips first. Keep at most one unconsumed batch.
export function browserRasters(engine: BrowserEngine, maxRows: () => number, current: () => number) {
  let key = "";
  let batch = 0;
  let remaining: number[] = [];
  const rendered = new Map<number, SequenceClipRaster>();
  function release(id: number, raster: SequenceClipRaster) {
    URL.revokeObjectURL(raster.pixelsRgbaToken);
    rendered.delete(id);
  }
  return {
    requestSequenceClipRasters: (request) => {
      const { projectRevision, path, objectKey, visibleClipIds } = request;
      const next = JSON.stringify([projectRevision, path, objectKey, maxRows()]);
      const visible = new Set(visibleClipIds);
      for (const [id, raster] of rendered) if (key !== next || !visible.has(id)) release(id, raster);
      key = next;
      remaining = [...visible].filter((id) => !rendered.has(id));
      return Promise.resolve({ pending: remaining.length });
    },
    takeSequenceClipRasterResults: async (request, since) => {
      const { projectRevision, objectKey } = request;
      const origin = key;
      const id = remaining.shift();
      if (id !== undefined && projectRevision === current()) {
        try {
          const bytes = await engine.call<Uint8Array<ArrayBuffer>>({
            type: "raster",
            name: objectKey,
            idForClip: id,
            maxRows: maxRows()
          });
          if (origin === key && projectRevision === current()) {
            const header = new DataView(bytes.buffer);
            const columns = header.getUint32(0, true);
            const rows = header.getUint32(4, true);
            const pixelsRgbaToken = URL.createObjectURL(new Blob([bytes.subarray(8)]));
            const previous = rendered.get(id);
            if (previous !== undefined) release(id, previous);
            rendered.set(id, { clipId: id, revision: ++batch, columns, rows, pixelsRgbaToken });
          }
        } catch (error) {
          console.warn("Clip raster unavailable", error);
        }
      }
      return {
        revision: batch,
        rasters: [...rendered.values()].filter((raster) => raster.revision > since),
        pending: remaining.length
      };
    }
  } satisfies Partial<Commands>;
}
