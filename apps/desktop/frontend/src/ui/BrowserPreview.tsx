import { useEffect, useRef, useState, type PointerEvent } from "react";
import { Box, Square, X } from "lucide-react";
import { errorMessage } from "../api";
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
  const panel = useRef<HTMLElement>(null);
  const grab = useRef<{ x: number; y: number; rect: DOMRect } | null>(null);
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
        if (!disposed()) setError(errorMessage(reason));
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
      if (!disposed()) setError(errorMessage(reason));
    });
    return () => {
      closed = true;
      cancelAnimationFrame(frame);
      canvas.remove();
      void engine.call({ type: "previewStop" });
    };
  }, [engine, appearance, current]);
  function beginDrag(event: PointerEvent<HTMLElement>) {
    if (!event.isPrimary || event.button !== 0 || event.target !== event.currentTarget || !panel.current) return;
    grab.current = { x: event.clientX, y: event.clientY, rect: panel.current.getBoundingClientRect() };
    event.currentTarget.setPointerCapture(event.pointerId);
  }
  function drag(event: PointerEvent<HTMLElement>, mode: "move" | "resize") {
    if (!event.currentTarget.hasPointerCapture(event.pointerId) || !panel.current || !grab.current) return;
    const { x, y, rect } = grab.current;
    const dx = event.clientX - x;
    const dy = event.clientY - y;
    const { style } = panel.current;
    style.setProperty("--preview-x", `${rect.left + (mode === "move" ? dx : 0)}px`);
    style.setProperty("--preview-y", `${rect.top + (mode === "move" ? dy : 0)}px`);
    if (mode === "resize") {
      style.width = `${Math.max(0, rect.width + dx)}px`;
      style.height = `${Math.max(0, rect.height + dy)}px`;
    }
  }
  return (
    <section ref={panel} className="browser-preview" aria-label="Sequence preview">
      <header onPointerDown={beginDrag} onPointerMove={(event) => { drag(event, "move"); }}>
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
      <span className="preview-resize" onPointerDown={beginDrag} onPointerMove={(event) => { drag(event, "resize"); }} />
    </section>
  );
}
