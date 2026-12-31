import type { SequenceCurve, SequenceCurvePoint } from "../../../types";

import { clamp, automationOf, roundToNanosecond } from "../shared";
import {
  flattenCurveForDisplay,
  hasTensionHandle,
  insertCurvePoint,
  linearCurve,
  moveCurvePointOrdered,
  normalizeCurve,
  removeCurvePoint,
  segmentMidpoint,
  setCurveTension,
  snapTensionDetent,
  tensionFromVerticalDrag
} from "../curveMath";
import { THEME_COLORS, THEME_METRICS, THEME_TYPOGRAPHY } from "../../../theme";
import type { SequenceClipLayout } from "./sequenceSelection";

/** An automation's curve while it is edited, by clip id. */
export type AutomationCurveDraft = {
  id: number;
  curve: SequenceCurve;
  guide: AutomationGuide;
};

/** Clip-relative time and normalized value the dragged point aligned to. */
export type AutomationGuide = { time: number | null; value: number | null };

type CanvasRect = { x: number; y: number; width: number; height: number };

export type AutomationVisualState = {
  audioPoints: SequenceCurvePoint[] | undefined;
  label: string;
  selected: boolean;
  hovered: boolean;
  choosing: boolean;
  resize: "left" | "right" | "none";
  activePointIndex: number | null;
  activeTensionIndex: number | null;
  hoveredPointIndex: number | null;
  hoveredTensionIndex: number | null;
  guide: AutomationGuide | null;
  markXs: number[];
};

const EMPTY_CURVE: SequenceCurve = { points: [], tensions: [] };

function curveOf(layout: SequenceClipLayout): SequenceCurve {
  return automationOf(layout.clip)?.curve ?? EMPTY_CURVE;
}

/** The curve spans the full clip width so curve time matches timeline time. */
function automationCurveGraphRect(rect: CanvasRect) {
  const padding = Math.min(THEME_METRICS.automationGraphPaddingMax, Math.max(THEME_METRICS.automationGraphPaddingMin, rect.height * THEME_METRICS.automationGraphPaddingRatio));
  const headerHeight = Math.min(THEME_METRICS.automationHeaderHeight, rect.height);
  return {
    x: rect.x,
    y: rect.y + headerHeight + padding,
    width: Math.max(THEME_METRICS.visualMinSize, rect.width),
    height: Math.max(THEME_METRICS.visualMinSize, rect.height - headerHeight - padding * 2)
  };
}

function pointsToCanvas(points: SequenceCurvePoint[], curveRect: CanvasRect) {
  const graph = automationCurveGraphRect(curveRect);
  return points.map((point) => ({ x: graph.x + clamp(point.time, 0, 1) * graph.width, y: graph.y + (1 - clamp(point.value, 0, 1)) * graph.height }));
}

type TensionHandle = { segmentIndex: number; x: number; y: number; tension: number };

/** Draggable midpoint handles for segments wide enough to show one without crowding endpoints. */
function automationTensionHandles(curve: SequenceCurve, clipRect: CanvasRect, curveRect: CanvasRect): TensionHandle[] {
  const graph = automationCurveGraphRect(curveRect);
  const handles: TensionHandle[] = [];
  for (let i = 0; i < curve.points.length - 1; i += 1) {
    const a = curve.points[i];
    const b = curve.points[i + 1];
    if (a === undefined || b === undefined || !hasTensionHandle(a, b)) continue;
    const dxPx = (b.time - a.time) * graph.width;
    const dyPx = (b.value - a.value) * graph.height;
    if (Math.hypot(dxPx, dyPx) < THEME_METRICS.automationTensionMinSpanPx) continue;
    const tension = curve.tensions[i] ?? 0;
    const mid = segmentMidpoint(a, b, tension);
    const x = graph.x + clamp(mid.time, 0, 1) * graph.width;
    const y = graph.y + (1 - clamp(mid.value, 0, 1)) * graph.height;
    if (x < clipRect.x || x > clipRect.x + clipRect.width) continue;
    handles.push({ segmentIndex: i, x, y, tension });
  }
  return handles;
}

export function hitAutomationCurvePoint(clip: SequenceClipLayout, x: number, y: number): number | null {
  if (automationOf(clip.clip)?.audio) return null;
  const points = pointsToCanvas(curveOf(clip).points, clip.curveRect);
  for (let index = points.length - 1; index >= 0; index -= 1) {
    const point = points[index];
    if (point !== undefined && Math.hypot(point.x - x, point.y - y) <= THEME_METRICS.automationHitRadius) return index;
  }
  return null;
}

export function hitAutomationTensionHandle(clip: SequenceClipLayout, x: number, y: number): number | null {
  if (automationOf(clip.clip)?.audio) return null;
  const handles = automationTensionHandles(curveOf(clip), clip.rect, clip.curveRect);
  for (let i = handles.length - 1; i >= 0; i -= 1) {
    const handle = handles[i];
    if (handle !== undefined && Math.hypot(handle.x - x, handle.y - y) <= THEME_METRICS.automationHitRadius) {
      return handle.segmentIndex;
    }
  }
  return null;
}

/** The curve point under the cursor in any automation, found before the automations themselves so a point on a clip's edge is grabbed, not the edge. */
export function hitAutomationPoint<T extends SequenceClipLayout>(clips: T[], x: number, y: number): { layout: T; index: number } | null {
  for (let clipIndex = clips.length - 1; clipIndex >= 0; clipIndex -= 1) {
    const layout = clips[clipIndex];
    if (layout === undefined) continue;
    const index = hitAutomationCurvePoint(layout, x, y);
    if (index !== null) return { layout, index };
  }
  return null;
}

/** The tension midpoint handle under the cursor in any automation. */
export function hitAutomationTension<T extends SequenceClipLayout>(clips: T[], x: number, y: number): { layout: T; segmentIndex: number } | null {
  for (let clipIndex = clips.length - 1; clipIndex >= 0; clipIndex -= 1) {
    const layout = clips[clipIndex];
    if (layout === undefined) continue;
    const segmentIndex = hitAutomationTensionHandle(layout, x, y);
    if (segmentIndex !== null) return { layout, segmentIndex };
  }
  return null;
}

export function automationCurvePointFromCanvas(curveRect: CanvasRect, x: number, y: number): SequenceCurvePoint {
  const graph = automationCurveGraphRect(curveRect);
  return { time: roundToNanosecond(clamp((x - graph.x) / graph.width, 0, 1)), value: Math.round(clamp(1 - (y - graph.y) / graph.height, 0, 1) * 1000) / 1000 };
}

/** Compute the curve with segment `segmentIndex`'s tension adjusted by vertical pointer delta. */
export function dragAutomationTensionValue(
  curve: SequenceCurve,
  segmentIndex: number,
  startTension: number,
  deltaY: number,
  snapDetent: boolean
): SequenceCurve {
  const normalized = normalizeCurve(curve);
  let tension = tensionFromVerticalDrag(startTension, deltaY, THEME_METRICS.curveTensionDragSpanPx);
  if (snapDetent) tension = snapTensionDetent(tension);
  return setCurveTension(normalized, segmentIndex, tension);
}

/** Points keep their order: a moved point stays between its neighbors, so stacked steps never swap. */
export function moveAutomationCurvePoint(curve: SequenceCurve, index: number, point: SequenceCurvePoint): SequenceCurve {
  return moveCurvePointOrdered(curve, index, point);
}

/** A new point lands where it was clicked, after every point at or before its time, splitting any curved segment. */
export function insertAutomationCurvePoint(curve: SequenceCurve, point: SequenceCurvePoint): { curve: SequenceCurve; index: number } {
  return insertCurvePoint(curve, point);
}

/** The curve without the points under the cursor, as a right-drag sweeps them away; a curve keeps one point. */
export function eraseAutomationCurvePoints(curve: SequenceCurve, clip: SequenceClipLayout, x: number, y: number): SequenceCurve {
  if (automationOf(clip.clip)?.audio) return curve;
  let next = normalizeCurve(curve);
  for (let index = next.points.length - 1; index >= 0; index -= 1) {
    if (next.points.length <= 1) break;
    const point = next.points[index];
    if (point === undefined) continue;
    const canvasPoint = pointsToCanvas([point], clip.curveRect)[0];
    if (canvasPoint !== undefined && Math.hypot(canvasPoint.x - x, canvasPoint.y - y) <= THEME_METRICS.automationHitRadius) {
      next = removeCurvePoint(next, index);
    }
  }
  return next;
}

export function removeAutomationCurvePoint(curve: SequenceCurve, index: number): SequenceCurve {
  return removeCurvePoint(curve, index);
}

/** Align the dragged point's time or value with a neighbor that is close on screen. */
export function alignAutomationCurvePoint(curve: SequenceCurve, index: number, point: SequenceCurvePoint, curveRect: CanvasRect): { point: SequenceCurvePoint; guide: AutomationGuide } {
  const graph = automationCurveGraphRect(curveRect);
  const neighbors = [curve.points[index - 1], curve.points[index + 1]].filter((neighbor): neighbor is SequenceCurvePoint => neighbor !== undefined);
  const nearest = (axis: "time" | "value", scale: number) => {
    const candidate = neighbors.reduce<SequenceCurvePoint | null>((best, neighbor) => best === null || Math.abs(neighbor[axis] - point[axis]) < Math.abs(best[axis] - point[axis]) ? neighbor : best, null);
    return candidate !== null && Math.abs(candidate[axis] - point[axis]) * scale <= THEME_METRICS.automationAlignDistance ? candidate[axis] : null;
  };
  const time = nearest("time", graph.width);
  const value = nearest("value", graph.height);
  return { point: { time: time ?? point.time, value: value ?? point.value }, guide: { time, value } };
}

export function drawAutomation(
  ctx: CanvasRenderingContext2D,
  layout: SequenceClipLayout,
  state: AutomationVisualState
) {
  const { rect } = layout;
  const curve = state.audioPoints !== undefined ? linearCurve(state.audioPoints) : curveOf(layout);
  const bindings = automationOf(layout.clip)?.bindings ?? [];
  const graph = automationCurveGraphRect(rect);
  const curveGraph = automationCurveGraphRect(layout.curveRect);
  const headerHeight = Math.min(THEME_METRICS.automationHeaderHeight, rect.height);
  const radius = Math.min(THEME_METRICS.automationRadius, rect.width / 2, rect.height / 2);

  ctx.save();
  ctx.beginPath();
  ctx.roundRect(rect.x, rect.y, rect.width, rect.height, radius);
  ctx.clip();

  ctx.fillStyle = THEME_COLORS.automationSurface;
  ctx.fillRect(rect.x, rect.y, rect.width, rect.height);
  ctx.fillStyle = state.selected ? THEME_COLORS.automationHeaderSelected : THEME_COLORS.automationHeader;
  ctx.fillRect(rect.x, rect.y, rect.width, headerHeight);
  ctx.fillStyle = THEME_COLORS.automationGraph;
  ctx.fillRect(rect.x, rect.y + headerHeight, rect.width, Math.max(0, rect.height - headerHeight));

  ctx.lineWidth = THEME_METRICS.visualLineWidth;
  ctx.strokeStyle = THEME_COLORS.automationGraphGrid;
  ctx.beginPath();
  for (const markX of state.markXs) {
    if (markX <= rect.x || markX >= rect.x + rect.width) continue;
    const x = Math.round(markX) + THEME_METRICS.visualHairlineOffset;
    ctx.moveTo(x, graph.y); ctx.lineTo(x, graph.y + graph.height);
  }
  for (let row = 1; row < THEME_METRICS.automationGridRows; row += 1) {
    const y = graph.y + (graph.height * row) / THEME_METRICS.automationGridRows + THEME_METRICS.visualHairlineOffset;
    ctx.moveTo(graph.x, y); ctx.lineTo(graph.x + graph.width, y);
  }
  ctx.stroke();
  ctx.strokeStyle = THEME_COLORS.automationGraphMajorGrid;
  ctx.beginPath();
  ctx.moveTo(graph.x, graph.y + graph.height / 2 + THEME_METRICS.visualHairlineOffset);
  ctx.lineTo(graph.x + graph.width, graph.y + graph.height / 2 + THEME_METRICS.visualHairlineOffset);
  ctx.stroke();

  const points = pointsToCanvas(curve.points, layout.curveRect);
  const renderedPoints = pointsToCanvas(flattenCurveForDisplay(curve), layout.curveRect);
  if (renderedPoints.length > 0) {
    const displayPoints = automationCurveDisplayPoints(renderedPoints, rect);
    ctx.beginPath();
    ctx.moveTo(displayPoints[0]?.x ?? graph.x, graph.y + graph.height);
    for (const point of displayPoints) ctx.lineTo(point.x, point.y);
    ctx.lineTo(displayPoints[displayPoints.length - 1]?.x ?? graph.x + graph.width, graph.y + graph.height);
    ctx.closePath();
    const areaGradient = ctx.createLinearGradient(0, graph.y, 0, graph.y + graph.height);
    areaGradient.addColorStop(0, THEME_COLORS.automationCurveFill);
    areaGradient.addColorStop(1, "transparent");
    ctx.fillStyle = areaGradient;
    ctx.fill();

    if (state.guide !== null && state.activePointIndex !== null) {
      ctx.setLineDash([THEME_METRICS.automationGuideDash]);
      ctx.strokeStyle = THEME_COLORS.automation;
      ctx.lineWidth = THEME_METRICS.visualLineWidth;
      ctx.beginPath();
      if (state.guide.time !== null) {
        const x = curveGraph.x + state.guide.time * curveGraph.width;
        ctx.moveTo(x, graph.y); ctx.lineTo(x, graph.y + graph.height);
      }
      if (state.guide.value !== null) {
        const y = curveGraph.y + (1 - state.guide.value) * curveGraph.height;
        ctx.moveTo(rect.x, y); ctx.lineTo(rect.x + rect.width, y);
      }
      ctx.stroke();
      ctx.setLineDash([]);
    }

    ctx.lineCap = "round";
    ctx.lineJoin = "miter";
    ctx.miterLimit = 2;
    drawAutomationLine(ctx, displayPoints, THEME_COLORS.automationCurveShadow, THEME_METRICS.automationCurveShadowWidth);
    drawAutomationLine(ctx, displayPoints, THEME_COLORS.automation, THEME_METRICS.automationCurveWidth);

    const isManual = !automationOf(layout.clip)?.audio;
    const interactive = state.hovered || state.activePointIndex !== null || state.activeTensionIndex !== null;
    const handles = isManual && interactive
      ? automationTensionHandles(curve, rect, layout.curveRect)
      : [];

    if (isManual && interactive) {
      const highlightedPoint = state.activePointIndex ?? state.hoveredPointIndex;
      const highlightedTension = state.activeTensionIndex ?? state.hoveredTensionIndex;
      for (const handle of handles) {
        const active = highlightedTension === handle.segmentIndex;
        if (!active) continue;
        const dragging = state.activeTensionIndex === handle.segmentIndex;
        ctx.beginPath();
        ctx.arc(handle.x, handle.y, THEME_METRICS.automationTensionRadius, 0, Math.PI * 2);
        ctx.strokeStyle = dragging ? THEME_COLORS.textSoft : THEME_COLORS.accent;
        ctx.lineWidth = dragging ? 1.4 : 1.25;
        ctx.stroke();
      }

      points.forEach((point, index) => {
        const active = highlightedPoint === index;
        const pointRadius = active ? THEME_METRICS.automationPointRadiusActive : THEME_METRICS.automationPointRadius;
        ctx.beginPath();
        ctx.arc(point.x, point.y, pointRadius, 0, Math.PI * 2);
        ctx.strokeStyle = active ? THEME_COLORS.textStrong : THEME_COLORS.automation;
        ctx.lineWidth = active ? 1.5 : 1.25;
        ctx.stroke();
      });
    }
    ctx.lineCap = "butt";
    ctx.lineJoin = "miter";

    const activePoint = state.activePointIndex === null ? undefined : points[state.activePointIndex];
    const activeValue = state.activePointIndex === null ? undefined : curve.points[state.activePointIndex]?.value;
    if (activePoint !== undefined && activeValue !== undefined) {
      drawAutomationValueLabel(ctx, rect, activePoint.x, activePoint.y, `${Math.round(activeValue * 100)}%`);
    } else if (state.activeTensionIndex !== null) {
      const handle = handles.find((candidate) => candidate.segmentIndex === state.activeTensionIndex);
      if (handle !== undefined) {
        const pct = Math.round(handle.tension * 100);
        const label = Math.abs(handle.tension) >= 1
          ? (handle.tension > 0 ? "step +1" : "step -1")
          : (pct > 0 ? `+${pct}%` : `${pct}%`);
        drawAutomationValueLabel(ctx, rect, handle.x, handle.y, label);
      }
    }
  }

  ctx.strokeStyle = THEME_COLORS.automationGraphMajorGrid;
  ctx.lineWidth = THEME_METRICS.visualLineWidth;
  ctx.beginPath();
  ctx.moveTo(rect.x, rect.y + headerHeight + THEME_METRICS.visualHairlineOffset);
  ctx.lineTo(rect.x + rect.width, rect.y + headerHeight + THEME_METRICS.visualHairlineOffset);
  ctx.stroke();

  if (state.choosing) {
    ctx.fillStyle = THEME_COLORS.accentSubtle;
    ctx.fillRect(rect.x, rect.y, rect.width, rect.height);
  }

  if (rect.width >= THEME_METRICS.automationLabelMinWidth) {
    ctx.font = THEME_TYPOGRAPHY.canvasLabel;
    ctx.fillStyle = bindings.length > 0 ? THEME_COLORS.automationLabel : THEME_COLORS.automationLabelMuted;
    ctx.textBaseline = "alphabetic";
    const labelX = rect.x + THEME_METRICS.automationLabelInset;
    const labelWidth = Math.max(0, rect.x + rect.width - THEME_METRICS.automationLabelInset - labelX);
    ctx.fillText(fitCanvasLabel(ctx, automationOf(layout.clip)?.audio ? "Audio · " + state.label : state.label, labelWidth), labelX, rect.y + THEME_METRICS.automationLabelBaseline);
  }

  ctx.restore();

  ctx.strokeStyle = state.choosing
    ? THEME_COLORS.accent
    : state.selected
      ? THEME_COLORS.clipSelected
      : state.hovered
        ? THEME_COLORS.clipHover
        : THEME_COLORS.clipBorder;
  ctx.lineWidth = state.choosing || state.selected || state.hovered
    ? THEME_METRICS.visualLineWidthStrong
    : THEME_METRICS.visualLineWidth;
  ctx.beginPath();
  ctx.roundRect(
    rect.x + THEME_METRICS.visualHairlineOffset,
    rect.y + THEME_METRICS.visualHairlineOffset,
    Math.max(0, rect.width - THEME_METRICS.visualLineWidth),
    Math.max(0, rect.height - THEME_METRICS.visualLineWidth),
    radius
  );
  ctx.stroke();

  if (!state.choosing && (state.resize === "left" || state.resize === "right")) {
    const handleX = state.resize === "left" ? rect.x : rect.x + rect.width;
    ctx.fillStyle = THEME_COLORS.automation;
    ctx.fillRect(
      handleX - THEME_METRICS.sequenceClipHandleHalfWidth,
      rect.y + THEME_METRICS.sequenceClipHandleInset,
      THEME_METRICS.sequenceClipHandleHalfWidth * 2,
      Math.max(THEME_METRICS.sequenceClipHandleHeight, rect.height - THEME_METRICS.sequenceClipHandleInset * 2)
    );
  }
}

function drawAutomationValueLabel(ctx: CanvasRenderingContext2D, rect: CanvasRect, x: number, y: number, label: string) {
  ctx.font = THEME_TYPOGRAPHY.canvasLabel;
  ctx.fillStyle = THEME_COLORS.automationLabel;
  ctx.textBaseline = "middle";
  const width = ctx.measureText(label).width;
  const rightX = x + THEME_METRICS.automationValueLabelOffset;
  ctx.fillText(label, rightX + width > rect.x + rect.width ? x - THEME_METRICS.automationValueLabelOffset - width : rightX, y);
}

/** The authored curve holds its first and last values out to the clip edges. */
function automationCurveDisplayPoints(points: Array<{ x: number; y: number }>, rect: CanvasRect) {
  const first = points[0];
  const last = points[points.length - 1];
  if (first === undefined || last === undefined) return [];
  return [
    { x: Math.min(rect.x, first.x), y: first.y },
    ...points,
    { x: Math.max(rect.x + rect.width, last.x), y: last.y }
  ];
}

function drawAutomationLine(
  ctx: CanvasRenderingContext2D,
  points: Array<{ x: number; y: number }>,
  color: string,
  width: number
) {
  ctx.strokeStyle = color;
  ctx.lineWidth = width;
  ctx.beginPath();
  points.forEach((point, index) => {
    if (index === 0) ctx.moveTo(point.x, point.y);
    else ctx.lineTo(point.x, point.y);
  });
  ctx.stroke();
}

export function fitCanvasLabel(ctx: CanvasRenderingContext2D, label: string, maxWidth: number) {
  if (maxWidth <= 0 || ctx.measureText(label).width <= maxWidth) return label;
  const ellipsis = "...";
  let fitted = label;
  while (fitted.length > 0 && ctx.measureText(`${fitted}${ellipsis}`).width > maxWidth) {
    fitted = fitted.slice(0, -1);
  }
  return fitted.length > 0 ? `${fitted}${ellipsis}` : ellipsis;
}
