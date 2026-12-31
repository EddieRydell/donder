import {desktop} from "#host";
import { commands } from "../../../api";
import { useAppStore, runGuiEditCommand, runSnapshotCommand } from "../../../store";
import { put, site } from "../edits";
import { convertFileSrc } from "#host";
import type { EditorCommands } from "../../../shortcuts";
import { AudioLines, ChevronLeft, ChevronRight, Locate, LocateFixed, LocateOff, Magnet, Monitor, Music, Pause, Play, Repeat, Scissors, SkipBack, Square, Workflow } from "lucide-react";
import { toggleSliceTool, useSequenceTool } from "./sequenceTool";

import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";


import type { AppSnapshot, AudioTransportState, DerivedDataStatus, SequenceGuiDocument, SequenceFollowMode } from "../../../types";


import { clamp, formatSeconds, type AudioTransportViewSnapshot } from "../shared";
import { openLayerGraph } from "../documentUi";
import { Badge, IconButton, Tip } from "../../kit";
import { LiveOutputButton } from "../../LiveOutputButton";
import { SequencePlaybackSpeedControls, playbackSpeedRatio } from "./SequencePlaybackSpeedControls";
import { SequenceExportDialog } from "./SequenceExportDialog";

export function SequenceTransportControls({
  document,
  previewOpen
}: {
  document: SequenceGuiDocument;
  previewOpen: boolean;
}) {

  const transport = useAppStore((store) => store.snapshot?.audioTransport ?? null);
  const liveOutput = useAppStore((store) => store.snapshot?.liveOutput ?? null);
  const followMode = useAppStore((store) => store.snapshot?.settings.sequenceFollowMode ?? null);
  const snapping = useAppStore((store) => store.snapshot?.settings.sequenceSnap ?? null);
  const sliceTool = useSequenceTool((state) => state.tool === "slice");
  if (transport === null || liveOutput === null || followMode === null || snapping === null) return null;
  const unsupported = isSequenceTransportUnsupported(document, transport);
  const activePlayback = isActiveAudioPlayback(transport.state);
  const stepFrame = (direction: -1 | 1) => {
    stepSequenceFrame(document, transport.positionSeconds, transport.durationSeconds, direction);
  };
  return (
    <div className="sequence-toolbar" aria-label="Sequence transport">
      <IconButton icon={Play} label="Play" command="transport.togglePlayback" disabled={unsupported || activePlayback} onClick={() => void runSnapshotCommand(commands.audioPlay)} />
      <IconButton icon={Pause} label="Pause" disabled={unsupported || !activePlayback} onClick={() => void runSnapshotCommand(commands.audioPause)} />
      <IconButton icon={Square} label="Stop" command="transport.stop" disabled={unsupported} onClick={() => void runSnapshotCommand(commands.audioStop)} />
      <IconButton icon={Repeat} label="Loop" command="transport.toggleLooping" pressed={transport.looping} disabled={unsupported}
        onClick={() => void runSnapshotCommand(() => commands.audioSetLooping(!transport.looping))} />
      <IconButton icon={FOLLOW_MODES[followMode].Icon} label={FOLLOW_MODES[followMode].title} command="transport.cycleFollowMode" pressed={followMode !== "off"}
        onClick={() => { cycleSequenceFollowMode(); }} />
      <IconButton icon={SkipBack} label="Rewind to start" command="transport.rewind" disabled={unsupported} onClick={() => void runSnapshotCommand(commands.audioRewindToZero)} />
      <IconButton icon={ChevronLeft} label="Step backward" command="edit.moveLeft" disabled={unsupported} onClick={() => { stepFrame(-1); }} />
      <IconButton icon={ChevronRight} label="Step forward" command="edit.moveRight" disabled={unsupported} onClick={() => { stepFrame(1); }} />
      {desktop&&<LiveOutputButton liveOutput={liveOutput} />}
      <IconButton icon={Monitor} label="Preview" command="view.togglePreviewWindow" pressed={previewOpen} onClick={() => void runSnapshotCommand(() => commands.setPreviewWindowOpen(!previewOpen))} />
      <IconButton icon={Workflow} label="Layer graph" command="view.openLayerGraph" onClick={openLayerGraph} />
      <IconButton icon={Scissors} label="Slice clips" command="sequence.toggleSliceTool" pressed={sliceTool} onClick={toggleSliceTool} />
      <IconButton icon={Magnet} label={snapping ? "Snap: on, Alt bypasses" : "Snap: off, Alt snaps"} command="view.toggleSequenceSnap" pressed={snapping} onClick={() => { toggleSequenceSnap(); }} />
      <IconButton icon={Music} label="Choose audio" onClick={() => void chooseAudio(document)} />
      <DerivedDataBadge status={document.derivedData} />
      {transport.state === "error" && transport.lastError !== null && <Badge icon={AudioLines} tip={transport.lastError}>Audio failed</Badge>}
      <SequencePlaybackSpeedControls speed={transport.playbackSpeed} />
      <Tip label="Stop returns to Home. Click the ruler to move Home; drag in it to set a playback range.">
        <span className="sequence-time-readout">
          <SequenceTimeReadout transport={transport} durationSeconds={document.durationSeconds} />
          {liveOutput.state !== "disabled" ? ` | Live ${liveOutput.state} (${liveOutput.activeControllerCount} controllers)` : ""}
        </span>
      </Tip>
      <SequenceExportDialog />
    </div>
  );
}

const FOLLOW_MODES = {
  off: { next: "page", title: "Follow playhead: off", Icon: LocateOff },
  page: { next: "continuous", title: "Follow playhead: page", Icon: Locate },
  continuous: { next: "off", title: "Follow playhead: continuous", Icon: LocateFixed }
} as const satisfies Record<SequenceFollowMode, { next: SequenceFollowMode; title: string; Icon: typeof Locate }>;

function cycleSequenceFollowMode() {
  const settings = useAppStore.getState().snapshot?.settings;
  if (settings === undefined) return;
  void runSnapshotCommand(() => commands.updateAppSettings({ ...settings, sequenceFollowMode: FOLLOW_MODES[settings.sequenceFollowMode].next }));
}

function toggleSequenceSnap() {
  const settings = useAppStore.getState().snapshot?.settings;
  if (settings === undefined) return;
  void runSnapshotCommand(() => commands.updateAppSettings({ ...settings, sequenceSnap: !settings.sequenceSnap }));
}

/** Whether the audio and fonts the sequence's effects read are ready; until then audio is silent and text blank. */
function DerivedDataBadge({ status }: { status: DerivedDataStatus }) {
  switch (status.type) {
    case "unused":
    case "ready":
      return null;
    case "reading":
      return <Badge icon={AudioLines} tip="Analyzing audio and drawing fonts; effects read silence and blank text until then">Reading</Badge>;
    case "failed":
      return <Badge icon={AudioLines} tip={`${status.file} could not be read: ${status.reason}`}>Asset failed</Badge>;
  }
}

/** Chooses the sequence's audio, then fits the sequence to its length; undo reverts the resize. */
async function chooseAudio(document: SequenceGuiDocument) {

  const result = await runGuiEditCommand(commands.chooseSequenceAudio);
  if (result === null) return;
  const edited = result.change.type === "sequenceClips" ? result.change.document
    : result.change.type === "document" && result.change.document.type === "sequence" ? result.change.document.document : null;
  const audio = edited?.audio ?? null;
  if (audio === null) return;
  const durationSeconds = desktop
    ? (await commands.loadSequenceAudio({
        projectRevision: result.snapshot.projectRevision,
        path: document.sourceRef.path,
        objectKey: document.sourceRef.objectKey
      })).audioTransport.durationSeconds
    : await loadAudioDurationSeconds(audio.resolvedPath);
  if (durationSeconds === null || !Number.isFinite(durationSeconds) || durationSeconds <= 0 || Math.abs(durationSeconds - document.durationSeconds) < 0.01) return;
  await put(site(null, { type: "duration" }), { type: "seconds", seconds: durationSeconds });
}


function loadAudioDurationSeconds(path: string): Promise<number | null> {

  return new Promise((resolve) => {
    const audio = new Audio();
    audio.preload = "metadata";
    audio.onloadedmetadata = () => {
      resolve(Number.isFinite(audio.duration) && audio.duration > 0 ? audio.duration : null);
    };
    audio.onerror = () => {
      resolve(null);
    };
    audio.src = convertFileSrc(path);
  });
}

/** The transport snapshot is an anchor; the readout extrapolates it like the playhead. */
function SequenceTimeReadout({ transport, durationSeconds }: { transport: AppSnapshot["audioTransport"]; durationSeconds: number }) {
  const live = useSequenceTransport(transport);
  return <>{formatSeconds(live.positionSeconds)} / {formatSeconds(transport.durationSeconds || durationSeconds)} | Home {formatSeconds(transport.homeSeconds)}</>;
}

type SmoothClock = {
  nowMs: number;
  positionSeconds: number;
  targetSeconds: number;
  targetAtMs: number;
  sessionKey: string;
  rate: number;
  durationSeconds: number;
  playing: boolean;
};

/** Drift above this threshold snaps immediately (e.g. loop wrap); smaller jitter slews smoothly. */
const CLOCK_SNAP_THRESHOLD_SECONDS = 0.08;
/** Phase-lock time constant (seconds): removes 20 Hz poll jitter while staying tightly synced. */
const CLOCK_SLEW_TIME_CONSTANT_SECONDS = 0.25;

function transportSessionKey(transport: AudioTransportViewSnapshot, rate: number): string {
  return `${transport.state}|${rate}|${transport.homeSeconds}|${transport.audio?.resolvedPath ?? ""}`;
}

function advanceSmoothClock(clock: SmoothClock, nowMs: number): number {
  if (!clock.playing) return clock.positionSeconds;
  const dt = Math.max(0, Math.min(0.1, (nowMs - clock.nowMs) / 1000));
  if (dt === 0) return clock.positionSeconds;
  const nominalStep = dt * clock.rate;
  const nominal = clock.positionSeconds + nominalStep;
  const targetNow = clock.targetSeconds + Math.max(0, (nowMs - clock.targetAtMs) / 1000) * clock.rate;
  const error = targetNow - nominal;
  const alpha = 1 - Math.exp(-dt / CLOCK_SLEW_TIME_CONSTANT_SECONDS);
  // Keep forward motion strictly monotonic so audio-buffer and IPC jitter never step backward.
  const correction = clamp(error * alpha, -0.35 * nominalStep, 0.5 * nominalStep);
  clock.positionSeconds = clamp(nominal + correction, 0, clock.durationSeconds);
  clock.nowMs = nowMs;
  return clock.positionSeconds;
}

export function useSequenceTransport(transport: AppSnapshot["audioTransport"], playheadClockRef?: RefObject<(() => number) | null>): AudioTransportViewSnapshot {
  const clockRef = useRef<SmoothClock | null>(null);
  const [drawn, setDrawn] = useState<{ sessionKey: string; positionSeconds: number } | null>(null);
  const playing = isActiveAudioPlayback(transport.state);
  const rate = playbackSpeedRatio(transport.playbackSpeed);
  const sessionKey = transportSessionKey(transport, rate);

  useLayoutEffect(() => {
    const nowMs = performance.now();
    const prev = clockRef.current;
    const sameSession = playing && prev !== null && prev.playing && prev.sessionKey === sessionKey;
    if (sameSession) {
      const predicted = advanceSmoothClock(prev, nowMs);
      const drift = transport.positionSeconds - predicted;
      prev.durationSeconds = transport.durationSeconds;
      prev.targetSeconds = transport.positionSeconds;
      prev.targetAtMs = nowMs;
      if (Math.abs(drift) > CLOCK_SNAP_THRESHOLD_SECONDS * Math.max(1, rate)) {
        prev.positionSeconds = clamp(transport.positionSeconds, 0, transport.durationSeconds);
        prev.nowMs = nowMs;
      }
      return;
    }
    clockRef.current = {
      nowMs,
      positionSeconds: transport.positionSeconds,
      targetSeconds: transport.positionSeconds,
      targetAtMs: nowMs,
      sessionKey,
      rate,
      durationSeconds: transport.durationSeconds,
      playing
    };
  }, [playing, rate, sessionKey, transport]);

  // Keep one steady animation loop while playing; 50 ms backend polls only steer `targetSeconds`.
  useEffect(() => {
    if (!playing) return;
    let frame: number;
    const tick = () => {
      const current = clockRef.current;
      if (current !== null) {
        const positionSeconds = advanceSmoothClock(current, performance.now());
        setDrawn({ sessionKey: current.sessionKey, positionSeconds });
      }
      frame = window.requestAnimationFrame(tick);
    };
    frame = window.requestAnimationFrame(tick);
    return () => { window.cancelAnimationFrame(frame); };
  }, [playing]);

  useEffect(() => {
    if (playheadClockRef === undefined) return;
    playheadClockRef.current = () => {
      const current = clockRef.current;
      return current === null ? 0 : advanceSmoothClock(current, performance.now());
    };
    return () => {
      playheadClockRef.current = null;
    };
  }, [playheadClockRef]);

  // Apply a seek, pause, stop, or speed change immediately; stay on the smooth clock across steady 50 ms polls.
  return playing && drawn?.sessionKey === sessionKey ? { ...transport, positionSeconds: drawn.positionSeconds } : transport;
}

/** The transport's keyboard commands, which act while the sequence's audio is loaded. */
export function sequenceTransportCommands(document: SequenceGuiDocument) {
  const transport = () => useAppStore.getState().snapshot?.audioTransport;
  const enabled = () => {
    const current = transport();
    return current !== undefined && !isSequenceTransportUnsupported(document, current);
  };
  const step = (direction: -1 | 1) => () => {
    const current = transport();
    if (current !== undefined) stepSequenceFrame(document, current.positionSeconds, current.durationSeconds, direction);
  };
  // Alt+arrows seek to the nearest mark of any collection before or after the playhead.
  const jumpToMark = (direction: -1 | 1) => () => {
    const current = transport();
    if (current === undefined) return;
    const position = current.positionSeconds;
    const marks = document.markCollections.flatMap((collection) => collection.marksSeconds);
    // Within half a frame of the playhead counts as the current mark, so repeated presses move on.
    const halfFrame = 0.5 / Math.max(1, document.frameRate);
    const target = direction < 0
      ? Math.max(...marks.filter((mark) => mark < position - halfFrame))
      : Math.min(...marks.filter((mark) => mark > position + halfFrame));
    if (Number.isFinite(target)) void runSnapshotCommand(() => commands.audioSeek(target));
  };
  // I and O set the playback range's start or end at the playhead, keeping the other end.
  const setRangeEdge = (edge: "start" | "end") => () => {
    const current = transport();
    if (current === undefined) return;
    const position = current.positionSeconds;
    const startSeconds = edge === "start" ? position : current.range?.startSeconds ?? 0;
    const endSeconds = edge === "end" ? position : current.range?.endSeconds ?? current.durationSeconds;
    if (endSeconds > startSeconds) void runSnapshotCommand(() => commands.audioSetRange({ startSeconds, endSeconds }));
  };
  return {
    "transport.previousMark": { enabled, run: jumpToMark(-1) },
    "transport.nextMark": { enabled, run: jumpToMark(1) },
    "transport.setRangeIn": { enabled, run: setRangeEdge("start") },
    "transport.setRangeOut": { enabled, run: setRangeEdge("end") },
    "transport.togglePlayback": { enabled, run: ({ repeat }) => {
      if (repeat) return;
      void runSnapshotCommand(isActiveAudioPlayback(transport()?.state ?? "unloaded") ? commands.audioStop : commands.audioPlay);
    } },
    "transport.stop": { enabled, run: () => { void runSnapshotCommand(commands.audioStop); } },
    "transport.toggleLooping": { enabled, run: () => { void runSnapshotCommand(() => commands.audioSetLooping(!(transport()?.looping ?? false))); } },
    "transport.cycleFollowMode": { enabled, run: () => { cycleSequenceFollowMode(); } },
    "transport.rewind": { enabled, run: () => { void runSnapshotCommand(commands.audioRewindToZero); } },
    "edit.moveLeft": { enabled, run: step(-1) },
    "edit.moveRight": { enabled, run: step(1) }
  } satisfies EditorCommands;
}

function isSequenceTransportUnsupported(
  document: SequenceGuiDocument,
  transport: AppSnapshot["audioTransport"]
) {
  return document.durationSeconds <= 0 || transport.state === "unloaded" || transport.state === "error";
}

function isActiveAudioPlayback(state: AudioTransportState) {
  return state === "playing";
}

function stepSequenceFrame(document: SequenceGuiDocument, positionSeconds: number, transportDurationSeconds: number, direction: -1 | 1) {

  const frameSeconds = 1 / Math.max(1, document.frameRate);
  const nextPositionSeconds = clamp(positionSeconds + direction * frameSeconds, 0, transportDurationSeconds || document.durationSeconds);
  void runSnapshotCommand(() => commands.audioSeek(nextPositionSeconds));
}
