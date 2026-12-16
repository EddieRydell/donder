import { Channel } from "@tauri-apps/api/core";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import { commands, errorMessage } from "../../../api";
import { PREVIEW_APPEARANCE } from "../../../previewAppearance";
import { useAppStore } from "../../../store";
import type { ExportProgress, GuiDocumentRequest, SequenceExportOptions } from "../../../types";
import { Button, Dialog, Field, NumberField, Select, Toggle, type SelectOption } from "../../kit";
import { useDocumentUi } from "../documentUi";

/** Common FPP frame steps, offered beside the step closest to the authored rate. */
const FSEQ_PRESET_STEPS = [10, 20, 25, 50];
const FSEQ_MAX_STEP = 255;
const MILLIS_PER_SECOND = 1000;
const CUSTOM_STEP = "custom";
/** Video frame rates offered: 30 for small files, 60 for fast effects. */
const DEFAULT_VIDEO_FRAME_RATE = 30;
const VIDEO_FRAME_RATE_OPTIONS: SelectOption<string>[] = [DEFAULT_VIDEO_FRAME_RATE, 60, 100]
  .map((rate) => ({ value: String(rate), label: `${rate} fps` }));

export function SequenceExportDialog() {
  const request = useAppStore((state) => state.guiRequest);
  const revision = useAppStore((state) => state.guiDocumentRevision);
  const editing = useAppStore((state) => state.guiEditPending);
  const [origin, setOrigin] = useState<GuiDocumentRequest | null>(null);
  const [options, setOptions] = useState<SequenceExportOptions | null>(null);
  const [selected, setSelected] = useState<number[]>([]);
  const [stepMillis, setStepMillis] = useState(0);
  const [customStep, setCustomStep] = useState(false);
  const [pending, setPending] = useState<"options" | "dondershow" | "fseq" | "mp4" | "png" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState<string | null>(null);
  const [progress, setProgress] = useState<ExportProgress | null>(null);
  const [videoFrameRate, setVideoFrameRate] = useState(DEFAULT_VIDEO_FRAME_RATE);
  const [at, setAt] = useState(0);
  const [range, setRange] = useState(false);
  const [start, setStart] = useState(0);
  const [end, setEnd] = useState(0);
  const [duration, setDuration] = useState(0);
  const stale = origin !== null && origin !== request;
  const ports = options?.ports ?? [];
  const stepOptions: SelectOption<string>[] = options === null ? [] : [
    ...[...new Set([options.fseqStepMillis, ...FSEQ_PRESET_STEPS])].map((step) => ({
      value: String(step),
      label: `${step} ms · ${Math.round(MILLIS_PER_SECOND / step)} fps${step === options.fseqStepMillis ? " (sequence)" : ""}`
    })),
    { value: CUSTOM_STEP, label: "Custom" }
  ];
  const stepValid = Number.isInteger(stepMillis) && stepMillis >= 1 && stepMillis <= FSEQ_MAX_STEP;
  const fseqSelected = selected.filter((index) => (ports.find((port) => port.index === index)?.fseqChannel ?? null) !== null);
  const begin = async () => {
    if (pending !== null || request === null || editing || request.projectRevision !== revision) return;
    const { guiDocument, snapshot } = useAppStore.getState();
    if (guiDocument?.type !== "sequence" || snapshot === null) return;
    const transport = snapshot.audioTransport;
    const length = guiDocument.document.durationSeconds;
    setDuration(length);
    setAt(transport.positionSeconds);
    setRange(transport.range !== null);
    setStart(transport.range?.startSeconds ?? 0);
    setEnd(transport.range?.endSeconds ?? length);
    setOrigin(request); setOptions(null); setSelected([]); setCustomStep(false); setError(null); setSaved(null); setPending("options");
    try {
      const result = await commands.sequenceExportOptions(request);
      setOptions(result);
      setSelected(result.ports.map((port) => port.index));
      setStepMillis(result.fseqStepMillis);
    } catch (error: unknown) { setError(errorMessage(error)); }
    finally { setPending(null); }
  };
  // File > Export opens the dialog for the open sequence.
  const openExport = useEffectEvent(() => { void begin(); });
  const requests = useDocumentUi((ui) => ui.exportRequests);
  const answered = useRef(requests);
  useEffect(() => {
    if (requests === answered.current) return;
    answered.current = requests;
    openExport();
  }, [requests]);
  const save = async (format: "dondershow" | "fseq" | "mp4" | "png") => {
    if (origin === null || stale) return;
    setPending(format); setError(null); setSaved(null);
    try {
      setSaved(format === "fseq"
        ? await commands.exportFseqFile(origin, fseqSelected, stepMillis, progressChannel())
        : format === "mp4" || format === "png"
          ? await commands.exportPreviewFile(origin, PREVIEW_APPEARANCE, format === "png"
            ? { type: "frame", atSeconds: at }
            : { type: "video", framesPerSecond: videoFrameRate, range: range ? { startSeconds: start, endSeconds: end } : null }, progressChannel())
          : await commands.exportShowFile(origin, selected));
    } catch (error: unknown) { setError(errorMessage(error)); }
    finally { setPending(null); setProgress(null); }
  };
  const progressChannel = () => {
    const channel = new Channel<ExportProgress>();
    channel.onmessage = setProgress;
    return channel;
  };
  const time = (name: string, value: number, commit: (value: number) => void) =>
    <NumberField name={name} min={0} max={duration} step={0.01} unit="s" disabled={locked} value={value} onCommit={(seconds) => { setSaved(null); commit(seconds); }} />;
  const busy = pending !== null;
  const locked = busy || stale;
  const problem = stale ? "Project changed; reopen export" : error ?? (options !== null && ports.length === 0 ? "No outputs in the project" : null);
  return <>
    <Dialog
      open={origin !== null}
      onOpenChange={(open) => { if (!open && !busy) setOrigin(null); }}
      title="Export"
      size="md"
      actions={<>
        <Button disabled={locked || options === null || (range && (start >= end || end > duration))} tip="The Preview with the song, ready to share" onClick={() => { void save("mp4"); }}>{pending === "mp4" ? "Exporting…" : "Save .mp4"}</Button>
        <Button disabled={locked || fseqSelected.length === 0 || !stepValid} tip="The outputs in FSEQ, each at its FSEQ channel, for FPP and other players" onClick={() => { void save("fseq"); }}>{pending === "fseq" ? "Exporting…" : "Save .fseq"}</Button>
        <Button variant="primary" disabled={locked || selected.length === 0} tip="The show a Donder controller plays, outputs in order. The project's controllers receive it on Play" onClick={() => { void save("dondershow"); }}>{pending === "dondershow" ? "Preparing…" : "Save .dondershow"}</Button>
      </>}
    >
      {pending === "options" && <p role="status">Loading…</p>}
      {options !== null && ports.length > 0 && <div className="sequence-export-ports">
        {ports.map((port) => {
          const position = selected.indexOf(port.index);
          const fseq = port.fseqChannel === null ? "not in FSEQ" : `FSEQ ch ${port.fseqChannel}–${port.fseqChannel + port.channels - 1}`;
          return <Toggle
            key={port.index}
            name={port.label}
            label={`${port.label} · ${port.channels} ch${position === -1 ? "" : ` · #${position + 1}`} · ${fseq}`}
            checked={position !== -1}
            disabled={locked}
            onChange={(checked) => { setSaved(null); setSelected(checked ? [...selected, port.index] : selected.filter((index) => index !== port.index)); }}
          />;
        })}
      </div>}
      {options !== null && <Field label="FSEQ step" tip="Time between FSEQ frames">
        <Select
          name="FSEQ frame step"
          disabled={locked}
          value={customStep ? CUSTOM_STEP : String(stepMillis)}
          options={stepOptions}
          onChange={(value) => {
            setSaved(null);
            if (value === CUSTOM_STEP) { setCustomStep(true); return; }
            setCustomStep(false); setStepMillis(Number(value));
          }}
        />
        {customStep && <NumberField name="Custom FSEQ frame step" integer min={1} max={FSEQ_MAX_STEP} step={1} defaultValue={options.fseqStepMillis} unit="ms" disabled={locked} value={stepMillis} onCommit={(value) => { setSaved(null); setStepMillis(value); }} />}
      </Field>}
      {options !== null && stepValid && stepMillis > options.fseqSmoothStepMillis && <p role="status" className="kit-status-warning">
        Steps over {options.fseqSmoothStepMillis} ms play less smoothly than live output, and dithered routes flicker.
      </p>}
      {options !== null && <Field label="Video">
        <Select name="Video frame rate" disabled={locked} value={String(videoFrameRate)} options={VIDEO_FRAME_RATE_OPTIONS} onChange={(value) => { setSaved(null); setVideoFrameRate(Number(value)); }} />
      </Field>}
      {options !== null && <>
        <Field label="Video range">
          <Toggle name="Limit video range" label="Limit to a time range" checked={range} disabled={locked} onChange={(checked) => { setSaved(null); setRange(checked); }} />
        </Field>
        {range && <>
          <Field label="From">{time("Video start", start, setStart)}</Field>
          <Field label="To">{time("Video end", end, setEnd)}</Field>
          {start >= end && <p role="alert" className="kit-status-error">Choose an end after the start.</p>}
        </>}
        <Field label="Still frame">
          {time("Frame time", at, setAt)}
          <Button disabled={locked || at >= duration} tip="Save the Preview at this time" onClick={() => { void save("png"); }}>{pending === "png" ? "Saving…" : "Save .png"}</Button>
        </Field>
      </>}
      {progress !== null && <div className="sequence-export-progress">
        <span id="sequence-export-progress-label">{progressLabel(progress)}</span>
        <progress aria-labelledby="sequence-export-progress-label" value={progress.stage === "rendering" ? progress.completed : undefined} max={progress.stage === "rendering" ? Math.max(1, progress.total) : undefined} />
      </div>}
      {problem !== null && <div className="kit-status-error" role="alert">{problem}</div>}
      {saved !== null && <p role="status">Saved {saved}</p>}
    </Dialog>
  </>;
}

function progressLabel(progress: ExportProgress): string {
  switch (progress.stage) {
    case "preparing": return "Preparing show…";
    case "preparingAudio": return "Preparing song…";
    case "rendering": return `Rendering ${Math.round(100 * progress.completed / Math.max(1, progress.total))}%`;
    case "saving": return "Saving…";
  }
}
