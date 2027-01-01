import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import { isSecondaryClick } from "../../platform";
import { matchesCommand } from "../../commandRegistry";
import { normalizeHexColor } from "../../color";
import { THEME_COLORS, THEME_METRICS } from "../../theme";
import type { SequenceGradientSpace, SequenceGradientStop } from "../../types";
import { ColorPicker } from "../ColorPicker";
import { Select } from "../kit";
import { ParamName } from "./ParamProblem";
import { roundCurveValue } from "./CurveEditor";
import { clamp } from "./shared";

const COLOR_MISMATCH_DISTANCE = 0.001;
const EMPTY_GRADIENT = THEME_COLORS.emptyGradient;
const DEFAULT_COLOR = THEME_COLORS.white;

export type EditedSequenceGradientStop = { time: number; value: string };

/** The gradient spaces, each with the CSS color space its editor strip approximates it in. */
export const GRADIENT_SPACES: { value: SequenceGradientSpace; label: string; css: string }[] = [
  { value: "linearRgb", label: "Linear RGB", css: "" },
  { value: "hsv", label: "HSV", css: "in hsl " },
  { value: "oklab", label: "Oklab", css: "in oklab " }
];

export function GradientEditor({
  name,
  space,
  points,
  commit,
  commitSpace,
  readOnly = false,
  showName = true,
  showSpace = true
}: {
  name: string;
  space: SequenceGradientSpace;
  points: EditedSequenceGradientStop[];
  commit: (points: EditedSequenceGradientStop[]) => Promise<void>;
  commitSpace: (space: SequenceGradientSpace) => Promise<void>;
  readOnly?: boolean;
  showName?: boolean;
  showSpace?: boolean;
}) {
  const { drafts, draftsRef, update, setPoint, deletePoint } = useStopDrafts({
    points, commit, readOnly
  });
  const [stopPickerRequest, setStopPickerRequest] = useState<{ index: number; key: number } | null>(null);
  const stopPickerRequestKey = useRef(0);
  const gradientRef = useRef<HTMLDivElement | null>(null);
  const draggingPoint = useRef<{ index: number; pointerId: number; startClientX: number; moved: boolean } | null>(null);
  const pointFromClientX = (clientX: number, color: string): EditedSequenceGradientStop => {
    const rect = gradientRef.current?.getBoundingClientRect();
    if (rect === undefined) return { time: 0, value: color };
    return {
      time: roundCurveValue(clamp((clientX - rect.left) / Math.max(1, rect.width), 0, 1)),
      value: color
    };
  };
  const endStopDrag = (pointerId: number, cancelled: boolean) => {
    const drag = draggingPoint.current;
    if (drag === null || drag.pointerId !== pointerId) return;
    draggingPoint.current = null;
    if (drag.moved) {
      update(draftsRef.current);
    } else if (!cancelled) {
      setStopPickerRequest((request) =>
        request?.index === drag.index
          ? null
          : { index: drag.index, key: ++stopPickerRequestKey.current }
      );
    }
  };
  const moveStopDrag = (pointerId: number, clientX: number) => {
    const drag = draggingPoint.current;
    if (drag === null || drag.pointerId !== pointerId) return;
    const point = draftsRef.current[drag.index];
    if (point === undefined) return;
    const moved = drag.moved || Math.abs(clientX - drag.startClientX) > THEME_METRICS.interactionDragThreshold;
    if (!moved) return;
    const nextIndex = setPoint(drag.index, pointFromClientX(clientX, point.value), false);
    draggingPoint.current = { ...drag, index: nextIndex, moved: true };
  };
  const startStopDrag = (index: number, pointerId: number, clientX: number) => {
    draggingPoint.current = { index, pointerId, startClientX: clientX, moved: false };
    const handlePointerMove = (event: globalThis.PointerEvent) => {
      moveStopDrag(event.pointerId, event.clientX);
    };
    const handlePointerUp = (event: globalThis.PointerEvent) => {
      cleanup();
      endStopDrag(event.pointerId, false);
    };
    const handlePointerCancel = (event: globalThis.PointerEvent) => {
      cleanup();
      endStopDrag(event.pointerId, true);
    };
    const cleanup = () => {
      window.removeEventListener("pointermove", handlePointerMove);
      window.removeEventListener("pointerup", handlePointerUp);
      window.removeEventListener("pointercancel", handlePointerCancel);
    };
    window.addEventListener("pointermove", handlePointerMove);
    window.addEventListener("pointerup", handlePointerUp);
    window.addEventListener("pointercancel", handlePointerCancel);
  };
  const gradient = gradientCss(drafts, space);
  return (
    <div className="effect-param-group color-curve-editor">
      {showName && <ParamName name={name} />}
      {showSpace && (
        <Select
          name={`${name} interpolation`}
          disabled={readOnly}
          value={space}
          options={GRADIENT_SPACES}
          onChange={(next) => {
            if (readOnly) return;
            void commitSpace(next);
          }}
        />
      )}
      <div
        ref={gradientRef}
        className="color-curve-gradient"
        style={{ background: gradient }}
        onPointerDown={(event) => {
          if (isSecondaryClick(event) || readOnly) return;
          if (event.target !== event.currentTarget) return;
          const previous = draftsRef.current[draftsRef.current.length - 1]?.value ?? DEFAULT_COLOR;
          update([...draftsRef.current, pointFromClientX(event.clientX, previous)]);
        }}
      >
        {!readOnly && drafts.map((point, index) => {
          return (
            <span
              key={index}
              className="color-curve-stop"
              draggable={false}
              style={{ left: `${point.time * 100}%` }}
              onContextMenu={(event) => {
                if (!event.currentTarget.contains(event.target as Node)) return;
                event.preventDefault();
                event.stopPropagation();
                deletePoint(index);
              }}
              onPointerDown={(event) => {
                if (!event.currentTarget.contains(event.target as Node)) return;
                if (event.button !== 0 || isSecondaryClick(event)) return;
                event.preventDefault();
                event.stopPropagation();
                startStopDrag(index, event.pointerId, event.clientX);
              }}
              onDragStart={(event) => {
                event.preventDefault();
              }}
              onKeyDown={(event) => {
                // Keys typed in the stop's color popover bubble here through the portal.
                if (event.currentTarget.contains(event.target as Node)) deleteStopOnKey(event, () => { deletePoint(index); });
              }}
            >
              <span className="color-curve-stop-line" />
              <ColorPicker
                className="color-curve-stop-color-picker"
                triggerClassName="color-curve-stop-color-trigger"
                openRequestKey={stopPickerRequest?.index === index ? stopPickerRequest.key : 0}
                onOpenChange={(open) => {
                  if (!open && stopPickerRequest?.index === index) setStopPickerRequest(null);
                }}
                value={normalizeHexColor(point.value) ?? points[index]?.value ?? DEFAULT_COLOR}
                label={`${name} stop ${index + 1} color`}
                commit={(value) => {
                  setPoint(index, { ...point, value }, true);
                  return Promise.resolve();
                }}
              />
            </span>
          );
        })}
      </div>
    </div>
  );
}

/**
 * The editable copy of a gradient's stops. Edits show at once and commit when
 * they change the value; a new value from the project replaces the copy unless it is the commit
 * still in flight.
 */
function useStopDrafts({ points, commit, readOnly }: {
  points: EditedSequenceGradientStop[];
  commit: (points: EditedSequenceGradientStop[]) => Promise<void>;
  readOnly: boolean;
}) {
  const [drafts, setDrafts] = useState(points);
  const draftsRef = useRef(points);
  const pointsSignature = JSON.stringify(points);
  const lastCommittedSignature = useRef(pointsSignature);
  const pendingSignature = useRef<string | null>(null);
  useEffect(() => {
    draftsRef.current = drafts;
  }, [drafts]);
  useEffect(() => {
    const draftSignature = JSON.stringify(draftsRef.current);
    if (pointsSignature === draftSignature) {
      pendingSignature.current = null;
      return;
    }
    if (pendingSignature.current === draftSignature) return;
    setDrafts(points);
    draftsRef.current = points;
    lastCommittedSignature.current = pointsSignature;
  }, [points, pointsSignature]);
  const show = (next: EditedSequenceGradientStop[]) => {
    setDrafts(next);
    draftsRef.current = next;
  };
  const update = (next: EditedSequenceGradientStop[]) => {
    if (readOnly) return;
    const normalized = next.map(normalizeGradientStop).filter((point): point is EditedSequenceGradientStop => point !== null);
    if (normalized.length === 0 || normalized.length !== next.length) return;
    const sorted = sortGradientStops(normalized);
    const signature = JSON.stringify(sorted);
    show(sorted);
    if (signature === lastCommittedSignature.current) return;
    lastCommittedSignature.current = signature;
    pendingSignature.current = signature;
    void commit(sorted).catch(() => {
      pendingSignature.current = null;
    });
  };
  const setPoint = (index: number, point: EditedSequenceGradientStop, commitChange: boolean) => {
    const next = sortGradientStops(draftsRef.current.map((item, itemIndex) => (itemIndex === index ? point : item)));
    const nextIndex = nearestColorPointIndex(next, point);
    show(next);
    if (commitChange) update(next);
    return nextIndex;
  };
  const deletePoint = (index: number) => {
    if (draftsRef.current.length <= 1) return;
    const next = draftsRef.current.filter((_, pointIndex) => pointIndex !== index);
    update(next);
  };
  return { drafts, draftsRef, update, setPoint, deletePoint };
}

function deleteStopOnKey(event: KeyboardEvent, onDelete: () => void) {
  if (!matchesCommand(event.nativeEvent, "edit.delete")) return;
  event.preventDefault();
  event.stopPropagation();
  onDelete();
}

function normalizeGradientStop(point: EditedSequenceGradientStop): EditedSequenceGradientStop | null {
  const value = normalizeHexColor(point.value);
  return Number.isFinite(point.time) && value !== null ? { ...point, value } : null;
}

export function sortGradientStops<T extends { time: number }>(points: T[]) {
  return [...points].sort((left, right) => left.time - right.time);
}

function nearestColorPointIndex(points: EditedSequenceGradientStop[], point: EditedSequenceGradientStop) {
  let bestIndex = 0;
  let bestDistance = Infinity;
  points.forEach((candidate, index) => {
    const distance = Math.abs(candidate.time - point.time) + (candidate.value === point.value ? 0 : COLOR_MISMATCH_DISTANCE);
    if (distance < bestDistance) {
      bestDistance = distance;
      bestIndex = index;
    }
  });
  return bestIndex;
}

function gradientCss(points: EditedSequenceGradientStop[], space: SequenceGradientSpace) {
  const stops = sortGradientStops(points)
    .flatMap((point) => {
      const color = normalizeHexColor(point.value);
      return color === null ? [] : [`${color} ${clamp(point.time, 0, 1) * 100}%`];
    });
  if (stops.length === 0) return EMPTY_GRADIENT;
  if (stops.length === 1) return stops[0]?.split(" ")[0] ?? EMPTY_GRADIENT;
  return `linear-gradient(${GRADIENT_SPACES.find((option) => option.value === space)?.css ?? ""}90deg, ${stops.join(", ")})`;
}

export function normalizeSequenceGradientStops(points: SequenceGradientStop[]): EditedSequenceGradientStop[] {
  const normalized = points
    .flatMap((point) => normalizeGradientStop(point) ?? [])
    .map((point) => ({ time: clamp(point.time, 0, 1), value: point.value }));
  return normalized.length > 0 ? normalized : [{ time: 0, value: DEFAULT_COLOR }];
}
