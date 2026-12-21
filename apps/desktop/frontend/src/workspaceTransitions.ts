import { create } from "zustand";
import { commands, errorMessage } from "./api";
import { documentSync, runSnapshotCommand, useAppStore } from "./store";
import type { AppSnapshot, WorkspaceTransition } from "./types";
import { flushViewState } from "./viewStatePersistence";

type Choice = "cancel" | "discard" | "saveAll";
type TransitionState = {
  inProgress: boolean;
  pending: { paths: string[]; decide: (choice: Choice) => void } | null;
};
export const useTransitionStore = create<TransitionState>(() => ({ inProgress: false, pending: null }));

function decide(paths: string[]): Promise<Choice> {
  return new Promise((resolve) => {
    useTransitionStore.setState({ pending: { paths, decide: (choice) => {
      useTransitionStore.setState({ pending: null });
      resolve(choice);
    } } });
  });
}

/** Keep edits ordered and present the same reviewed revision to both ends. */
export async function runWorkspaceTransition(request: WorkspaceTransition): Promise<boolean> {
  if (useTransitionStore.getState().inProgress) return false;
  useTransitionStore.setState({ inProgress: true });
  const app = useAppStore.getState;
  try {
    await documentSync.flush();
    await flushViewState();
    let before = app().snapshot;
    if (before === null) return false;
    const path = request.type === "closeFile" || request.type === "reloadFile" ? request.path : null;
    const pending = before.pendingSaves.filter((file) => path === null || path === file.path);
    let discard = false;
    if (pending.length > 0) {
      const choice = await decide(pending.map((file) => file.path));
      if (choice === "cancel") return false;
      if (choice === "saveAll") {
        const saved = await commands.saveAll();
        app().setSnapshot(saved);
        before = saved;
      } else {
        discard = true;
      }
    }
    const snapshot = await commands.transition(request, before.projectEpoch, before.projectRevision, discard);
    app().setSnapshot(snapshot);
    app().resetGuiLocalState();
    app().reportFailure("command", null);
    return true;
  } catch (error) {
    app().reportFailure("command", errorMessage(error));
    return false;
  } finally {
    useTransitionStore.setState({ inProgress: false, pending: null });
  }
}

export async function openProjectDialog(): Promise<void> {
  try {
    const path = await commands.chooseProjectDirectory();
    if (path !== null) await runWorkspaceTransition({ type: "openProject", path });
  } catch (error) {
    useAppStore.getState().reportFailure("command", errorMessage(error));
  }
}

/** Persist the old addresses before moving them. The host rewrites addresses
 * together with the references and returns the authoritative new view state. */
export async function applyPathChange(command: () => Promise<AppSnapshot>): Promise<void> {
  await documentSync.flush();
  await flushViewState();
  const snapshot = await runSnapshotCommand(command);
  const latest = useAppStore.getState().snapshot;
  if (latest?.projectEpoch === snapshot.projectEpoch) {
    useAppStore.setState({ restoreState: latest.restoreState });
  }
}
