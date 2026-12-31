import type { AppSnapshot, EditorViewMode } from "./types";

type EditorViewSnapshot = Pick<AppSnapshot, "settings" | "activeDocumentDescriptor" | "projectHealth">;

export function effectiveEditorViewMode(snapshot: EditorViewSnapshot | null): EditorViewMode {
  if (snapshot === null || snapshot.projectHealth !== "ready" || snapshot.settings.editorViewMode === "text") {
    return "text";
  }
  return descriptorHasGuiView(snapshot.activeDocumentDescriptor) ? "gui" : "text";
}

/** Whether the workbench shows the dedicated GUI instrument shell instead of the Text IDE shell. */
export function isGuiShell(snapshot: EditorViewSnapshot | null): boolean {
  return snapshot !== null && snapshot.projectHealth !== "closed" && snapshot.settings.editorViewMode === "gui";
}

function descriptorHasGuiView(descriptor: AppSnapshot["activeDocumentDescriptor"]): boolean {
  return (descriptor?.guiObjects.length ?? 0) > 0;
}
