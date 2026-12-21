import { commands, errorMessage } from "../api";
import { documentSync, runSnapshotCommand, useAppStore } from "../store";
import type { GuiDocumentRequest, GuiObjectRef, TextRange } from "../types";
import { dispatchUiEvent } from "../ui/uiEvents";
import { flushViewState } from "../viewStatePersistence";
import { sameGuiObject } from "./guiIdentity";

export type TextNavigation = { path: string; range: TextRange | null };
let pendingPlayback: GuiObjectRef | null = null;

async function beforeNavigation() {
  await documentSync.flush();
  await flushViewState();
}

export async function navigateToText(path: string, range: TextRange | null): Promise<void> {
  pendingPlayback = null;
  try {
    await beforeNavigation();
    if (useAppStore.getState().snapshot?.settings.editorViewMode !== "text") {
      await runSnapshotCommand(() => commands.setEditorViewMode("text"));
    }
    await runSnapshotCommand(() => commands.openFile(path));
    dispatchUiEvent("navigateToText", { path, range });
  } catch (error) {
    useAppStore.getState().reportFailure("command", errorMessage(error));
  }
}

async function open(source: GuiObjectRef, play: boolean): Promise<void> {
  pendingPlayback = null;
  try {
    await beforeNavigation();
    const current = useAppStore.getState();
    if (play && current.guiRequest !== null && sameGuiObject(source, current.guiRequest)
      && current.snapshot?.settings.editorViewMode === "gui") {
      await runSnapshotCommand(commands.audioPlay);
      return;
    }
    if (play) pendingPlayback = source;
    await runSnapshotCommand(() => commands.openObject(source), { nested: !play });
  } catch (error) {
    pendingPlayback = null;
    useAppStore.getState().reportFailure("command", errorMessage(error));
  }
}

export const navigateToGuiObject = (source: GuiObjectRef) => open(source, false);
export const playSequence = (source: GuiObjectRef) => open(source, true);

/** The editor takes this only once its chosen sequence's audio has loaded. */
export function takePendingPlayback(request: GuiDocumentRequest): boolean {
  if (pendingPlayback === null || !sameGuiObject(request, pendingPlayback)) return false;
  pendingPlayback = null;
  return true;
}
