import { create } from "zustand";
import { commands, errorMessage } from "./api";
import { editTarget } from "./platform";
import { PerformKeys } from "./performKeys";
import { runSnapshotCommand, useAppStore } from "./store";

type Performance = Awaited<ReturnType<typeof commands.performSnapshot>>;
export const usePerformStore = create<{ perform: Performance | null }>(() => ({ perform: null }));

export function isPerforming(): boolean {
  return (usePerformStore.getState().perform?.session ?? null) !== null;
}

function report(error: unknown) {
  useAppStore.getState().reportFailure("command", errorMessage(error));
}

// Refresh only the performance status while the clock runs. Older status
// reads must not resurrect a session that has just been stopped.
let revision = 0;
let reading = false;
export function refreshPerform() {
  const current = ++revision;
  reading = true;
  void commands.performSnapshot().then((perform) => {
    if (current === revision) usePerformStore.setState({ perform });
  }).catch((error: unknown) => {
    if (current === revision) report(error);
  }).finally(() => { if (current === revision) reading = false; });
}

// The input editor can learn keys that are already bound in a running console.
let learning: { key: (event: KeyboardEvent) => void; cancel: () => void } | null = null;
export function listenForKey(key: (event: KeyboardEvent) => void, cancel: () => void) {
  learning = { key, cancel };
  return () => { if (learning?.key === key) learning = null; };
}

export function startPerforming(index: number) {
  void runSnapshotCommand(() => commands.startPerforming(index)).then(() => {
    learning?.cancel();
    refreshPerform();
  }).catch(() => undefined);
}

export function stopPerforming() {
  void runSnapshotCommand(() => commands.stopPerforming()).then(refreshPerform).catch(() => undefined);
}

export function installPerformKeys() {
  const keys = new PerformKeys(commands, report);
  const down = (event: KeyboardEvent) => {
    learning?.key(event);
    if (event.defaultPrevented) return;
    const session = usePerformStore.getState().perform?.session ?? null;
    if (session === null || event.isComposing || editTarget(event.target) !== "app" || !session.keys.includes(event.code)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    if (!event.repeat) keys.press(session.generation, event.code);
  };
  const up = (event: KeyboardEvent) => {
    if (!keys.release(event.code)) return;
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  const blur = () => {
    keys.blur(usePerformStore.getState().perform?.session?.generation);
  };
  window.addEventListener("keydown", down, true);
  window.addEventListener("keyup", up, true);
  window.addEventListener("blur", blur);
  const timer = window.setInterval(() => {
    if (isPerforming() && !reading) refreshPerform();
  }, 100);
  return () => {
    window.removeEventListener("keydown", down, true);
    window.removeEventListener("keyup", up, true);
    window.removeEventListener("blur", blur);
    window.clearInterval(timer);
    blur();
    revision++;
    reading = false;
  };
}
