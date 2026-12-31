import { createContext, useContext, useEffect, useRef, useState, type ComponentType } from "react";
import { AudioWaveform, Minus } from "lucide-react";
import { commands, errorMessage } from "../../../../api";
import { useAppStore } from "../../../../store";
import { THEME_METRICS } from "../../../../theme";
import type { AudioCurveSettings, GuiClip, SequenceCurve, SequenceCurveLibraryItem, SequenceCurvePoint, SequenceParamRange } from "../../../../types";
import { linearCurve } from "../../curveMath";
import { Button, Field, IconButton, NumberField, Section, Select, Toggle } from "../../../kit";

/** Sequence clip, full-sequence operator (null), or outside a song (undefined). */
export const AudioWindow = createContext<GuiClip | null | undefined>(undefined);

export function defaultAudioCurve(): AudioCurveSettings {
  return {
    low: 30, high: 120, attack: 0.01, release: 0.18, normalization: "song",
    gain: 1, floor: 0, offset: 0, invert: false, response: linearCurve([{ time: 0, value: 0 }, { time: 1, value: 1 }])
  };
}

type Settings = AudioCurveSettings;
type Point = SequenceCurvePoint;
type Keys = "low" | "high" | "attack" | "release" | "gain" | "floor" | "offset";
type Props = {
  name: string;
  settings: Settings;
  range: SequenceParamRange | null;
  commit: (settings: Settings) => Promise<void>;
  bake: (curve: SequenceCurve) => Promise<void>;
  hold: ((level: number) => Promise<void>) | null;
  responseEditor: ComponentType<{ name: string; curve: SequenceCurve; range: SequenceParamRange; commit: (curve: SequenceCurve) => Promise<void> }>;
  declarations?: SequenceCurveLibraryItem[];
  link?: (curve: SequenceCurveLibraryItem) => Promise<void>;
};

function Envelope({ points, start, duration, range }: { points: Point[]; start: number; duration: number; range: SequenceParamRange }) {
  const width = THEME_METRICS.curveEditorWidth;
  const height = THEME_METRICS.curveEditorHeight;
  const position = useAppStore((s) => s.snapshot?.audioTransport.positionSeconds ?? 0);
  const x = (position - start) / duration * width;
  const output = useRef<HTMLOutputElement>(null);
  const path = points.map((p, i) => (i === 0 ? "M" : "L") + String(p.time * width) + " " + String((1 - p.value) * height)).join("");
  return <div>
    <svg className="float-curve-graph" viewBox={["0", "0", width, height].join(" ")} role="img" aria-label="Audio envelope"
      onPointerLeave={() => { if (output.current) output.current.textContent = ""; }}
      onPointerMove={(event) => {
        const rect = event.currentTarget.getBoundingClientRect();
        const t = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
        const i = points.findIndex((p) => p.time >= t);
        const right = points[i];
        const left = points[i - 1];
        if (!output.current || !right) return;
        const level = !left || right.time === left.time ? right.value : left.value + (right.value - left.value) * (t - left.time) / (right.time - left.time);
        output.current.textContent = (start + t * duration).toFixed(3) + " s / " + (range.min + level * (range.max - range.min)).toFixed(3);
      }}>
      <path className="float-curve-grid-line" d={["M0", height / 2, "H", width, "M", width / 2, "0V", height].join(" ")} />
      <path className="float-curve-line" d={path} />
      {x >= 0 && x <= width && <line className="audio-curve-playhead" x1={x} x2={x} y1={0} y2={height} />}
    </svg>
    <div className="audio-curve-axis"><span>{range.min}</span><output ref={output} /><span>{range.max}</span></div>
  </div>;
}

export function AudioCurveEditor({ name, settings, range, commit, bake, hold, declarations = [], link, responseEditor: Response }: Props) {
  const clip = useContext(AudioWindow);
  const request = useAppStore((s) => s.guiRequest);
  const song = useAppStore((s) => s.guiDocument?.type === "sequence" ? s.guiDocument.document : null);
  const [draft, setDraft] = useState<Settings | null>(null);
  const [result, setResult] = useState<{ key: string; points: Point[]; error: string | null } | null>(null);
  const placement = clip?.placement.type === "timed" ? clip.placement : null;
  const start = placement?.startSeconds ?? 0;
  const duration = placement?.durationSeconds ?? song?.durationSeconds ?? 0;
  const id = clip?.id ?? null;
  const shown = draft ?? settings;
  const key = JSON.stringify([request, id, shown]);
  const available = song?.audio?.exists === true && clip !== undefined;
  const changingBand = shown.low !== settings.low || shown.high !== settings.high;

  useEffect(() => {
    if (!request || !available) return;
    let current = true;
    // Filter changes involve decoding the song. Coalesce them while scrubbing.
    const timer = window.setTimeout(() => {
      void commands.previewAudioCurve(request, shown, id).then(
        (points) => { if (current) setResult({ key, points, error: null }); },
        (error: unknown) => { if (current) setResult({ key, points: [], error: errorMessage(error) }); }
      );
    }, changingBand ? THEME_METRICS.bandDebounceMs : 0);
    return () => { current = false; window.clearTimeout(timer); };
  }, [request, available, id, key, shown, changingBand]);

  const error = !available ? "Choose an available song for this sequence." : result?.key === key ? result.error : null;
  const ready = available && result?.key === key && result.points.length > 0 && draft === null;
  const points = result?.points ?? [];
  const defaults = defaultAudioCurve();
  const number = (field: Keys, label: string, unit: string, step: number, scale = 1, min: number | undefined = 0, max?: number) =>
    <NumberField name={label} label={label} unit={unit} step={step} value={settings[field] * scale} defaultValue={defaults[field] * scale}
      {...(field === "offset" ? {} : { min })} {...(max === undefined ? {} : { max })}
      onDraft={(value) => { setDraft(value === null ? null : { ...settings, [field]: value / scale }); }}
      onCommit={(value) => void commit({ ...settings, [field]: value / scale })} />;
  return <div className="effect-param-group param-source-shell">
    <Field label={name} error={error}>
      <Select name={name + " curve"} value="audio" options={[
        { value: "custom", label: "Custom", disabled: !ready },
        { value: "audio", label: "Audio", icon: AudioWaveform },
        ...declarations.map((item, i) => ({ value: String(i), label: item.displayName }))
      ]} onChange={(value) => {
        if (value === "custom" && ready) void bake(linearCurve(points));
        const declaration = declarations[Number(value)];
        if (declaration) void link?.(declaration);
      }} />
      {hold && <IconButton icon={Minus} label="Hold one value" onClick={() => void hold(points[0]?.value ?? 0)} />}
    </Field>
    <div className="audio-envelope">
      <Envelope points={error === null ? points : []} start={start} duration={duration} range={range ?? { min: 0, max: 1 }} />
      {(error !== null || result?.key !== key) && <span className="audio-envelope-status">{error !== null ? "Audio unavailable" : "Analyzing..."}</span>}
    </div>
    <div className="audio-curve-pair">{number("low", "Low", "Hz", 1, 1, 0, settings.high - 0.01)}{number("high", "High", "Hz", 1, 1, settings.low + 0.01, 24000)}</div>
    <div className="audio-curve-pair">{number("attack", "Attack", "ms", 1, 1000)}{number("release", "Release", "ms", 1, 1000)}</div>
    <Field label="Normalize" tip="Clip scales each cut independently. Song keeps levels consistent across cuts.">
      <Select name="Normalize" value={settings.normalization} options={[{ value: "song", label: "Song" }, { value: "clip", label: "Clip" }, { value: "none", label: "None" }]}
        onChange={(normalization) => void commit({ ...settings, normalization })} />
    </Field>
    <Section title="Advanced" defaultOpen={false}>
      <div className="audio-curve-pair">{number("gain", "Gain", "x", 0.05)}{number("floor", "Floor", "%", 1, 100, 0, 99.99)}</div>
      <Field label="Timing" tip="Positive offsets delay the lights.">{number("offset", "Offset", "ms", 1, 1000)}</Field>
      <Field label="Invert"><Toggle name="Invert" checked={settings.invert} onChange={(invert) => void commit({ ...settings, invert })} /></Field>
      <Response name="Response" range={{ min: 0, max: 1 }} curve={settings.response} commit={(response) => commit({ ...settings, response })} />
    </Section>
    <Button disabled={!ready} tip={error ?? "Replace the audio settings with editable points"} onClick={() => void bake(linearCurve(points))}>Bake to Custom</Button>
  </div>;
}
