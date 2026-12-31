import type { WebsiteAction } from "./host/contract";
import type { WebsiteControls } from "./host/website";
import type { AppCommandId } from "./types";

/**
 * The app menus, rendered as the in-window menu bar on Windows and Linux and as the system menu
 * bar on macOS. Each renderer adds only its platform's own items, such as Settings and Quit.
 */
export type AppMenuEntry = { type: "command"; id: AppCommandId } | { type: "separator" };

const item = (id: AppCommandId): AppMenuEntry => ({ type: "command", id });
const separator: AppMenuEntry = { type: "separator" };

export type TitleMenuEntry = AppMenuEntry | { type: "action"; label: string; run: () => void | Promise<void> };

function fileMenu<T>(projects: T[], save: T[]): (AppMenuEntry | T)[] {
  return [
    item("file.newProject"),
    item("file.importProject"),
    separator,
    item("file.openProject"),
    ...projects,
    separator,
    item("file.save"),
    ...save,
    separator,
    item("file.export"),
    separator,
    item("file.closeEditor")
  ];
}

export const FILE_MENU = fileMenu<AppMenuEntry>([item("file.openCloud")], [item("file.saveCloud"), item("file.reloadFromDisk")]);

export function titleFileMenu(
  action: ((id: WebsiteAction) => Promise<void>) | undefined,
  connection: WebsiteControls["connection"]
): TitleMenuEntry[] {
  const entries: TitleMenuEntry[] = action === undefined ? [...FILE_MENU] : fileMenu<TitleMenuEntry>(
    [{ type: "action", label: "My Projects", run: () => action("projects") }],
    [
      { type: "action", label: "Save As...", run: () => action("saveAs") },
      { type: "action", label: "Save Folder...", run: () => action("saveCopy") }
    ]
  );
  if (connection !== undefined) entries.push(separator, { type: "action", ...connection });
  return [...entries, separator, item("file.settings"), item("file.keybindings")];
}

export const EDIT_MENU: AppMenuEntry[] = [item("edit.undo"), item("edit.redo")];

export const VIEW_MENU: AppMenuEntry[] = [
  item("workbench.commandPalette"),
  separator,
  item("view.toggleGuiMode"),
  item("view.toggleProjectTree"),
  item("view.focusExplorer"),
  item("view.focusSearch"),
  item("view.focusProblems"),
  separator,
  item("view.togglePreviewWindow"),
  item("view.togglePreviewThreeD"),
  separator,
  item("view.toggleSpectrogram"),
  item("view.toggleMarksLaneOnly"),
  item("view.toggleSequenceSnap"),
  item("view.toggleSpatialSnap"),
  item("view.openLayerGraph"),
  separator,
  item("project.reload"),
  item("project.repair"),
  item("perform.stop")
];
