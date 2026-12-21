import { useCallback } from "react";
import { commands, errorMessage } from "./api";
import { useAppStore } from "./store";
import { THEME_METRICS } from "./theme";
import type { GuiObjectRef, PersistedSequenceViewportState, PersistedGraphViewState, PersistedSpatialViewState, RestoreState, ViewStateChange } from "./types";
import { objectViewKey } from "./workspace/guiIdentity";

type Save = () => Promise<unknown>;
const queued = new Map<string, { timer: number; run: Save }>();
const active = new Set<Promise<void>>();

function send(key: string): Promise<void> {
  const task = queued.get(key);
  if (task === undefined) return Promise.resolve();
  queued.delete(key);
  window.clearTimeout(task.timer);
  const done = Promise.resolve().then(task.run).then(() => {}).finally(() => { active.delete(done); });
  active.add(done);
  return done;
}
function report(error: unknown) {
  useAppStore.getState().reportFailure("command", errorMessage(error));
}

export function scheduleViewStateSave(key: string, run: Save, immediate = false): void {
  const prior = queued.get(key);
  if (prior !== undefined) window.clearTimeout(prior.timer);
  const epoch = useAppStore.getState().snapshot?.projectEpoch;
  const save = async () => {
    if (epoch === useAppStore.getState().snapshot?.projectEpoch) await run();
  };
  const fire = () => { void send(key).catch(report); };
  queued.set(key, { timer: window.setTimeout(fire, THEME_METRICS.workspaceLayoutSaveDelay), run: save });
  if (immediate) fire();
}

export async function flushViewState(): Promise<void> {
  await Promise.all([...active, ...[...queued.keys()].map(send)]);
}

function commit(key: string, change: ViewStateChange, update: (state: RestoreState) => RestoreState) {
  const state = useAppStore.getState().restoreState;
  if (state !== null) useAppStore.setState({ restoreState: update(state) });
  scheduleViewStateSave(key, async () => {
    const snapshot = await commands.saveViewState(change);
    useAppStore.getState().setSnapshot(snapshot);
  });
}

type Views = {
  spatial: PersistedSpatialViewState;
  graph: PersistedGraphViewState;
  sequenceViewport: PersistedSequenceViewportState;
};

export function useObjectViewState<K extends keyof Views>(kind: K, source: GuiObjectRef): readonly [Views[K] | undefined, (state: Views[K]) => void] {
  const { path, objectKey } = source;
  const key = objectViewKey(source);
  const map = kind === "spatial" ? "spatialViews" : kind === "graph" ? "graphViews" : "sequenceViewports";
  const current = useAppStore((s) => s.restoreState?.[map][key]) as Views[K] | undefined;
  const save = useCallback((state: Views[K]) => {
    const address = { path, objectKey };
    const change = { type: kind, source: address, state } as ViewStateChange;
    commit(JSON.stringify([kind, key]), change, (views) => ({ ...views, [map]: { ...views[map], [key]: state } }));
  }, [kind, path, objectKey, key, map]);
  return [current, save];
}

export function useProjectSection(section: string, initial: boolean) {
  const open = useAppStore((s) => s.restoreState?.projectSections[section] ?? initial);
  const save = useCallback((value: boolean) => {
    commit(JSON.stringify(["section", section]), { type: "projectSection", section, open: value }, (state) => ({
      ...state, projectSections: { ...state.projectSections, [section]: value }
    }));
  }, [section]);
  return [open, save] as const;
}

const empty: number[][] = [];
export function useCollapsedGroupPaths() {
  const current = useAppStore((s) => s.restoreState?.collapsedGroupPaths ?? empty);
  const save = useCallback((paths: number[][]) => {
    commit("collapsedGroups", { type: "collapsedGroupPaths", paths }, (state) => ({ ...state, collapsedGroupPaths: paths }));
  }, []);
  return [current, save] as const;
}
