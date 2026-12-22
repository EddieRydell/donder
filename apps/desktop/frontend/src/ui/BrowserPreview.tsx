import { useEffect, useRef, useState } from "react";
import { Box, Square, X } from "lucide-react";
import { IconButton } from "../ui/kit";
import type { PreviewAppearance } from "../types";
import type { BrowserEngine } from "../host/engine";

type Frame = { name: string | null; revision: number; seconds: number };
export interface PreviewHost {
  engine: BrowserEngine;
  appearance: () => PreviewAppearance;
  current: () => Frame;
  close: () => void;
}
export function BrowserPreview({ engine, appearance, current, close }: PreviewHost) {
  const surface = useRef<HTMLDivElement>(null);
  const [error, setError] = useState("");
  const camera = useRef({ yaw: -20, pitch: 12, zoom: 1 });
  useEffect(() => {
    const container = surface.current;
    if (!container) return;
    const canvas = document.createElement("canvas");
    container.append(canvas);
    let closed = false;
    const disposed = () => closed;
    let frame = 0;
    let last = "";
    const render = async () => {
      if (closed) return;
      try {
        const { yaw, pitch, zoom } = camera.current;
        const state = current();
        const view = [canvas.clientWidth, canvas.clientHeight, yaw, pitch, zoom];
        const key = JSON.stringify([state, view]);
        if (state.name !== null && last !== key && canvas.clientWidth && canvas.clientHeight) {
          await engine.call({ type: "previewDraw", ...state, view });
          last = key;
        }
        if (!disposed())
          frame = requestAnimationFrame(() => {
            void render();
          });
      } catch (reason) {
        if (!disposed()) setError(String(reason));
      }
    };
    const start = async () => {
      if (!("gpu" in navigator) || !("transferControlToOffscreen" in canvas))
        throw Error("Preview requires WebGPU and OffscreenCanvas.");
      canvas.width = canvas.clientWidth;
      canvas.height = canvas.clientHeight;
      const target = canvas.transferControlToOffscreen();
      await engine.call({ type: "previewStart", canvas: target, appearance: appearance() }, [target]);
      await render();
    };
    void start().catch((reason: unknown) => {
      if (!disposed()) setError(String(reason));
    });
    return () => {
      closed = true;
      cancelAnimationFrame(frame);
      canvas.remove();
      void engine.call({ type: "previewStop" });
    };
  }, [engine, appearance, current]);
  return (
    <section className="browser-preview" aria-label="Sequence preview">
      <header>
        Preview
        <IconButton
          icon={Square}
          label="Front view"
          onClick={() => {
            camera.current = { yaw: 0, pitch: 0, zoom: 0 };
          }}
        />
        <IconButton
          icon={Box}
          label="3D view"
          onClick={() => {
            camera.current = { yaw: -20, pitch: 12, zoom: 1 };
          }}
        />
        <IconButton icon={X} label="Close preview" onClick={close} />
      </header>
      {error && <p role="alert">{error}</p>}
      <div
        ref={surface}
        onPointerDown={(event) => {
          event.currentTarget.setPointerCapture(event.pointerId);
        }}
        onPointerMove={(event) => {
          if (!event.currentTarget.hasPointerCapture(event.pointerId)) return;
          const c = camera.current;
          c.yaw += event.movementX * 0.4;
          c.pitch = Math.max(-85, Math.min(85, c.pitch + event.movementY * 0.4));
          if (!c.zoom) c.zoom = 1;
        }}
        onWheel={(event) => {
          const c = camera.current;
          c.zoom = Math.min(12, Math.max(0.25, (c.zoom || 1) * Math.exp(-event.deltaY * 0.001)));
        }}
      />
    </section>
  );
}
