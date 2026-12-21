import type { SequenceCurvePoint, SequenceParamRange } from "../../../../types";

/** NumberField formats for display. Keep full precision when editing another point. */
export function toCurveAxis(points: SequenceCurvePoint[], range: SequenceParamRange | null) {
  if (range === null || range.min === range.max) return points;
  return points.map(({ time, value }) => ({
    time,
    value: value === 1 ? range.max : range.min + value * (range.max - range.min)
  }));
}

export function fromCurveAxis(points: SequenceCurvePoint[], range: SequenceParamRange | null) {
  if (range === null || range.min === range.max) return points;
  return points.map(({ time, value }) => ({ time, value: (value - range.min) / (range.max - range.min) }));
}

export type AudioPreview = { key: string; points: SequenceCurvePoint[]; error: string | null };

/** A draft can be previewed. Bake and Hold both require the current committed settings. */
export function audioPreview(result: AudioPreview | null, key: string, available: boolean, drafting: boolean) {
  const current = available && result?.key === key ? result : null;
  const points = current?.error === null ? current.points : [];
  return { points, level: drafting ? undefined : points[0]?.value };
}
