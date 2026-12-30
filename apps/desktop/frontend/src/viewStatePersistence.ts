import { useCallback } from "react";
import { commands, errorMessage } from "./api";
import type { GuiObjectRef, PersistedGraphViewState, PersistedSequenceViewportState, PersistedSpatialViewState, ProjectRestoreState, ViewStateUpdate } from "./types";
import { objectViewKey } from "./workspace/guiIdentity";
import { useAppStore } from "./store";
import { THEME_METRICS } from "./theme";

const pending = new Map<string, () => Promise<unknown>>();
let timer: number | undefined;
let saving: Promise<unknown> = Promise.resolve();

/** Save view state under `key` soon, or at once; a failed save shows in the status bar until a save succeeds. */
export function scheduleViewStateSave(key: string, save: () => Promise<unknown>, immediate = false) {
  pending.set(key, save);
  window.clearTimeout(timer);
  const flush = () => {
    void flushViewStateSaves().then(
      () => { useAppStore.getState().reportFailure("viewState", null); },
      (error: unknown) => { useAppStore.getState().reportFailure("viewState", errorMessage(error)); }
    );
  };
  if (immediate) flush();
  else timer = window.setTimeout(flush, THEME_METRICS.workspaceLayoutSaveDelay);
}

export async function flushViewStateSaves(): Promise<void> {
  window.clearTimeout(timer);
  const saves = [...pending.entries()];
  pending.clear();
  const previous = saving;
  const job = (async () => {
    await previous;
    for (const [index, [, save]] of saves.entries()) {
      try {
        await save();
      } catch (error) {
        for (const [key, save] of saves.slice(index)) {
          if (!pending.has(key)) pending.set(key, save);
        }
        throw error;
      }
    }
  })();
  // Callers receive the failure; a later flush can retry the retained writes.
  saving = job.catch(() => undefined);
  await job;
}

const EMPTY_RESTORE_STATE: ProjectRestoreState = { editorStates: {}, sequenceViewports: {}, spatialViews: {}, graphViews: {}, collapsedGroupPaths: [], projectSections: {} };

type ObjectViews = { spatial: PersistedSpatialViewState; graph: PersistedGraphViewState; sequenceViewport: PersistedSequenceViewportState };
/** Where the restore state keeps each kind of object view. */
const RESTORED = { spatial: "spatialViews", graph: "graphViews", sequenceViewport: "sequenceViewports" } as const satisfies Record<keyof ObjectViews, keyof ProjectRestoreState>;

/** A GUI object's saved view of `kind`, and how to save another: at once for this session, soon to disk. */
export function useObjectViewState<K extends keyof ObjectViews>(
  kind: K,
  reference: GuiObjectRef,
  options?: { deferStoreUpdate?: boolean }
): [ObjectViews[K] | undefined, (state: ObjectViews[K] | (() => ObjectViews[K]), immediate?: boolean) => void] {
  const key = objectViewKey(reference);
  const { path, objectKey } = reference;
  const deferStoreUpdate = options?.deferStoreUpdate ?? false;
  const restored = useAppStore((store) => store.restoreState?.[RESTORED[kind]][key]) as ObjectViews[K] | undefined;
  const save = useCallback((stateOrFactory: ObjectViews[K] | (() => ObjectViews[K]), immediate = false) => {
    const commitToStore = (state: ObjectViews[K]) => {
      const restore = useAppStore.getState().restoreState ?? EMPTY_RESTORE_STATE;
      useAppStore.getState().setRestoreState({ ...restore, [RESTORED[kind]]: { ...restore[RESTORED[kind]], [key]: state } });
    };
    const resolve = () => typeof stateOrFactory === "function" ? stateOrFactory() : stateOrFactory;
    let resolved: ObjectViews[K] | undefined;
    if (!deferStoreUpdate || immediate) {
      resolved = resolve();
      commitToStore(resolved);
    }
    scheduleViewStateSave(JSON.stringify([kind, key]), async () => {
      const state = resolved ?? resolve();
      if (deferStoreUpdate && !immediate) commitToStore(state);
      const snapshot = await commands.saveViewState({ type: kind, state: { path, objectKey, state } } as ViewStateUpdate);
      useAppStore.getState().setSnapshot(snapshot, "command");
    }, immediate);
  }, [deferStoreUpdate, key, kind, objectKey, path]);
  return [restored, save];
}

function saveProjectView(update: Extract<ViewStateUpdate, { type: "collapsedGroupPaths" | "projectSections" }>) {
  const store = useAppStore.getState();
  store.setRestoreState({ ...(store.restoreState ?? EMPTY_RESTORE_STATE), [update.type]: update.state });
  scheduleViewStateSave(update.type, async () => {
    const snapshot = await commands.saveViewState(update);
    useAppStore.getState().setSnapshot(snapshot, "command");
  });
}

/** Group occurrences are shared across the project's sequences, including after a reorder. */
export function useCollapsedGroupPaths(): [number[][], (paths: number[][]) => void] {
  const paths = useAppStore((store) => (store.restoreState ?? EMPTY_RESTORE_STATE).collapsedGroupPaths);
  const save = useCallback((state: number[][]) => {
    saveProjectView({ type: "collapsedGroupPaths", state });
  }, []);
  return [paths, save];
}

/** A section's key stays the same as rows are added, removed or filtered. */
export function useProjectSection(key: string, defaultOpen: boolean): [boolean, (open: boolean) => void] {
  const open = useAppStore((store) => store.restoreState?.projectSections[key] ?? defaultOpen);
  const save = useCallback((next: boolean) => {
    const sections = useAppStore.getState().restoreState?.projectSections;
    if ((sections?.[key] ?? defaultOpen) === next) return;
    saveProjectView({ type: "projectSections", state: { ...sections, [key]: next } });
  }, [key, defaultOpen]);
  return [open, save];
}
