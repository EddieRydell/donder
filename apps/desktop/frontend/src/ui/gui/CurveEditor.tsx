import { Fragment, useEffect, useId, useRef, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";
import { Minus, RotateCcw } from "lucide-react";
import { isSecondaryClick } from "../../platform";
import { matchesCommand } from "../../commandRegistry";
import { THEME_METRICS } from "../../theme";
import type { SequenceCurve, SequenceParamRange } from "../../types";
import { IconButton, NumberField, Section } from "../kit";
import { ParamName } from "./ParamProblem";
import { clamp } from "./shared";
import {
  curvePointToViewport,
  curveTensionHandles,
  flattenCurveForDisplay,
  hitCurveHandle,
  insertCurvePoint,
  moveCurvePointOrdered,
  normalizeCurve,
  removeCurvePoint,
  setCurveTension,
  snapTensionDetent,
  tensionFromVerticalDrag,
  type CurveHandleHit,
  type CurveViewport
} from "./curveMath";

const CURVE_EDITOR = {
  width: THEME_METRICS.curveEditorWidth,
  height: THEME_METRICS.curveEditorHeight,
  padX: THEME_METRICS.curveEditorPadX,
  padY: THEME_METRICS.curveEditorPadY,
  roundScale: 1000,
  flatRangeEpsilon: 0.0001,
  valueSteps: 20
} as const;

type EditedSequenceCurvePoint = { time: number; value: number };

type CurveDragState =
  | { kind: "point"; index: number }
  | { kind: "tension"; segmentIndex: number; startClientY: number; startTension: number };

function curveHandlesEqual(left: CurveHandleHit | null, right: CurveHandleHit | null): boolean {
  if (left === right) return true;
  if (left === null || right === null || left.kind !== right.kind) return false;
  return left.kind === "point"
    ? right.kind === "point" && left.index === right.index
    : right.kind === "tension" && left.segmentIndex === right.segmentIndex;
}

export function CurveEditor({
  name,
  curve,
  range = null,
  commit,
  readOnly = false,
  showName = true,
  headerActions = null
}: {
  name: string;
  curve: SequenceCurve;
  /** The param's declared value range fixes the axis; without one it fits the points. */
  range?: SequenceParamRange | null;
  commit: (curve: SequenceCurve) => Promise<void>;
  readOnly?: boolean;
  showName?: boolean;
  headerActions?: ReactNode;
}) {
  const {
    draft,
    draftRef,
    update,
    movePoint,
    setPointNumeric,
    insertPoint,
    deletePoint,
    setTension
  } = useCurveDrafts({ curve, commit, readOnly });
  const gradientId = useId();
  const svgRef = useRef<SVGSVGElement | null>(null);
  const dragging = useRef<CurveDragState | null>(null);
  const [activeDrag, setActiveDrag] = useState<CurveHandleHit | null>(null);
  const [hoveredHandle, setHoveredHandle] = useState<CurveHandleHit | null>(null);
  const [focusedHandle, setFocusedHandle] = useState<CurveHandleHit | null>(null);
  const [editingRowIndex, setEditingRowIndex] = useState<number | null>(null);
  const [graphHovered, setGraphHovered] = useState(false);

  const viewWidth = CURVE_EDITOR.width + CURVE_EDITOR.padX * 2;
  const viewHeight = CURVE_EDITOR.height + CURVE_EDITOR.padY * 2;
  const valueRange = curveAxis(draft.points, range);
  const viewport: CurveViewport = {
    x: CURVE_EDITOR.padX,
    y: CURVE_EDITOR.padY,
    width: CURVE_EDITOR.width,
    height: CURVE_EDITOR.height,
    minValue: valueRange.min,
    maxValue: valueRange.max
  };
  const { linePath, areaPath } = curveSvgPaths(draft, viewport);

  const svgCoordsFromClient = (clientX: number, clientY: number): { x: number; y: number; inside: boolean } | null => {
    const rect = svgRef.current?.getBoundingClientRect();
    if (rect === undefined) return null;
    const inside = clientX >= rect.left && clientX <= rect.right && clientY >= rect.top && clientY <= rect.bottom;
    return {
      x: ((clientX - rect.left) / Math.max(1, rect.width)) * viewWidth,
      y: ((clientY - rect.top) / Math.max(1, rect.height)) * viewHeight,
      inside
    };
  };

  const pointFromPointer = (event: PointerEvent<SVGSVGElement>): EditedSequenceCurvePoint => {
    const coords = svgCoordsFromClient(event.clientX, event.clientY);
    if (coords === null) return { time: 0, value: 0 };
    const x = clamp((coords.x - CURVE_EDITOR.padX) / CURVE_EDITOR.width, 0, 1);
    const y = clamp((coords.y - CURVE_EDITOR.padY) / CURVE_EDITOR.height, 0, 1);
    return {
      time: roundCurveValue(x),
      value: roundCurveValue(valueRange.max - y * (valueRange.max - valueRange.min))
    };
  };

  const tensionHandles = !readOnly
    ? curveTensionHandles(draft, viewport, THEME_METRICS.curveTensionMinSpanPx)
    : [];

  const hitHandleAt = (clientX: number, clientY: number, source: SequenceCurve = draftRef.current): CurveHandleHit | null => {
    if (readOnly) return null;
    const coords = svgCoordsFromClient(clientX, clientY);
    if (coords === null) return null;
    const axis = curveAxis(source.points, range);
    return hitCurveHandle(
      source,
      { ...viewport, minValue: axis.min, maxValue: axis.max },
      coords.x,
      coords.y,
      {
        pointRadius: THEME_METRICS.curvePointHitRadius,
        tensionRadius: THEME_METRICS.curveTensionHitRadius,
        minTensionSpanPx: THEME_METRICS.curveTensionMinSpanPx
      }
    );
  };

  const activeHandle = activeDrag ?? hoveredHandle ?? focusedHandle;
  const highlightedPointIndex = activeHandle?.kind === "point"
    ? activeHandle.index
    : editingRowIndex;
  const highlightedTensionIndex = activeHandle?.kind === "tension"
    ? activeHandle.segmentIndex
    : null;
  const showNodes = !readOnly && (graphHovered || activeDrag !== null || focusedHandle !== null || editingRowIndex !== null);

  const updateHoveredHandle = (next: CurveHandleHit | null) => {
    setHoveredHandle((prev) => curveHandlesEqual(prev, next) ? prev : next);
  };

  const endDrag = (event: PointerEvent<SVGSVGElement>, cancelled: boolean) => {
    if (dragging.current === null) return;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    dragging.current = null;
    setActiveDrag(null);
    update(draftRef.current);
    if (cancelled) {
      updateHoveredHandle(null);
      setGraphHovered(false);
    } else {
      const coords = svgCoordsFromClient(event.clientX, event.clientY);
      const inside = coords?.inside ?? false;
      setGraphHovered(inside);
      updateHoveredHandle(inside ? hitHandleAt(event.clientX, event.clientY, draftRef.current) : null);
    }
  };

  const graphCursorClass = readOnly
    ? "readonly"
    : activeDrag?.kind === "point"
      ? "cursor-grabbing"
      : activeDrag?.kind === "tension" || hoveredHandle?.kind === "tension"
        ? "cursor-ns-resize"
        : hoveredHandle?.kind === "point"
          ? "cursor-grab"
          : "";

  const activePoint = activeHandle?.kind === "point" ? draft.points[activeHandle.index] : undefined;
  const activeTension = activeHandle?.kind === "tension" ? draft.tensions[activeHandle.segmentIndex] : undefined;
  const showReadout = activePoint !== undefined || activeTension !== undefined;

  return (
    <div className="effect-param-group float-curve-editor">
      {showName && <ParamName name={name} />}
      <div className="float-curve-frame">
        <div className={`float-curve-header ${showReadout ? "active" : ""}`}>
          {activePoint !== undefined && activeHandle?.kind === "point" ? (
            <>
              <div className="float-curve-readout">
                <span className="float-curve-readout-tag">P{activeHandle.index + 1}</span>
                <span className="float-curve-readout-pair">
                  <span className="float-curve-readout-key">t</span>
                  <span className="float-curve-readout-val">{formatCurveReadout(activePoint.time)}</span>
                </span>
                <span className="float-curve-readout-pair">
                  <span className="float-curve-readout-key">v</span>
                  <span className="float-curve-readout-val">{formatCurveReadout(activePoint.value)}</span>
                </span>
              </div>
              {!readOnly && draft.points.length > 1 && <span className="float-curve-hint">right-click del</span>}
            </>
          ) : activeTension !== undefined ? (
            <>
              <div className="float-curve-readout">
                <span className="float-curve-readout-tag">{Math.abs(activeTension) >= 1 ? "step" : "bend"}</span>
                <span className="float-curve-readout-val">{formatSignedTension(activeTension)}</span>
              </div>
              {!readOnly && <span className="float-curve-hint">{activeDrag !== null ? "Shift detents" : "dbl-click reset"}</span>}
            </>
          ) : (
            <>
              <div className="float-curve-readout">
                <span>{formatCurveReadout(valueRange.min)} – {formatCurveReadout(valueRange.max)}</span>
              </div>
              {headerActions !== null && <div className="float-curve-header-actions">{headerActions}</div>}
            </>
          )}
        </div>
        <svg
          ref={svgRef}
          className={`float-curve-graph ${graphCursorClass}`}
          viewBox={`0 0 ${viewWidth} ${viewHeight}`}
          role="img"
          aria-label={`${name} curve`}
          onPointerEnter={(event) => {
            setGraphHovered(true);
            if (dragging.current === null) {
              updateHoveredHandle(hitHandleAt(event.clientX, event.clientY));
            }
          }}
          onPointerLeave={() => {
            if (dragging.current === null) {
              setGraphHovered(false);
              updateHoveredHandle(null);
            }
          }}
          onPointerDown={(event) => {
            if (isSecondaryClick(event) || readOnly) return;
            const hit = hitHandleAt(event.clientX, event.clientY);
            event.currentTarget.setPointerCapture(event.pointerId);
            if (hit?.kind === "point") {
              dragging.current = hit;
              setActiveDrag(hit);
              setHoveredHandle(hit);
              return;
            }
            if (hit?.kind === "tension") {
              const startTension = draftRef.current.tensions[hit.segmentIndex] ?? 0;
              dragging.current = {
                kind: "tension",
                segmentIndex: hit.segmentIndex,
                startClientY: event.clientY,
                startTension
              };
              setActiveDrag(hit);
              setHoveredHandle(hit);
              return;
            }
            const point = pointFromPointer(event);
            const index = insertPoint(point);
            const nextDrag: CurveHandleHit = { kind: "point", index };
            dragging.current = nextDrag;
            setActiveDrag(nextDrag);
            setHoveredHandle(nextDrag);
          }}
          onPointerMove={(event) => {
            const current = dragging.current;
            if (current === null) {
              setGraphHovered(true);
              updateHoveredHandle(hitHandleAt(event.clientX, event.clientY));
              return;
            }
            if (current.kind === "point") {
              movePoint(current.index, pointFromPointer(event), false);
            } else {
              let tension = tensionFromVerticalDrag(
                current.startTension,
                event.clientY - current.startClientY,
                THEME_METRICS.curveTensionDragSpanPx
              );
              if (event.shiftKey) tension = snapTensionDetent(tension);
              setTension(current.segmentIndex, tension, false);
            }
          }}
          onPointerUp={(event) => { endDrag(event, false); }}
          onPointerCancel={(event) => { endDrag(event, true); }}
          onDoubleClick={(event) => {
            if (readOnly) return;
            const hit = hitHandleAt(event.clientX, event.clientY);
            if (hit?.kind === "tension") {
              event.stopPropagation();
              setTension(hit.segmentIndex, 0, true);
              setHoveredHandle(hitHandleAt(event.clientX, event.clientY, draftRef.current));
            }
          }}
          onContextMenu={(event) => {
            if (readOnly) return;
            const hit = hitHandleAt(event.clientX, event.clientY);
            if (hit === null) return;
            event.preventDefault();
            event.stopPropagation();
            if (hit.kind === "tension") {
              setTension(hit.segmentIndex, 0, true);
            } else {
              deletePoint(hit.index);
            }
            setHoveredHandle(hitHandleAt(event.clientX, event.clientY, draftRef.current));
          }}
        >
          <defs>
            <linearGradient id={gradientId} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" stopColor="var(--donder-curve-area-top)" />
              <stop offset="100%" stopColor="var(--donder-curve-area-bottom)" />
            </linearGradient>
          </defs>
          {[0.25, 0.5, 0.75].map((fraction) => {
            const y = CURVE_EDITOR.padY + fraction * CURVE_EDITOR.height;
            const x = CURVE_EDITOR.padX + fraction * CURVE_EDITOR.width;
            const major = fraction === 0.5;
            return (
              <Fragment key={fraction}>
                <line className={`float-curve-grid-line ${major ? "major" : ""}`} x1="0" y1={y} x2={viewWidth} y2={y} />
                <line className={`float-curve-grid-line ${major ? "major" : ""}`} x1={x} y1="0" x2={x} y2={viewHeight} />
              </Fragment>
            );
          })}
          {areaPath !== "" && <path d={areaPath} fill={`url(#${gradientId})`} />}
          {linePath !== "" && <path className="float-curve-line" d={linePath} />}
          {tensionHandles.map((handle) => {
            const active = highlightedTensionIndex === handle.segmentIndex;
            const isDragging = activeDrag?.kind === "tension" && activeDrag.segmentIndex === handle.segmentIndex;
            const r = active ? THEME_METRICS.curveTensionRadius + 0.4 : THEME_METRICS.curveTensionRadius;
            return (
              <g
                key={`tension-${handle.segmentIndex}`}
                className={`float-curve-tension-group ${active ? "active" : ""} ${isDragging ? "dragging" : ""}`}
                tabIndex={0}
                aria-label={`Segment ${handle.segmentIndex + 1} bend`}
                onKeyDown={(event) => {
                  if (matchesCommand(event.nativeEvent, "edit.delete") || event.key === "0") {
                    event.preventDefault();
                    event.stopPropagation();
                    setTension(handle.segmentIndex, 0, true);
                  }
                }}
                onFocus={() => { setFocusedHandle({ kind: "tension", segmentIndex: handle.segmentIndex }); }}
                onBlur={() => {
                  setFocusedHandle((prev) =>
                    prev?.kind === "tension" && prev.segmentIndex === handle.segmentIndex ? null : prev
                  );
                }}
              >
                {showNodes && (
                  <circle className="float-curve-tension-outline" cx={handle.x} cy={handle.y} r={r} />
                )}
              </g>
            );
          })}
          {!readOnly && draft.points.map((point, index) => {
            const { x, y } = curvePointToViewport(point, viewport);
            const active = highlightedPointIndex === index;
            const radius = active ? THEME_METRICS.curvePointRadiusActive : THEME_METRICS.curvePointRadius;
            return (
              <g
                key={index}
                className={`float-curve-point-group ${active ? "active" : ""}`}
                tabIndex={0}
                aria-label={`Point ${index + 1}`}
                onKeyDown={(event) => { deletePointOnKey(event, () => { deletePoint(index); }); }}
                onFocus={() => { setFocusedHandle({ kind: "point", index }); }}
                onBlur={() => {
                  setFocusedHandle((prev) =>
                    prev?.kind === "point" && prev.index === index ? null : prev
                  );
                }}
              >
                {showNodes && (
                  <circle className="float-curve-point-outline" cx={x} cy={y} r={radius} />
                )}
              </g>
            );
          })}
        </svg>
      </div>
      {!readOnly && (
        <Section title={`Points · ${draft.points.length}`} defaultOpen={false}>
          <div className="float-curve-point-list">
            {draft.points.map((point, index) => {
              const tension = index < draft.points.length - 1 ? draft.tensions[index] ?? 0 : null;
              return (
                <Fragment key={index}>
                  <div
                    className={`float-curve-point-row ${editingRowIndex === index ? "selected" : ""}`}
                    onFocus={() => { setEditingRowIndex(index); }}
                    onBlur={(event) => {
                      if (!event.currentTarget.contains(event.relatedTarget)) {
                        setEditingRowIndex((prev) => prev === index ? null : prev);
                      }
                    }}
                  >
                    <NumberField name={`Point ${index + 1} time`} label="t" value={point.time} min={0} max={1} step={0.01}
                      onCommit={(time) => { setPointNumeric(index, { ...point, time }); }} />
                    <NumberField name={`Point ${index + 1} value`} label="v" value={point.value} step={curveValueStep(valueRange)}
                      {...(range === null ? {} : { min: range.min, max: range.max })}
                      onCommit={(value) => { setPointNumeric(index, { ...point, value }); }} />
                    <IconButton icon={Minus} label="Delete point" disabled={draft.points.length <= 1} onClick={() => { deletePoint(index); }} />
                  </div>
                  {tension !== null && (
                    <div className="float-curve-tension-row">
                      <NumberField
                        name={`Segment ${index + 1} tension`}
                        label="bend"
                        value={tension}
                        min={-1}
                        max={1}
                        step={0.05}
                        onCommit={(next) => { setTension(index, next, true); }}
                      />
                      <IconButton
                        icon={RotateCcw}
                        label="Reset segment straight"
                        disabled={tension === 0}
                        onClick={() => { setTension(index, 0, true); }}
                      />
                    </div>
                  )}
                </Fragment>
              );
            })}
          </div>
        </Section>
      )}
    </div>
  );
}

/** The editable copy of a curve (points and segment tensions). */
function useCurveDrafts({ curve, commit, readOnly }: {
  curve: SequenceCurve;
  commit: (curve: SequenceCurve) => Promise<void>;
  readOnly: boolean;
}) {
  const initial = normalizeCurve(curve);
  const [draft, setDraft] = useState(initial);
  const draftRef = useRef(initial);
  const signature = JSON.stringify(initial);
  const lastCommittedSignature = useRef(signature);
  const pendingSignature = useRef<string | null>(null);
  useEffect(() => {
    draftRef.current = draft;
  }, [draft]);
  useEffect(() => {
    const draftSignature = JSON.stringify(draftRef.current);
    if (signature === draftSignature) {
      pendingSignature.current = null;
      return;
    }
    if (pendingSignature.current === draftSignature) return;
    const next = normalizeCurve(curve);
    setDraft(next);
    draftRef.current = next;
    lastCommittedSignature.current = signature;
  }, [curve, signature]);
  const show = (next: SequenceCurve) => {
    setDraft(next);
    draftRef.current = next;
  };
  const update = (next: SequenceCurve) => {
    if (readOnly) return;
    const normalized = normalizeCurve(next);
    if (normalized.points.length === 0 || normalized.points.some((point) => !Number.isFinite(point.time) || !Number.isFinite(point.value))) {
      return;
    }
    const nextSignature = JSON.stringify(normalized);
    show(normalized);
    if (nextSignature === lastCommittedSignature.current) return;
    lastCommittedSignature.current = nextSignature;
    pendingSignature.current = nextSignature;
    void commit(normalized).catch(() => {
      pendingSignature.current = null;
    });
  };
  const movePoint = (index: number, point: EditedSequenceCurvePoint, commitChange: boolean) => {
    const next = moveCurvePointOrdered(draftRef.current, index, point);
    show(next);
    if (commitChange) update(next);
  };
  const setPointNumeric = (index: number, point: EditedSequenceCurvePoint) => {
    const current = draftRef.current;
    const clampedTime = clamp(point.time, 0, 1);
    const prevTime = current.points[index - 1]?.time ?? 0;
    const nextTime = current.points[index + 1]?.time ?? 1;
    if (clampedTime >= prevTime && clampedTime <= nextTime) {
      movePoint(index, { time: clampedTime, value: point.value }, true);
      return;
    }
    const without = removeCurvePoint(current, index);
    const inserted = insertCurvePoint(without, { time: clampedTime, value: point.value });
    update(inserted.curve);
  };
  const insertPoint = (point: EditedSequenceCurvePoint): number => {
    const added = insertCurvePoint(draftRef.current, point);
    show(added.curve);
    return added.index;
  };
  const deletePoint = (index: number) => {
    if (draftRef.current.points.length <= 1) return;
    const next = removeCurvePoint(draftRef.current, index);
    update(next);
  };
  const setTension = (segmentIndex: number, tension: number, commitChange: boolean) => {
    const next = setCurveTension(draftRef.current, segmentIndex, tension);
    show(next);
    if (commitChange) update(next);
  };
  return { draft, draftRef, update, movePoint, setPointNumeric, insertPoint, deletePoint, setTension };
}

function deletePointOnKey(event: KeyboardEvent, onDelete: () => void) {
  if (!matchesCommand(event.nativeEvent, "edit.delete")) return;
  event.preventDefault();
  event.stopPropagation();
  onDelete();
}

/** Stored curve (values in 0..1) as shown on a param's range, and back. */
export function toCurveAxis(curve: SequenceCurve, range: SequenceParamRange | null): SequenceCurve {
  if (range === null) return curve;
  return {
    points: curve.points.map((point) => ({ ...point, value: roundCurveValue(range.min + point.value * (range.max - range.min)) })),
    tensions: curve.tensions
  };
}

export function fromCurveAxis(curve: SequenceCurve, range: SequenceParamRange | null): SequenceCurve {
  if (range === null || range.max <= range.min) return curve;
  return {
    points: curve.points.map((point) => ({ ...point, value: (point.value - range.min) / (range.max - range.min) })),
    tensions: curve.tensions
  };
}

export function curveAxis(points: EditedSequenceCurvePoint[], range: SequenceParamRange | null) {
  if (range !== null && range.max > range.min) return range;
  const values = points.map((point) => point.value).filter(Number.isFinite);
  const min = Math.min(0, ...values);
  const max = Math.max(1, ...values);
  if (Math.abs(max - min) < CURVE_EDITOR.flatRangeEpsilon) return { min: min - 0.5, max: max + 0.5 };
  return { min, max };
}

/** One twentieth of the axis, as 0.05 is of a unit axis. */
function curveValueStep(axis: { min: number; max: number }) {
  return roundCurveValue((axis.max - axis.min) / CURVE_EDITOR.valueSteps);
}

function curveSvgPaths(curve: SequenceCurve, viewport: CurveViewport): { linePath: string; areaPath: string } {
  const flattened = flattenCurveForDisplay(curve);
  const first = flattened[0];
  const last = flattened[flattened.length - 1];
  if (first === undefined || last === undefined) return { linePath: "", areaPath: "" };
  const display = [
    ...(first.time > 0 ? [{ time: 0, value: first.value }] : []),
    ...flattened,
    ...(last.time < 1 ? [{ time: 1, value: last.value }] : [])
  ];
  const coords = display.map((point) => curvePointToViewport(point, viewport));
  const linePath = coords
    .map((point, index) => `${index === 0 ? "M" : "L"}${point.x.toFixed(2)} ${point.y.toFixed(2)}`)
    .join(" ");
  const baseline = (viewport.y + viewport.height).toFixed(2);
  const startCoord = coords[0];
  const endCoord = coords[coords.length - 1];
  const areaPath = startCoord !== undefined && endCoord !== undefined
    ? `M${startCoord.x.toFixed(2)} ${baseline} ${coords.map((point) => `L${point.x.toFixed(2)} ${point.y.toFixed(2)}`).join(" ")} L${endCoord.x.toFixed(2)} ${baseline} Z`
    : "";
  return { linePath, areaPath };
}

function formatCurveReadout(value: number): string {
  const rounded = Math.round(value * 100) / 100;
  const normalized = Object.is(rounded, -0) ? 0 : rounded;
  return normalized.toFixed(2);
}

function formatSignedTension(tension: number): string {
  const rounded = Math.round(tension * 100) / 100;
  const normalized = Object.is(rounded, -0) ? 0 : rounded;
  return normalized > 0 ? `+${normalized.toFixed(2)}` : normalized.toFixed(2);
}

export function roundCurveValue(value: number) {
  return Math.round(value * CURVE_EDITOR.roundScale) / CURVE_EDITOR.roundScale;
}

export function normalizeSequenceCurve(curve: SequenceCurve): SequenceCurve {
  const points = curve.points
    .filter((point) => Number.isFinite(point.time) && Number.isFinite(point.value))
    .map((point) => ({ time: clamp(point.time, 0, 1), value: point.value }));
  if (points.length === 0) return { points: [{ time: 0, value: 0 }], tensions: [] };
  return normalizeCurve({ points, tensions: curve.tensions });
}
