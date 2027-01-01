import { commands } from "../../../api";
import { useAppStore } from "../../../store";
import { convertFileSrc } from "#host";
import { guiObjectKey } from "../../../workspace/guiIdentity";
import { useEffect, useMemo, useRef, useState } from "react";

// Runtime evaluates effects, the desktop worker renders visible clips (and a
// small nearby lookahead), and this hook fetches each raster when its revision
// changes and scales it into the clip's rectangle.

import type { SequenceClipRaster, SequenceGuiDocument } from "../../../types";
import type { SequenceClipLayout } from "./sequenceSelection";

type DecodedClipRaster = {
  revision: number;
  image: ImageBitmap;
  byteLength: number;
  lastUsed: number;
};

export type ClipRasterState = {
  // Changes whenever a raster is decoded or dropped.
  version: number;
  raster: (clipId: number) => DecodedClipRaster | undefined;
};

const CLIP_RASTER_REQUEST_THROTTLE_MS = 50;
const CLIP_RASTER_POLL_MS = 80;
const CLIP_RASTER_DECODE_CONCURRENCY = 6;
const CLIP_RASTER_DECODED_BYTE_BUDGET = 48 * 1024 * 1024;

type RasterController = {
  requestVisible: (force?: boolean) => void;
  dispose: () => void;
};

export function useSequenceClipRasters(document: SequenceGuiDocument, visibleClips: SequenceClipLayout[]): ClipRasterState {
  const projectRevision = useAppStore((store) => store.snapshot?.projectRevision ?? null);
  const documentKey = guiObjectKey(document.sourceRef);
  const visibleIds = useMemo(() => {
    const seen = new Set<number>();
    const ids: number[] = [];
    for (const clip of visibleClips) {
      if (!seen.has(clip.clip.id)) {
        seen.add(clip.clip.id);
        ids.push(clip.clip.id);
      }
    }
    return ids;
  }, [visibleClips]);
  const visibleKey = visibleIds.join(",");
  const [version, setVersion] = useState(0);
  // Rasters live outside React: worker callbacks fill the cache and `version`
  // tells the canvas to redraw.
  const { path, objectKey } = document.sourceRef;
  const { clips } = document;
  const controllerRef = useRef<RasterController | null>(null);

  // Rasters of clips the sequence no longer has are dropped; the canvas
  // never asks for them, so nothing needs to redraw.
  useEffect(() => {
    const cache = rasterCache(documentKey);
    const ids = new Set(clips.map((clip) => clip.id));
    for (const id of [...cache.known.keys()]) {
      if (ids.has(id)) continue;
      cache.known.delete(id);
      forgetDecoded(cache, id);
    }
  }, [documentKey, clips]);

  // Keep the publish callback current across scrolling without restarting decode loops.
  useEffect(() => {
    const cache = rasterCache(documentKey);
    const publish = () => { setVersion((value) => value + 1); };
    cache.onPublished = publish;
    return () => {
      if (cache.onPublished === publish) cache.onPublished = null;
    };
  }, [documentKey]);

  // Update visible clips on scroll/zoom before the controller effect runs so the initial
  // request already includes the visible clip ids, without tearing down polling or decoding.
  useEffect(() => {
    const cache = rasterCache(documentKey);
    cache.visible = visibleIds;
    scheduleDecode(cache);
    controllerRef.current?.requestVisible(false);
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `visibleKey` tracks the exact contents of `visibleIds`.
  }, [documentKey, visibleKey]);

  // Own the throttled request + poll loop per (document, projectRevision) so scrolling
  // never resets timers, cancels polling, or strands in-flight decodes.
  useEffect(() => {
    if (projectRevision === null) return;
    const cache = rasterCache(documentKey);
    const request = { projectRevision, path, objectKey };
    const lifecycle = { disposed: false };
    const isDisposed = () => lifecycle.disposed;
    let pollTimeout: number | null = null;
    let polling = false;
    let pollQueued = false;
    let throttleTimeout: number | null = null;
    let lastRequestAt = 0;
    let requestInFlight = false;
    let requestQueued = false;

    const takeQueuedPoll = () => {
      if (!pollQueued) return false;
      pollQueued = false;
      return true;
    };

    const schedulePoll = () => {
      if (isDisposed() || polling || pollTimeout !== null) return;
      pollTimeout = window.setTimeout(() => {
        pollTimeout = null;
        void poll();
      }, CLIP_RASTER_POLL_MS);
    };

    const poll = async () => {
      if (isDisposed()) return;
      if (polling) {
        pollQueued = true;
        return;
      }
      if (pollTimeout !== null) {
        window.clearTimeout(pollTimeout);
        pollTimeout = null;
      }
      polling = true;
      pollQueued = false;
      let hasPending = false;
      try {
        const batch = await commands.takeSequenceClipRasterResults(request, cache.since);
        if (isDisposed()) return;
        cache.since = batch.revision;
        let changed = false;
        for (const raster of batch.rasters) {
          // A target with no pixels has no rows, and draws nothing.
          if (raster.rows === 0) {
            cache.known.delete(raster.clipId);
            changed = forgetDecoded(cache, raster.clipId) || changed;
          } else {
            cache.known.set(raster.clipId, raster);
          }
        }
        if (changed) cache.onPublished?.();
        scheduleDecode(cache);
        hasPending = batch.pending > 0;
      } finally {
        polling = false;
        if (!isDisposed()) {
          if (takeQueuedPoll()) void poll();
          else if (hasPending) schedulePoll();
        }
      }
    };

    const sendRequest = () => {
      if (isDisposed()) return;
      if (requestInFlight) {
        requestQueued = true;
        return;
      }
      requestInFlight = true;
      requestQueued = false;
      lastRequestAt = performance.now();
      const visibleSnapshot = cache.visible.slice();
      void commands.requestSequenceClipRasters({ ...request, visibleClipIds: visibleSnapshot }).then(
        (response) => {
          if (isDisposed()) return;
          if (response.pending > 0 || !polling) void poll();
        },
        () => undefined
      ).finally(() => {
        requestInFlight = false;
        if (!isDisposed() && requestQueued) {
          requestQueued = false;
          triggerRequest(true);
        }
      });
    };

    const triggerRequest = (force = false) => {
      if (isDisposed()) return;
      if (!force && cache.visible.every((id) => cache.known.has(id) && cache.decoded.get(id)?.revision === cache.known.get(id)?.revision)) {
        return;
      }
      const elapsed = performance.now() - lastRequestAt;
      if (elapsed >= CLIP_RASTER_REQUEST_THROTTLE_MS && throttleTimeout === null) {
        sendRequest();
        return;
      }
      if (throttleTimeout === null) {
        throttleTimeout = window.setTimeout(() => {
          throttleTimeout = null;
          sendRequest();
        }, Math.max(0, CLIP_RASTER_REQUEST_THROTTLE_MS - elapsed));
      }
    };

    const onMissing = () => { triggerRequest(true); };
    cache.onMissing = onMissing;
    const controller: RasterController = {
      requestVisible: triggerRequest,
      dispose: () => {
        lifecycle.disposed = true;
        if (cache.onMissing === onMissing) cache.onMissing = null;
        if (throttleTimeout !== null) window.clearTimeout(throttleTimeout);
        if (pollTimeout !== null) window.clearTimeout(pollTimeout);
      }
    };
    controllerRef.current = controller;
    // Always sync once when the sequence or project revision changes.
    triggerRequest(true);
    return () => {
      if (controllerRef.current === controller) controllerRef.current = null;
      controller.dispose();
    };
  }, [documentKey, objectKey, path, projectRevision]);

  return useMemo(() => ({
    version,
    raster: (clipId: number) => usedRaster(documentKey, clipId)
  }), [documentKey, version]);
}

// The open sequence's rasters; opening another sequence starts empty.
let openRasters: RasterCache | null = null;

function rasterCache(documentKey: string): RasterCache {
  if (openRasters?.documentKey !== documentKey) {
    for (const decoded of openRasters?.decoded.values() ?? []) decoded.image.close();
    openRasters = newRasterCache(documentKey);
  }
  return openRasters;
}

function usedRaster(documentKey: string, clipId: number): DecodedClipRaster | undefined {
  const cache = rasterCache(documentKey);
  const decoded = cache.decoded.get(clipId);
  if (decoded !== undefined) decoded.lastUsed = cache.access++;
  return decoded;
}

type RasterCache = {
  documentKey: string;
  // The newest raster revision fetched.
  since: number;
  // The latest raster of each clip, decoded or not.
  known: Map<number, SequenceClipRaster>;
  decoded: Map<number, DecodedClipRaster>;
  decodedBytes: number;
  access: number;
  decoding: boolean;
  /** The clips currently on screen, which decode first. */
  visible: number[];
  onPublished: (() => void) | null;
  onMissing: (() => void) | null;
};

function newRasterCache(documentKey: string): RasterCache {
  return {
    documentKey,
    since: 0,
    known: new Map(),
    decoded: new Map(),
    decodedBytes: 0,
    access: 0,
    decoding: false,
    visible: [],
    onPublished: null,
    onMissing: null
  };
}

function forgetDecoded(cache: RasterCache, clipId: number): boolean {
  const decoded = cache.decoded.get(clipId);
  if (decoded === undefined) return false;
  // A bitmap holds its pixels outside the JS heap until it is closed.
  decoded.image.close();
  cache.decoded.delete(clipId);
  cache.decodedBytes -= decoded.byteLength;
  return true;
}

// Visible clips whose latest backend raster is not yet decoded.
function decodeQueue(cache: RasterCache, visible: number[]): SequenceClipRaster[] {
  const queue: SequenceClipRaster[] = [];
  for (const id of visible) {
    const raster = cache.known.get(id);
    if (raster !== undefined && cache.decoded.get(id)?.revision !== raster.revision) {
      queue.push(raster);
    }
  }
  return queue;
}

function scheduleDecode(cache: RasterCache) {
  if (cache.decoding || decodeQueue(cache, cache.visible).length === 0) return;
  cache.decoding = true;
  const decodeFrame = async () => {
    const batch = decodeQueue(cache, cache.visible).slice(0, CLIP_RASTER_DECODE_CONCURRENCY);
    if (batch.length === 0) {
      cache.decoding = false;
      return;
    }
    const results = await Promise.allSettled(batch.map((raster) => decodeClipRaster(raster)));
    let decodedAny = false;
    let missingAny = false;
    for (let i = 0; i < batch.length; i += 1) {
      const raster = batch[i];
      const result = results[i];
      if (raster === undefined || result === undefined) continue;
      if (result.status === "fulfilled") {
        const image = result.value;
        if (cache.known.get(raster.clipId)?.revision !== raster.revision) {
          image.close();
          continue;
        }
        forgetDecoded(cache, raster.clipId);
        const byteLength = raster.columns * raster.rows * 4;
        cache.decoded.set(raster.clipId, { revision: raster.revision, image, byteLength, lastUsed: cache.access++ });
        cache.decodedBytes += byteLength;
        decodedAny = true;
      } else {
        // The pixels were rendered again or evicted since the results named them; ask the backend again.
        cache.known.delete(raster.clipId);
        missingAny = true;
      }
    }
    evictDecoded(cache, new Set(cache.visible));
    if (decodedAny) cache.onPublished?.();
    if (missingAny) cache.onMissing?.();
    if (decodeQueue(cache, cache.visible).length === 0) {
      cache.decoding = false;
      return;
    }
    window.requestAnimationFrame(() => void decodeFrame());
  };
  window.requestAnimationFrame(() => void decodeFrame());
}

// Drop the decoded rasters used longest ago, keeping visible clips; they
// decode again from the backend when they come back into view.
function evictDecoded(cache: RasterCache, visible: Set<number>) {
  if (cache.decodedBytes <= CLIP_RASTER_DECODED_BYTE_BUDGET) return;
  const candidates = [...cache.decoded].filter(([id]) => !visible.has(id)).sort((a, b) => a[1].lastUsed - b[1].lastUsed);
  for (const [id] of candidates) {
    if (cache.decodedBytes <= CLIP_RASTER_DECODED_BYTE_BUDGET) return;
    forgetDecoded(cache, id);
  }
}

export function drawClipRaster(ctx: CanvasRenderingContext2D, raster: DecodedClipRaster, rect: { x: number; y: number; width: number; height: number }) {
  ctx.imageSmoothingEnabled = false;
  ctx.drawImage(raster.image, rect.x, rect.y, rect.width, rect.height);
  ctx.imageSmoothingEnabled = true;
}

async function decodeClipRaster(payload: SequenceClipRaster): Promise<ImageBitmap> {
  const response = await fetch(convertFileSrc(payload.pixelsRgbaToken, "donder-raster"));
  if (!response.ok) throw new Error(`Raster pixel fetch failed with ${response.status}.`);
  const pixels = new Uint8ClampedArray(await response.arrayBuffer());
  return await createImageBitmap(new ImageData(pixels, payload.columns, payload.rows));
}
