import { desktop, exportChannel } from "#host";
import { Cable, CircuitBoard, Film, Image } from "lucide-react";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import { commands, errorMessage } from "../../../api";
import { previewAppearance } from "../../../previewAppearance";
import { useAppStore } from "../../../store";
import type { ExportProgress, GuiDocumentRequest, SequenceExportOptions } from "../../../types";
import { Button, Dialog, Field, NumberField, Select, Tabs, Toggle, type SelectOption, type TabOption } from "../../kit";
import { useDocumentUi } from "../documentUi";

type ExportFormat = "dondershow" | "fseq" | "mp4" | "png";

const EXPORT_TABS: readonly TabOption<ExportFormat>[] = [
  { value: "dondershow", label: "Donder Show", icon: CircuitBoard },
  { value: "fseq", label: "FSEQ", icon: Cable },
  ...(desktop ? [{ value: "mp4" as const, label: "Video", icon: Film }] : []),
  { value: "png", label: "Still Frame", icon: Image }
];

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
  const [format, setFormat] = useState<ExportFormat>("dondershow");
  const [options, setOptions] = useState<SequenceExportOptions | null>(null);
  const [selected, setSelected] = useState<number[]>([]);
  const [stepMillis, setStepMillis] = useState(0);
  const [customStep, setCustomStep] = useState(false);
  const [pending, setPending] = useState<"options" | ExportFormat | null>(null);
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
    } catch (caught: unknown) { setError(errorMessage(caught)); }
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

  const progressChannel = () => exportChannel(setProgress);
  const save = async (chosen: ExportFormat) => {
    if (origin === null || stale) return;
    setPending(chosen); setError(null); setSaved(null);
    try {
      setSaved(chosen === "fseq"
        ? await commands.exportFseqFile(origin, fseqSelected, stepMillis, progressChannel())
        : chosen === "mp4" || chosen === "png"
          ? await commands.exportPreviewFile(origin, previewAppearance(useAppStore.getState().snapshot?.settings), chosen === "png"
            ? { type: "frame", atSeconds: at }
            : { type: "video", framesPerSecond: videoFrameRate, range: range ? { startSeconds: start, endSeconds: end } : null }, progressChannel())
          : await commands.exportShowFile(origin, selected));
    } catch (caught: unknown) { setError(errorMessage(caught)); }
    finally { setPending(null); setProgress(null); }
  };

  const time = (name: string, value: number, commit: (value: number) => void) =>
    <NumberField name={name} min={0} max={duration} step={0.01} unit="s" disabled={locked} value={value} onCommit={(seconds) => { setSaved(null); commit(seconds); }} />;
  const busy = pending !== null;
  const locked = busy || stale;
  const needsPorts = format === "dondershow" || format === "fseq";
  const problem = stale
    ? "Project changed; reopen export"
    : error ?? (needsPorts && options !== null && ports.length === 0 ? "No outputs in the project" : null);

  const action = (() => {
    switch (format) {
      case "dondershow":
        return <Button variant="primary" disabled={locked || selected.length === 0} tip="The show a Donder controller plays, outputs in order" onClick={() => { void save("dondershow"); }}>
          {pending === "dondershow" ? "Preparing…" : "Save .dondershow"}
        </Button>;
      case "fseq":
        return <Button variant="primary" disabled={locked || fseqSelected.length === 0 || !stepValid} tip="Outputs in FSEQ for FPP and other players" onClick={() => { void save("fseq"); }}>
          {pending === "fseq" ? "Exporting…" : "Save .fseq"}
        </Button>;
      case "mp4":
        return <Button variant="primary" disabled={locked || options === null || (range && (start >= end || end > duration))} tip="Preview video with audio" onClick={() => { void save("mp4"); }}>
          {pending === "mp4" ? "Exporting…" : "Save .mp4"}
        </Button>;
      case "png":
        return <Button variant="primary" disabled={locked || options === null || at >= duration} tip="Save the Preview at this time" onClick={() => { void save("png"); }}>
          {pending === "png" ? "Saving…" : "Save .png"}
        </Button>;
    }
  })();

  const portChecklist = options !== null && ports.length > 0 && <div className="sequence-export-ports">
    {ports.map((port) => {
      const position = selected.indexOf(port.index);
      const fseq = port.fseqChannel === null ? "not in FSEQ" : `FSEQ ch ${port.fseqChannel}–${port.fseqChannel + port.channels - 1}`;
      return <Toggle
        key={port.index}
        name={port.label}
        label={`${port.label} · ${port.channels} ch${position === -1 ? "" : ` · #${position + 1}`}${format === "fseq" ? ` · ${fseq}` : ""}`}
        checked={position !== -1}
        disabled={locked}
        onChange={(checked) => { setSaved(null); setSelected(checked ? [...selected, port.index] : selected.filter((index) => index !== port.index)); }}
      />;
    })}
  </div>;

  return <Dialog
    open={origin !== null}
    onOpenChange={(open) => { if (!open && !busy) setOrigin(null); }}
    title="Export"
    header={<Tabs name="Export format" value={format} options={EXPORT_TABS} onChange={(next) => { if (!busy) { setFormat(next); setSaved(null); setError(null); } }} />}
    size="md"
    actions={action}
  >
    {pending === "options" && <p role="status">Loading…</p>}
    {format === "dondershow" && portChecklist}
    {format === "fseq" && <>
      {portChecklist}
      {options !== null && <Field label="Frame step" tip="Time between FSEQ frames">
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
    </>}
    {format === "mp4" && options !== null && <>
      <Field label="Frame rate">
        <Select name="Video frame rate" disabled={locked} value={String(videoFrameRate)} options={VIDEO_FRAME_RATE_OPTIONS} onChange={(value) => { setSaved(null); setVideoFrameRate(Number(value)); }} />
      </Field>
      <Field label="Range">
        <Toggle name="Limit video range" label="Limit to a time range" checked={range} disabled={locked} onChange={(checked) => { setSaved(null); setRange(checked); }} />
      </Field>
      {range && <>
        <Field label="From">{time("Video start", start, setStart)}</Field>
        <Field label="To">{time("Video end", end, setEnd)}</Field>
        {start >= end && <p role="alert" className="kit-status-error">Choose an end after the start.</p>}
      </>}
    </>}
    {format === "png" && options !== null && <Field label="Frame time">
      {time("Frame time", at, setAt)}
    </Field>}
    {progress !== null && <div className="sequence-export-progress">
      <span id="sequence-export-progress-label">{progressLabel(progress)}</span>
      <progress aria-labelledby="sequence-export-progress-label" value={progress.stage === "rendering" ? progress.completed : undefined} max={progress.stage === "rendering" ? Math.max(1, progress.total) : undefined} />
    </div>}
    {problem !== null && <div className="kit-status-error" role="alert">{problem}</div>}
    {saved !== null && <p role="status">Saved {saved}</p>}
  </Dialog>;
}

function progressLabel(progress: ExportProgress): string {
  switch (progress.stage) {
    case "preparing": return "Preparing show…";
    case "preparingAudio": return "Preparing song…";
    case "rendering": return `Rendering ${Math.round(100 * progress.completed / Math.max(1, progress.total))}%`;
    case "saving": return "Saving…";
  }
}
