import type { SequenceCurve, SequenceCurvePoint } from "../../types";
import { clamp } from "./shared";

/** Exponential steepness scaling for smooth tensions in `(-1, 1)`, matching `donder_language::sampling::CURVE_TENSION_STEEPNESS`. Exact `±1` is a true stair step. */
export const CURVE_TENSION_STEEPNESS = 16.0;

/** Tension snap increment when holding Shift while dragging a bend handle (`-1, -0.75, …, 0, …, 1`). */
export const CURVE_TENSION_DETENT_STEP = 0.25;

const TENSION_ROUND_SCALE = 1000;
const CURVE_FLATTEN_TOLERANCE = 5e-4;
const CURVE_FLATTEN_MAX_DEPTH = 7;

/** Normalized exponential easing on `u` in `0..=1` for signed steepness `k`. */
function exponentialEase(k: number, u: number): number {
  if (u <= 0) return 0;
  if (u >= 1) return 1;
  if (Math.abs(k) < 1e-4) return u + 0.5 * k * u * (u - 1);
  return (Math.exp(k * u) - 1) / (Math.exp(k) - 1);
}

/** Round tension to 3 decimal places and normalize `-0` to `0`. */
export function roundTension(tension: number): number {
  const rounded = Math.round(clamp(tension, -1, 1) * TENSION_ROUND_SCALE) / TENSION_ROUND_SCALE;
  return Object.is(rounded, -0) ? 0 : rounded;
}

/** Snap tension to clean detents (including `0` for linear and `±1` for true stair steps). */
export function snapTensionDetent(tension: number, step = CURVE_TENSION_DETENT_STEP): number {
  const snapped = Math.round(clamp(tension, -1, 1) / step) * step;
  return Object.is(snapped, -0) ? 0 : roundTension(snapped);
}

/** Evaluate a single segment from `start` to `finish` with visual-bow `tension` in `-1..=1` at `u` in `0..=1`. At `|tension| == 1`, the segment is a true stair step. */
export function sampleCurveSegment(start: number, finish: number, tension: number, u: number): number {
  const delta = finish - start;
  if (delta === 0 || tension === 0) return start + delta * u;
  if (Math.abs(tension) >= 1) {
    const jumpAtStart = (delta > 0) === (tension > 0);
    return jumpAtStart ? (u >= 0 ? finish : start) : (u >= 1 ? finish : start);
  }
  const k = delta > 0 ? -tension * CURVE_TENSION_STEEPNESS : tension * CURVE_TENSION_STEEPNESS;
  return start + delta * exponentialEase(k, u);
}

/** Compute updated tension from vertical pointer travel (dragging up bows upward, down bows downward). */
export function tensionFromVerticalDrag(startTension: number, deltaY: number, dragSpanPx: number): number {
  return roundTension(startTension - deltaY / Math.max(1, dragSpanPx));
}

/** Whether the segment from `a` to `b` can meaningfully bend (non-vertical and non-flat). */
export function hasTensionHandle(a: SequenceCurvePoint, b: SequenceCurvePoint): boolean {
  return b.time > a.time && b.value !== a.value;
}

/** Point on the curve at the horizontal midpoint of segment `(a, b)` with `tension`. */
export function segmentMidpoint(a: SequenceCurvePoint, b: SequenceCurvePoint, tension: number): SequenceCurvePoint {
  return {
    time: 0.5 * (a.time + b.time),
    value: sampleCurveSegment(a.value, b.value, tension, 0.5)
  };
}

/** Pixel-space rectangle and value range onto which a curve is projected. */
export type CurveViewport = {
  x: number;
  y: number;
  width: number;
  height: number;
  minValue: number;
  maxValue: number;
};

/** A draggable segment midpoint handle in viewport coordinates. */
export type CurveTensionHandle = {
  segmentIndex: number;
  x: number;
  y: number;
  tension: number;
};

/** The point or tension handle under a pointer in a curve editor. */
export type CurveHandleHit =
  | { kind: "point"; index: number }
  | { kind: "tension"; segmentIndex: number };

/** Project a curve point into viewport coordinates. */
export function curvePointToViewport(point: SequenceCurvePoint, viewport: CurveViewport): { x: number; y: number } {
  const span = viewport.maxValue - viewport.minValue;
  const normalizedValue = span === 0 ? 0 : (point.value - viewport.minValue) / span;
  return {
    x: viewport.x + clamp(point.time, 0, 1) * viewport.width,
    y: viewport.y + (1 - normalizedValue) * viewport.height
  };
}

/** Draggable midpoint tension handles for segments wide enough to show one without crowding endpoints. */
export function curveTensionHandles(
  curve: SequenceCurve,
  viewport: CurveViewport,
  minSpanPx: number,
  clipX?: { min: number; max: number }
): CurveTensionHandle[] {
  const span = viewport.maxValue - viewport.minValue;
  if (span === 0) return [];
  const handles: CurveTensionHandle[] = [];
  for (let i = 0; i < curve.points.length - 1; i += 1) {
    const start = curve.points[i];
    const finish = curve.points[i + 1];
    if (start === undefined || finish === undefined || !hasTensionHandle(start, finish)) continue;
    const dxPx = (finish.time - start.time) * viewport.width;
    const dyPx = ((finish.value - start.value) / span) * viewport.height;
    if (Math.hypot(dxPx, dyPx) < minSpanPx) continue;
    const tension = curve.tensions[i] ?? 0;
    const mid = segmentMidpoint(start, finish, tension);
    const pos = curvePointToViewport(mid, viewport);
    if (clipX !== undefined && (pos.x < clipX.min || pos.x > clipX.max)) continue;
    handles.push({ segmentIndex: i, x: pos.x, y: pos.y, tension });
  }
  return handles;
}

/** Index of the topmost curve point within `radius` of `(x, y)`, or `null`. */
export function hitCurvePoint(
  points: SequenceCurvePoint[],
  viewport: CurveViewport,
  x: number,
  y: number,
  radius: number
): number | null {
  for (let index = points.length - 1; index >= 0; index -= 1) {
    const pt = points[index];
    if (pt === undefined) continue;
    const pos = curvePointToViewport(pt, viewport);
    if (Math.hypot(pos.x - x, pos.y - y) <= radius) return index;
  }
  return null;
}

/** Segment index of the topmost tension handle within `radius` of `(x, y)`, or `null`. */
export function hitCurveTensionHandle(
  handles: CurveTensionHandle[],
  x: number,
  y: number,
  radius: number
): number | null {
  for (let index = handles.length - 1; index >= 0; index -= 1) {
    const handle = handles[index];
    if (handle !== undefined && Math.hypot(handle.x - x, handle.y - y) <= radius) {
      return handle.segmentIndex;
    }
  }
  return null;
}

/** Hit-test curve points first, then midpoint tension handles. */
export function hitCurveHandle(
  curve: SequenceCurve,
  viewport: CurveViewport,
  x: number,
  y: number,
  options: { pointRadius: number; tensionRadius: number; minTensionSpanPx: number; clipX?: { min: number; max: number } }
): CurveHandleHit | null {
  const pointIndex = hitCurvePoint(curve.points, viewport, x, y, options.pointRadius);
  if (pointIndex !== null) return { kind: "point", index: pointIndex };
  const handles = curveTensionHandles(curve, viewport, options.minTensionSpanPx, options.clipX);
  const segmentIndex = hitCurveTensionHandle(handles, x, y, options.tensionRadius);
  if (segmentIndex !== null) return { kind: "tension", segmentIndex };
  return null;
}

/** Ensure `tensions` has exact length `max(0, points.length - 1)` with finite values in `-1..=1`. */
export function normalizeCurve(curve: SequenceCurve): SequenceCurve {
  const expected = Math.max(0, curve.points.length - 1);
  const tensions = Array.from({ length: expected }, (_, index) => {
    const raw = curve.tensions[index];
    return typeof raw === "number" && Number.isFinite(raw) ? clamp(raw, -1, 1) : 0;
  });
  return { points: curve.points, tensions };
}

/** Piecewise-linear curve with zero tension on every segment. */
export function linearCurve(points: SequenceCurvePoint[]): SequenceCurve {
  return {
    points,
    tensions: Array.from({ length: Math.max(0, points.length - 1) }, () => 0)
  };
}

/** Adaptively flatten a curve into dense display points for smooth Canvas/SVG rendering. */
export function flattenCurveForDisplay(curve: SequenceCurve): SequenceCurvePoint[] {
  const { points, tensions } = curve;
  const first = points[0];
  if (first === undefined) return [];
  const out: SequenceCurvePoint[] = [first];
  for (let i = 0; i < points.length - 1; i += 1) {
    const start = points[i];
    const finish = points[i + 1];
    if (start === undefined || finish === undefined) continue;
    const tension = tensions[i] ?? 0;
    const dx = finish.time - start.time;
    const dy = finish.value - start.value;
    if (tension === 0 || dx <= 0 || dy === 0) {
      out.push(finish);
      continue;
    }
    if (Math.abs(tension) >= 1) {
      const jumpAtStart = (dy > 0) === (tension > 0);
      out.push({
        time: jumpAtStart ? start.time : finish.time,
        value: jumpAtStart ? finish.value : start.value
      });
      out.push(finish);
      continue;
    }
    const k = dy > 0 ? -tension * CURVE_TENSION_STEEPNESS : tension * CURVE_TENSION_STEEPNESS;
    const subdivide = (u0: number, s0: number, u1: number, s1: number, depth: number) => {
      const uMid = 0.5 * (u0 + u1);
      const sMid = exponentialEase(k, uMid);
      if (depth >= CURVE_FLATTEN_MAX_DEPTH || Math.abs(sMid - 0.5 * (s0 + s1)) <= CURVE_FLATTEN_TOLERANCE) {
        return;
      }
      subdivide(u0, s0, uMid, sMid, depth + 1);
      out.push({ time: start.time + dx * uMid, value: start.value + dy * sMid });
      subdivide(uMid, sMid, u1, s1, depth + 1);
    };
    subdivide(0, 0, 1, 1, 0);
    out.push(finish);
  }
  return out;
}

/** Insert `point` after every existing point at or before its time, preserving exact split tensions. */
export function insertCurvePoint(curve: SequenceCurve, point: SequenceCurvePoint): { curve: SequenceCurve; index: number } {
  const { points, tensions } = normalizeCurve(curve);
  const after = points.findIndex((candidate) => candidate.time > point.time);
  const index = after === -1 ? points.length : after;
  const nextPoints = [...points.slice(0, index), point, ...points.slice(index)];
  if (points.length === 0) {
    return { curve: { points: nextPoints, tensions: [] }, index };
  }
  if (index === 0) {
    return { curve: { points: nextPoints, tensions: [0, ...tensions] }, index };
  }
  if (index === points.length) {
    return { curve: { points: nextPoints, tensions: [...tensions, 0] }, index };
  }
  const left = points[index - 1];
  const right = points[index];
  const oldTension = tensions[index - 1] ?? 0;
  let leftTension = 0;
  let rightTension = 0;
  if (left !== undefined && right !== undefined && right.time > left.time && oldTension !== 0) {
    if (Math.abs(oldTension) >= 1) {
      const dy = right.value - left.value;
      const jumpAtStart = (dy > 0) === (oldTension > 0);
      leftTension = jumpAtStart ? (oldTension > 0 ? 1 : -1) : 0;
      rightTension = jumpAtStart ? 0 : (oldTension > 0 ? 1 : -1);
    } else {
      const u = clamp((point.time - left.time) / (right.time - left.time), 0, 1);
      leftTension = roundTension(oldTension * u);
      rightTension = roundTension(oldTension * (1 - u));
    }
  }
  const nextTensions = [
    ...tensions.slice(0, index - 1),
    leftTension,
    rightTension,
    ...tensions.slice(index)
  ];
  return { curve: { points: nextPoints, tensions: nextTensions }, index };
}

/** Remove the point at `index` (keeping at least one point). Monotonic adjacent segments recombine tensions. */
export function removeCurvePoint(curve: SequenceCurve, index: number): SequenceCurve {
  const { points, tensions } = normalizeCurve(curve);
  if (points.length <= 1 || index < 0 || index >= points.length) return { points, tensions };
  const nextPoints = points.filter((_, candidateIndex) => candidateIndex !== index);
  if (index === 0) {
    return { points: nextPoints, tensions: tensions.slice(1) };
  }
  if (index === points.length - 1) {
    return { points: nextPoints, tensions: tensions.slice(0, -1) };
  }
  const prev = points[index - 1];
  const curr = points[index];
  const next = points[index + 1];
  let merged = 0;
  if (prev !== undefined && curr !== undefined && next !== undefined) {
    const dy1 = curr.value - prev.value;
    const dy2 = next.value - curr.value;
    if ((dy1 > 0 && dy2 > 0) || (dy1 < 0 && dy2 < 0)) {
      merged = roundTension((tensions[index - 1] ?? 0) + (tensions[index] ?? 0));
    }
  }
  const nextTensions = [
    ...tensions.slice(0, index - 1),
    merged,
    ...tensions.slice(index + 1)
  ];
  return { points: nextPoints, tensions: nextTensions };
}

/** Move a point while keeping its time clamped between its neighbors so stacked steps never swap. */
export function moveCurvePointOrdered(curve: SequenceCurve, index: number, point: SequenceCurvePoint): SequenceCurve {
  const { points, tensions } = normalizeCurve(curve);
  const time = clamp(point.time, points[index - 1]?.time ?? 0, points[index + 1]?.time ?? 1);
  return {
    points: points.map((candidate, candidateIndex) => candidateIndex === index ? { time, value: point.value } : candidate),
    tensions
  };
}

/** Set the tension for segment `segmentIndex` (between `points[segmentIndex]` and `points[segmentIndex + 1]`). */
export function setCurveTension(curve: SequenceCurve, segmentIndex: number, tension: number): SequenceCurve {
  const { points, tensions } = normalizeCurve(curve);
  if (segmentIndex < 0 || segmentIndex >= tensions.length) return { points, tensions };
  const next = roundTension(tension);
  return {
    points,
    tensions: tensions.map((candidate, index) => index === segmentIndex ? next : candidate)
  };
}

/** Flip horizontally: reverse points (`time -> 1 - time`) and reverse tensions (visual bow direction stays identical). */
export function flipCurveHorizontal(curve: SequenceCurve, roundTime: (time: number) => number): SequenceCurve {
  const { points, tensions } = normalizeCurve(curve);
  return {
    points: [...points].reverse().map((point) => ({ ...point, time: roundTime(1 - point.time) })),
    tensions: [...tensions].reverse()
  };
}

/** Flip vertically within `[min, max]`: mirror point values and negate tensions. */
export function flipCurveVertical(curve: SequenceCurve, min: number, max: number, roundValue: (value: number) => number): SequenceCurve {
  const { points, tensions } = normalizeCurve(curve);
  return {
    points: points.map((point) => ({ ...point, value: roundValue(min + max - point.value) })),
    tensions: tensions.map((tension) => tension === 0 ? 0 : -tension)
  };
}
