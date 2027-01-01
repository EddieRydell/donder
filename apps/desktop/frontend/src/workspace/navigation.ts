import { commands, errorMessage } from "../api";
import { isGuiShell } from "../editorViewMode";
import { runSnapshotCommand, selectGuiObject, useAppStore } from "../store";
import type { GuiDocumentRequest, GuiObjectRef, TextRange } from "../types";
import { guiRequestKind, objectViewKey } from "./guiIdentity";
import { dispatchUiEvent } from "../ui/uiEvents";
import {
  CATEGORY_LABELS,
  categoryForKind,
  useGuiHub,
  type GuiReturnStep,
  type ProjectHubCategory
} from "../ui/gui/guiHub";

export type TextNavigation = {
  path: string;
  target: TextRange | string | null;
};

/** Switches to full Text mode if needed and reveals `path` at `target`. */
export async function navigateToText(path: string, target: TextNavigation["target"]): Promise<void> {
  const snapshot = await runSnapshotCommand(() => commands.openFile(path));
  if (snapshot.settings.editorViewMode !== "text") {
    await runSnapshotCommand(() => commands.setEditorViewMode("text"));
  }
  window.requestAnimationFrame(() => {
    dispatchUiEvent("navigateToText", { path, target });
  });
}

/** Opens a `.donder` script file without leaving the GUI shell, optionally revealing a declaration symbol or diagnostic range. */
export async function navigateToScript(
  path: string,
  target: TextNavigation["target"] = null,
  options?: { pushReturn?: boolean }
): Promise<void> {
  const guiShell = isGuiShell(useAppStore.getState().snapshot);
  if (guiShell && options?.pushReturn === true) {
    useGuiHub.getState().setReturnStack(pushCurrentReturnStep());
  } else {
    useGuiHub.getState().setCategory("scripts");
  }
  await runSnapshotCommand(() => commands.openFile(path));
  if (target !== null) {
    window.requestAnimationFrame(() => {
      dispatchUiEvent("navigateToText", { path, target });
    });
  }
}

/** Returns to the Project Hub in GUI mode, optionally selecting a category. */
export async function openProjectHub(category?: ProjectHubCategory): Promise<void> {
  const hub = useGuiHub.getState();
  if (category !== undefined) hub.setCategory(category);
  else hub.clearReturnStack();
  const snapshot = useAppStore.getState().snapshot;
  const rootPath = snapshot?.projectEntries.find((entry) => entry.role === "entrypoint")?.path ?? "project.data.donder";
  const current = snapshot?.activeFile === rootPath
    ? snapshot
    : await runSnapshotCommand(() => commands.openFile(rootPath));
  const projectObject = current.activeDocumentDescriptor?.guiObjects.find((object) => object.kind === "project")
    ?? current.activeDocumentDescriptor?.guiObjects[0];
  if (projectObject !== undefined) {
    selectGuiObject({ path: rootPath, objectKey: projectObject.key }, "root");
  }
}

function currentReturnStep(): GuiReturnStep | null {
  const state = useAppStore.getState();
  const snapshot = state.snapshot;
  if (snapshot === null || !isGuiShell(snapshot)) return null;
  const request = state.guiRequest;
  const kind = guiRequestKind(request, snapshot.activeDocumentDescriptor);
  if (kind === "project") {
    const category = useGuiHub.getState().category;
    return { type: "hub", category, label: CATEGORY_LABELS[category] };
  }
  if (request !== null) {
    return {
      type: "object",
      ref: { path: request.path, objectKey: request.objectKey },
      label: request.objectKey
    };
  }
  return null;
}

function sameReturnStep(left: GuiReturnStep, right: GuiReturnStep): boolean {
  if (left.type !== right.type) return false;
  if (left.type === "hub" && right.type === "hub") return left.category === right.category;
  return left.type === "object" && right.type === "object"
    && left.ref.path === right.ref.path && left.ref.objectKey === right.ref.objectKey;
}

function pushCurrentReturnStep(target?: Pick<GuiObjectRef, "path" | "objectKey">): GuiReturnStep[] {
  const existing = useGuiHub.getState().returnStack;
  const caller = currentReturnStep();
  if (caller === null) return existing;
  if (target !== undefined && caller.type === "object" && caller.ref.path === target.path && caller.ref.objectKey === target.objectKey) {
    return existing;
  }
  const idx = existing.findIndex((step) => sameReturnStep(step, caller));
  return idx >= 0 ? existing.slice(0, idx + 1) : [...existing, caller];
}

export async function navigateToGuiObject(
  reference: Pick<GuiObjectRef, "path" | "objectKey">,
  options?: { pushReturn?: boolean; returnStack?: GuiReturnStep[] }
): Promise<void> {
  try {
    const initialState = useAppStore.getState();
    const guiShell = isGuiShell(initialState.snapshot);
    const nextStack = !guiShell
      ? null
      : options?.returnStack !== undefined
        ? options.returnStack
        : options?.pushReturn === true
          ? pushCurrentReturnStep(reference)
          : [];

    const target = await commands.resolveGuiSource(reference.path, reference.objectKey);
    const selection = { path: target.path, objectKey: reference.objectKey };
    if (nextStack !== null) useGuiHub.getState().setReturnStack(nextStack);

    if (useAppStore.getState().snapshot?.activeFile === target.path) {
      selectGuiObject(selection, guiShell ? "root" : "nested");
      return;
    }
    const snapshot = await runSnapshotCommand(() => commands.openFile(target.path));
    if (snapshot.activeDocumentDescriptor?.guiObjects.some((object) => object.key === reference.objectKey) !== true) {
      await navigateToText(target.path, null);
      return;
    }
    if (snapshot.settings.editorViewMode !== "gui") {
      await runSnapshotCommand(() => commands.setEditorViewMode("gui"));
    }
    selectGuiObject(selection, "root");
  } catch (error) {
    useAppStore.getState().reportFailure("command", errorMessage(error));
    throw error;
  }
}

/** Jump to step `depth` of the GUI return stack (used by breadcrumb ancestors and Back). */
export async function navigateToReturnStep(depth: number): Promise<void> {
  const stack = useGuiHub.getState().returnStack;
  const step = stack[depth];
  if (step === undefined) return;
  const remaining = stack.slice(0, depth);
  if (step.type === "hub") {
    await openProjectHub(step.category);
    return;
  }
  await navigateToGuiObject(step.ref, { returnStack: remaining });
}

/** Step back in GUI mode: returns to the previous workspace if drilled in, else to the Project Hub category. */
export async function navigateBackInGui(): Promise<void> {
  const stack = useGuiHub.getState().returnStack;
  if (stack.length > 0) {
    await navigateToReturnStep(stack.length - 1);
    return;
  }
  const state = useAppStore.getState();
  const snapshot = state.snapshot;
  const kind = snapshot?.activeBuffer?.syntax === "script"
    ? "script"
    : guiRequestKind(state.guiRequest, snapshot?.activeDocumentDescriptor ?? null);
  await openProjectHub(categoryForKind(kind) ?? undefined);
}

/** The sequence `playSequence` opened, which plays once its audio loads. */
let pendingPlayback: string | null = null;

/** Opens a sequence and plays it from its playhead. */
export async function playSequence(reference: Pick<GuiObjectRef, "path" | "objectKey">): Promise<void> {
  const state = useAppStore.getState();
  if (state.guiRequest !== null && objectViewKey(state.guiRequest) === objectViewKey(reference) && state.guiDocument?.type === "sequence") {
    await runSnapshotCommand(commands.audioPlay);
    return;
  }
  pendingPlayback = objectViewKey(reference);
  try {
    await navigateToGuiObject(reference);
  } catch (error) {
    pendingPlayback = null;
    throw error;
  }
}

/** Whether the sequence `request` opens, whose audio just loaded, was opened to play; each request plays once. */
export function takePendingPlayback(request: GuiDocumentRequest): boolean {
  const pending = pendingPlayback;
  pendingPlayback = null;
  return pending !== null && pending === objectViewKey(request);
}
