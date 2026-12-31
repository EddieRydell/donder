import type { AudioTransportSnapshot, SequenceGuiDocument } from "../generated/bindings";
import type { Commands } from "./contract";

export function convertFileSrc(path: string) {
  if (!path.startsWith("blob:")) throw Error("Choose the audio file in this tab first.");
  return path;
}

export function browserAudio(
  publish: (transport: AudioTransportSnapshot) => void,
  getSnapshot: Commands["getSnapshot"]
) {
  const player = new Audio();
  let frame = 0;
  let then = 0;
  let transport: AudioTransportSnapshot = {
    state: "unloaded",
    audio: null,
    generation: 0,
    positionSeconds: 0,
    homeSeconds: 0,
    durationSeconds: 0,
    playbackSpeed: { showMicrosPerSecond: 1000000, frameTiming: "scaled" },
    range: null,
    looping: false,
    lastError: null
  };
  function update(changes: Partial<AudioTransportSnapshot>) {
    transport = { ...transport, ...changes, generation: transport.generation + 1 };
    publish(transport);
  }
  function seek(positionSeconds: number) {
    if (transport.audio?.exists === true) player.currentTime = positionSeconds;
    then = performance.now();
    update({ positionSeconds });
  }
  function halt() {
    cancelAnimationFrame(frame);
    player.pause();
  }
  function tick(now: number) {
    const end = transport.range?.endSeconds ?? transport.durationSeconds;
    const positionSeconds =
      transport.audio?.exists === true && !player.ended
        ? player.currentTime
        : transport.positionSeconds + (Math.max(0, now - then) * player.playbackRate) / 1000;
    then = now;
    if (positionSeconds >= end) {
      if (!transport.looping) {
        halt();
        update({ state: "ended", positionSeconds: end });
        return;
      }
      seek(transport.range?.startSeconds ?? 0);
      if (transport.audio?.exists === true) void player.play().catch(fail);
    } else update({ positionSeconds });
    frame = requestAnimationFrame(tick);
  }
  function fail(error: unknown) {
    halt();
    update({ state: "error", lastError: error instanceof Error ? error.message : String(error) });
  }
  function load(doc: SequenceGuiDocument | null) {
    halt();
    player.removeAttribute("src");
    if (doc?.audio?.exists === true) player.src = doc.audio.resolvedPath;
    player.load();
    player.playbackRate = transport.playbackSpeed.showMicrosPerSecond / 1000000;
    update({
      state: doc === null ? "unloaded" : "stopped",
      audio: doc?.audio ?? null,
      positionSeconds: 0,
      homeSeconds: 0,
      durationSeconds: doc?.durationSeconds ?? 0,
      range: null,
      lastError: null
    });
    return getSnapshot();
  }
  const commands = {
    unloadAudio: () => load(null),
    audioPlay: async () => {
      halt();
      const start = transport.range?.startSeconds ?? 0;
      if (
        transport.positionSeconds < start ||
        transport.positionSeconds >= (transport.range?.endSeconds ?? transport.durationSeconds)
      )
        seek(start);
      if (transport.audio?.exists === true) await player.play();
      then = performance.now();
      update({ state: "playing" });
      frame = requestAnimationFrame(tick);
      return getSnapshot();
    },
    audioPause: () => {
      halt();
      update({ state: "paused" });
      return getSnapshot();
    },
    audioStop: () => {
      halt();
      seek(transport.homeSeconds);
      update({ state: "stopped" });
      return getSnapshot();
    },
    audioRewindToZero: () => {
      seek(0);
      update({ homeSeconds: 0, range: null });
      return getSnapshot();
    },
    audioSetPlaybackSpeed: (speed) => {
      player.playbackRate = speed.showMicrosPerSecond / 1000000;
      update({ playbackSpeed: speed });
      return getSnapshot();
    },
    audioSeek: (seconds) => {
      seek(seconds);
      update({ homeSeconds: seconds });
      return getSnapshot();
    },
    audioSetRange: (range) => {
      if (range !== null) seek(range.startSeconds);
      update({ range });
      return getSnapshot();
    },
    audioSetLooping: (looping) => {
      update({ looping });
      return getSnapshot();
    }
  } satisfies Partial<Commands>;
  return { load, commands, current: () => transport };
}
