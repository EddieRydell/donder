import { visibleGridStep, formatDistance } from "./composition/spatialSnapping";
import type {
  SpatialUnit,
  GuiClip,
  GuiDocument,
  AppSnapshot,
  GeometryRenderBounds,
  Point3Meters,
  SequenceAutomationTarget
} from "../../types";
import { THEME_COLORS, THEME_METRICS, THEME_TYPOGRAPHY } from "../../theme";

export type Point3 = { x: number; y: number; z: number };


export type AudioTransportViewSnapshot = AppSnapshot["audioTransport"];

export type ReadyGuiDocument = Exclude<GuiDocument, { type: "blocked" }>;
/** The documents whose editor has a selection inspector beside it. */
export type InspectedGuiDocument = Extract<GuiDocument, { type: "sequence" | "console" }>;

/** The effect a clip plays; an automation plays none. */
export function effectOf(clip: GuiClip): Extract<GuiClip["content"], { type: "effect" }> {
  if (clip.content.type !== "effect") throw new Error("An automation plays no effect.");
  return clip.content;
}

/** An automation's curve and bindings; an effect clip has neither. */
export function automationOf(clip: GuiClip): Extract<GuiClip["content"], { type: "automation" }> | null {
  return clip.content.type === "automation" ? clip.content : null;
}

export function automationTargetsEqual(
  left: SequenceAutomationTarget,
  right: SequenceAutomationTarget
) {
  if (left.type !== right.type) return false;
  return left.type === "clipParam"
    ? left.clipId === (right.type === "clipParam" ? right.clipId : undefined) && left.param === right.param
    : left.nodeId === (right.type === "compositionNodeParam" ? right.nodeId : undefined) && left.param === right.param;
}

export const GUI_CANVAS = {
  nanosecondRoundScale: 1_000_000_000
} as const;

const GUI_COLORS = {
  canvasBackground: THEME_COLORS.canvasBackground,
  canvasGrid: THEME_COLORS.canvasGrid,
  guide: THEME_COLORS.canvasGuide,
  axis: THEME_COLORS.canvasAxis,
  majorGrid: THEME_COLORS.canvasMajorGrid,
  label: THEME_COLORS.canvasLabel
} as const;

export function normalizePoint(point: Point3Meters): Point3 {
  return {
    x: point.xMeters,
    y: point.yMeters,
    z: point.zMeters
  };
}




export type RenderBounds = {
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
};

export function normalizeBounds(bounds: GeometryRenderBounds): RenderBounds {
  return {
    minX: bounds.minXMeters,
    minY: bounds.minYMeters,
    maxX: bounds.maxXMeters,
    maxY: bounds.maxYMeters
  };
}

export function drawSpatialCanvas(
  canvas: HTMLCanvasElement | null,
  draw: (ctx: CanvasRenderingContext2D, project: (point: Point3) => { x: number; y: number }) => void,
  view: SpatialViewport,
  gridSpacingMeters: number,
  unit: SpatialUnit = "meters"
) {
  if (!canvas) return;
  const rect = canvas.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  const pixelWidth = Math.max(1, Math.floor(rect.width * dpr));
  const pixelHeight = Math.max(1, Math.floor(rect.height * dpr));
  if (canvas.width !== pixelWidth) canvas.width = pixelWidth;
  if (canvas.height !== pixelHeight) canvas.height = pixelHeight;
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, rect.width, rect.height);
  ctx.fillStyle = GUI_COLORS.canvasBackground;
  ctx.fillRect(0, 0, rect.width, rect.height);
  ctx.font = THEME_TYPOGRAPHY.canvas;
  const project = (point: Point3) => ({ x: view.offsetX + point.x * view.scale, y: view.offsetY - point.y * view.scale });
  drawGrid(ctx, rect.width, rect.height, view, gridSpacingMeters);
  draw(ctx, project);
  drawRulers(ctx, rect.width, rect.height, view, gridSpacingMeters, unit);
}

export type SpatialViewport = { scale: number; fitScale: number; offsetX: number; offsetY: number };

export function fitViewport(bounds: RenderBounds, width: number, height: number): SpatialViewport {
  const spanX = Math.max(1, bounds.maxX - bounds.minX);
  const spanY = Math.max(1, bounds.maxY - bounds.minY);
  const padding = THEME_METRICS.canvasPadding;
  const left = padding + THEME_METRICS.spatialRulerWidth;
  const bottom = padding + THEME_METRICS.spatialRulerHeight;
  const scale = Math.min(Math.max(1, width - left - padding) / spanX, Math.max(1, height - bottom - padding) / spanY);
  return { scale, fitScale: scale, offsetX: left - bounds.minX * scale, offsetY: height - bottom + bounds.minY * scale };
}

function drawGrid(ctx: CanvasRenderingContext2D, width: number, height: number, view: SpatialViewport, spacing: number) {
  const meters = visibleGridStep(spacing, view.scale, THEME_METRICS.spatialGridMinimumPixels);
  const left = -view.offsetX / view.scale;
  const right = (width - view.offsetX) / view.scale;
  const bottom = (view.offsetY - height) / view.scale;
  const top = view.offsetY / view.scale;
  for (let value = Math.floor(left / meters) * meters; value <= right; value += meters) {
    const x = view.offsetX + value * view.scale;
    ctx.strokeStyle = Math.abs(value) < 1e-8 ? GUI_COLORS.axis : (Math.round(value / meters) % 5 === 0 ? GUI_COLORS.majorGrid : GUI_COLORS.canvasGrid);
    ctx.beginPath(); ctx.moveTo(x, 0); ctx.lineTo(x, height); ctx.stroke();
  }
  for (let value = Math.floor(bottom / meters) * meters; value <= top; value += meters) {
    const y = view.offsetY - value * view.scale;
    ctx.strokeStyle = Math.abs(value) < 1e-8 ? GUI_COLORS.axis : (Math.round(value / meters) % 5 === 0 ? GUI_COLORS.majorGrid : GUI_COLORS.canvasGrid);
    ctx.beginPath();
    ctx.moveTo(0, y); ctx.lineTo(width, y);
    ctx.stroke();
  }
}

export function unproject(x: number, y: number, view: SpatialViewport): Point3 {
  return {
    x: (x - view.offsetX) / view.scale,
    y: (view.offsetY - y) / view.scale,
    z: 0
  };
}

export function nearestPoint(points: Point3[], point: Point3, hitRadiusMeters: number) {
  let best: number | null = null;
  let bestDistance = Infinity;
  for (let index = 0; index < points.length; index += 1) {
    const candidate = points[index];
    if (candidate === undefined) continue;
    const distance = Math.hypot(candidate.x - point.x, candidate.y - point.y);
    if (distance < bestDistance && distance < hitRadiusMeters) {
      best = index;
      bestDistance = distance;
    }
  }
  return best;
}


export function clamp(value: number, min: number, max: number) {
  return Math.max(min, Math.min(max, value));
}

export function roundToNanosecond(value: number) {
  return Math.round(value * GUI_CANVAS.nanosecondRoundScale) / GUI_CANVAS.nanosecondRoundScale;
}

export function formatSeconds(value: number) {
  const totalSeconds = Math.max(0, Math.floor(value));
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

function drawRulers(ctx: CanvasRenderingContext2D, width: number, height: number, view: SpatialViewport, spacing: number, unit: SpatialUnit) {
  const rw = THEME_METRICS.spatialRulerWidth; const rh = THEME_METRICS.spatialRulerHeight; const tick = THEME_METRICS.spatialRulerTick;
  const step = visibleGridStep(spacing, view.scale, THEME_METRICS.spatialGridMinimumPixels);
  ctx.fillStyle = GUI_COLORS.canvasBackground;
  ctx.fillRect(0, 0, rw, height); ctx.fillRect(0, height - rh, width, rh);
  ctx.strokeStyle = GUI_COLORS.axis; ctx.fillStyle = GUI_COLORS.label; ctx.font = THEME_TYPOGRAPHY.canvasLabel;
  ctx.beginPath(); ctx.moveTo(rw, 0); ctx.lineTo(rw, height - rh); ctx.lineTo(width, height - rh); ctx.stroke();
  for (let value = Math.ceil((rw - view.offsetX) / view.scale / step) * step; value * view.scale + view.offsetX < width; value += step) {
    const x = value * view.scale + view.offsetX;
    ctx.beginPath(); ctx.moveTo(x, height - rh); ctx.lineTo(x, height - rh + tick); ctx.stroke();
    ctx.fillText(formatDistance(value, unit), x + THEME_METRICS.canvasLabelXOffset, height - THEME_METRICS.canvasLabelBottomInset);
  }
  for (let value = Math.ceil((view.offsetY - height + rh) / view.scale / step) * step; view.offsetY - value * view.scale > 0; value += step) {
    const y = view.offsetY - value * view.scale;
    ctx.beginPath(); ctx.moveTo(rw - tick, y); ctx.lineTo(rw, y); ctx.stroke();
    ctx.fillText(formatDistance(value, unit), THEME_METRICS.canvasLabelXOffset, y - THEME_METRICS.canvasLabelYOffset, rw - tick - THEME_METRICS.canvasLabelXOffset);
  }
}
