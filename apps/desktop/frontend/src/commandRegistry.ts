import {appWindow,desktop} from "#host";
import { commands } from "./api";
import { effectiveEditorViewMode, isGuiShell } from "./editorViewMode";
import { openProjectDialog, runWorkspaceTransition, useTransitionStore } from "./workspaceTransitions";
import { navigateBackInGui, navigateToText } from "./workspace/navigation";
import { flushDocumentSync, runSnapshotCommand, useAppStore } from "./store";
import type { AppCommandId, CommandId, EditorCommandId, KeyBinding, Shortcut } from "./types";
import { editTarget, formatShortcut, isMac, matchesShortcut, sameShortcut, shortcut } from "./platform";
import { activeEditorCommand, editorSurfaceRoot } from "./shortcuts";
import { dispatchUiEvent, focusSidebar } from "./ui/uiEvents";
import { openLayerGraph, requestExport, setDocumentUi } from "./ui/gui/documentUi";
import { useGuiHub } from "./ui/gui/guiHub";
import { isPerforming, stopPerforming } from "./perform";

export type CommandDefinition = {
  label: string;
  category: "File" | "Edit" | "View" | "Transport" | "Sequence" | "Project" | "Perform" | "Workbench";
  keywords: string[];
  /** The keys the command has until a binding in the settings replaces them. */
  defaultShortcuts: Shortcut[];
  /** Bindable in settings, but omitted from the command palette. */
  shortcutOnly?: boolean;
  /** Shift is an argument, such as a larger step, so the command's keys answer with or without it. */
  shiftArgument?: boolean;
  enabled: () => boolean;
  /** Present on toggles: whether the setting is on. */
  checked?: () => boolean;
  run: () => Promise<void> | void;
};

const always = () => true;
const hasProject = () => useAppStore.getState().snapshot?.projectRoot !== null;
const layersOpen = () => {
  const type = useAppStore.getState().guiDocument?.type;
  return type === "sequence" || type === "console";
};
const sequenceOpen = () => useAppStore.getState().guiDocument?.type === "sequence";
const settings = () => useAppStore.getState().snapshot?.settings;
const textShell = () => !isGuiShell(useAppStore.getState().snapshot);
const canCloseEditor = () => {
  const state = useAppStore.getState();
  const snapshot = state.snapshot;
  if (snapshot === null) return false;
  if (!isGuiShell(snapshot)) return snapshot.activeFile !== null;
  if (useGuiHub.getState().returnStack.length > 0) return true;
  if (state.guiDocument?.type === "project") return false;
  return snapshot.activeFile !== null;
};
/** An undo or redo replaced the document: what the editor selected or was drawing goes. */
function guiHistoryChanged() {
  setDocumentUi({ focus: null, selection: null });
  useAppStore.getState().bumpGuiHistory();
}

const appCommands: Record<AppCommandId, CommandDefinition> = {
  "file.newProject": command("New Project...", "File", ["create"], () => {
    dispatchUiEvent("newProject");
  }),
  "file.importProject": command("Import Project...", "File", ["xlights", "vixen", "layout", "controllers", "create"], () => {
    dispatchUiEvent("importProject");
  }),
  "file.openProject": command("Open Project...", "File", ["folder", "workspace"], async () => {
    await openProjectDialog();
  }, always, [shortcut("o", { primary: true })]),
  "file.openCloud": command("Open from Cloud...", "File", ["download","projects"], async () => {
    await commands.openCloudProject("", "").catch((error: unknown) => { useAppStore.getState().reportFailure("command", String(error)); });
  }, () => desktop),
  "file.saveCloud": command("Save to Cloud...", "File", ["upload","projects"], async () => {
    try {
      await flushDocumentSync();
      await commands.saveToCloud("");
    } catch (error) { useAppStore.getState().reportFailure("command", String(error)); }
  }, () => desktop && hasProject()),
  "file.save": command("Save All", "File", ["write"], async () => {
    await runSnapshotCommand(commands.saveAll);
  }, hasProject, [shortcut("s", { primary: true })]),
  "file.reloadFromDisk": command("Reload From Disk", "File", ["revert"], async () => {
    const path = useAppStore.getState().snapshot?.activeFile;
    if (path !== null && path !== undefined) await runWorkspaceTransition({ type: "reloadFile", path });
    useAppStore.getState().resetGuiLocalState();
  }, ()=>desktop&&hasProject()),
  "file.export": command("Export...", "File", ["fseq", "fpp", "video", "mp4", "dondershow"], requestExport, sequenceOpen),
  "file.closeEditor": command("Close Editor", "File", ["tab", "file", "back", "hub"], async () => {
    const state = useAppStore.getState();
    const snapshot = state.snapshot;
    if (snapshot === null) return;
    if (isGuiShell(snapshot)) {
      await navigateBackInGui();
      return;
    }
    const path = snapshot.activeFile;
    if (path !== null) await runWorkspaceTransition({ type: "closeFile", path });
  }, canCloseEditor, [shortcut("w", { primary: true })]),
  "file.closeWindow": command("Close Window", "File", ["quit", "exit"], async () => {
    await appWindow?.close();
  }, ()=>desktop, [shortcut("w", { primary: true, shift: true })]),
  "file.settings": command("Settings...", "File", ["preferences"], () => {
    dispatchUiEvent("settings");
  }, always, [shortcut(",", { primary: true })]),
  "file.keybindings": command("Keyboard Shortcuts...", "File", ["keybinds", "keys", "bindings", "hotkeys"], () => {
    dispatchUiEvent("keybindings");
  }),
  "edit.undo": command("Undo", "Edit", ["history"], async () => {
    if (effectiveEditorViewMode(useAppStore.getState().snapshot) !== "gui") return;
    await runSnapshotCommand(commands.undoActiveEdit);
    guiHistoryChanged();
  }, hasProject, [shortcut("z", { primary: true })]),
  "edit.redo": command("Redo", "Edit", ["history"], async () => {
    if (effectiveEditorViewMode(useAppStore.getState().snapshot) !== "gui") return;
    await runSnapshotCommand(commands.redoActiveEdit);
    guiHistoryChanged();
  }, hasProject, isMac ? [shortcut("z", { primary: true, shift: true })] : [shortcut("z", { primary: true, shift: true }), shortcut("y", { primary: true })]),
  "view.toggleGuiMode": {
    ...command("Toggle GUI / Text Mode", "View", ["editor"], async () => {
      const mode = (settings()?.editorViewMode ?? "gui") === "gui" ? "text" : "gui";
      const snapshot = await runSnapshotCommand(() => commands.setEditorViewMode(mode));
      if (mode === "gui" && snapshot.projectHealth !== "ready" && snapshot.activeFile !== null) {
        const diagnostic = snapshot.diagnostics.find((item) => item.severity === "error");
        await navigateToText(snapshot.activeFile, diagnostic?.range ?? null);
        focusSidebar("problems");
      }
    }, hasProject, [shortcut("g", { primary: true, shift: true })]),
    checked: () => (settings()?.editorViewMode ?? "gui") === "gui"
  },
  "view.togglePreviewWindow": {
    ...command("Preview Window", "View", ["preview", "window", "output"], async () => {
      const open = useAppStore.getState().snapshot?.previewOpen ?? false;
      await runSnapshotCommand(() => commands.setPreviewWindowOpen(!open));
    }, hasProject, [shortcut("p", { primary: true, alt: true })]),
    checked: () => useAppStore.getState().snapshot?.previewOpen ?? false
  },
  "view.togglePreviewThreeD": {
    ...command("3D Preview", "View", ["preview", "3d", "orbit", "camera"], async () => {
      const current = settings();
      if (current === undefined) return;
      await runSnapshotCommand(() => commands.updateAppSettings({
        ...current,
        previewThreeD: !current.previewThreeD
      }));
    }, () => desktop),
    checked: () => settings()?.previewThreeD ?? false
  },
  "view.toggleSpectrogram": {
    ...command("Show Spectrogram", "View", ["audio", "waveform", "frequency"], async () => {
      const current = settings();
      if (current === undefined) return;
      await runSnapshotCommand(() => commands.updateAppSettings({
        ...current,
        sequenceSpectrogramEnabled: !current.sequenceSpectrogramEnabled
      }));
    }, hasProject),
    checked: () => settings()?.sequenceSpectrogramEnabled ?? false
  },
  "view.toggleMarksLaneOnly": {
    ...command("Show Marks Only in Marks Lane", "View", ["marks", "lines", "lanes"], async () => {
      const current = settings();
      if (current === undefined) return;
      await runSnapshotCommand(() => commands.updateAppSettings({
        ...current,
        sequenceMarksLaneOnly: !current.sequenceMarksLaneOnly
      }));
    }, hasProject),
    checked: () => settings()?.sequenceMarksLaneOnly ?? false
  },
  "view.toggleSequenceSnap": {
    ...command("Snap to Marks & Clips", "View", ["snap", "magnet", "timeline", "sequence"], async () => {
      const current = settings();
      if (current === undefined) return;
      await runSnapshotCommand(() => commands.updateAppSettings({
        ...current,
        sequenceSnap: !current.sequenceSnap
      }));
    }, hasProject),
    checked: () => settings()?.sequenceSnap ?? false
  },
  "view.toggleSpatialSnap": {
    ...command("Spatial Grid Snap", "View", ["snap", "grid", "layout", "fixture"], async () => {
      const current = settings();
      if (current === undefined) return;
      await runSnapshotCommand(() => commands.updateAppSettings({
        ...current,
        spatialSnap: { ...current.spatialSnap, enabled: !current.spatialSnap.enabled }
      }));
    }, hasProject),
    checked: () => settings()?.spatialSnap.enabled ?? false
  },
  "view.openLayerGraph": command("Layer Graph", "View", ["composition", "operators"], openLayerGraph, layersOpen),
  "view.toggleProjectTree": command("Toggle Side Bar", "View", ["collapse", "panel"], async () => {
    await runSnapshotCommand(commands.toggleProjectTree);
  }, textShell, [shortcut("b", { primary: true })]),
  "view.focusExplorer": command("Focus Explorer", "View", ["files", "sidebar"], () => { focusSidebar("explorer"); }, textShell, [shortcut("e", { primary: true, shift: true })]),
  "view.focusSearch": command("Focus Search", "View", ["find", "sidebar"], () => { focusSidebar("search"); }, textShell, [shortcut("f", { primary: true, shift: true })]),
  "view.focusProblems": command("Focus Problems", "View", ["diagnostics", "errors", "sidebar"], () => {
    if (isGuiShell(useAppStore.getState().snapshot)) useGuiHub.getState().setProblemsOpen(true);
    else focusSidebar("problems");
  }, always, [shortcut("m", { primary: true, shift: true })]),
  "workbench.commandPalette": command("Command Palette...", "Workbench", ["commands"], () => {
    dispatchUiEvent("openCommandPalette");
  }, always, [shortcut("p", { primary: true, shift: true })]),
  "project.reload": command("Reload / Check Project", "Project", ["refresh", "diagnostics"], async () => {
    await runWorkspaceTransition({ type: "reloadProject" });
  }, hasProject, [shortcut("r", { primary: true })]),
  "project.repair": command("Repair Project...", "Project", ["fix", "wizard", "errors", "diagnostics", "script"], () => {
    useGuiHub.getState().openRepairWizard();
  }, hasProject),
  "perform.stop": command("Stop Performing", "Perform", ["console", "live", "keyboard"], stopPerforming, isPerforming),
};

/** Commands the topmost editor surface implements; they are enabled while it does. */
const editorCommands: Record<EditorCommandId, CommandDefinition> = {
  "edit.cut": editorCommand("edit.cut", "Cut", "Edit", ["clipboard"], [shortcut("x", { primary: true })]),
  "edit.copy": editorCommand("edit.copy", "Copy", "Edit", ["clipboard"], [shortcut("c", { primary: true })]),
  "edit.paste": editorCommand("edit.paste", "Paste", "Edit", ["clipboard"], [shortcut("v", { primary: true })]),
  "edit.selectAll": editorCommand("edit.selectAll", "Select All", "Edit", ["selection"], [shortcut("a", { primary: true })]),
  "edit.duplicate": editorCommand("edit.duplicate", "Duplicate", "Edit", ["copy", "clone"], [shortcut("d", { primary: true })]),
  "edit.delete": editorCommand("edit.delete", "Delete", "Edit", ["remove"], [shortcut("Delete"), shortcut("Backspace")]),
  "edit.confirm": editorCommand("edit.confirm", "Confirm", "Edit", ["accept", "apply"], [shortcut("Enter")]),
  "edit.cancel": editorCommand("edit.cancel", "Cancel", "Edit", ["escape", "dismiss"], [shortcut("Escape")]),
  "edit.moveLeft": { ...editorCommand("edit.moveLeft", "Move Left", "Edit", ["nudge", "arrow"], [shortcut("ArrowLeft")]), shiftArgument: true },
  "edit.moveRight": { ...editorCommand("edit.moveRight", "Move Right", "Edit", ["nudge", "arrow"], [shortcut("ArrowRight")]), shiftArgument: true },
  "edit.moveUp": { ...editorCommand("edit.moveUp", "Move Up", "Edit", ["nudge", "arrow"], [shortcut("ArrowUp")]), shiftArgument: true },
  "edit.moveDown": { ...editorCommand("edit.moveDown", "Move Down", "Edit", ["nudge", "arrow"], [shortcut("ArrowDown")]), shiftArgument: true },
  "view.reset": editorCommand("view.reset", "Reset View", "View", ["zoom", "fit"], [shortcut("Home")]),
  "view.zoomIn": editorCommand("view.zoomIn", "Zoom In", "View", ["magnify", "timeline"], [shortcut("=")]),
  "view.zoomOut": editorCommand("view.zoomOut", "Zoom Out", "View", ["timeline"], [shortcut("-")]),
  "transport.togglePlayback": editorCommand("transport.togglePlayback", "Play / Stop", "Transport", ["audio", "start"], [shortcut(" ")]),
  "transport.stop": editorCommand("transport.stop", "Stop", "Transport", ["audio", "playback"], [shortcut("s")]),
  "transport.toggleLooping": editorCommand("transport.toggleLooping", "Toggle Looping", "Transport", ["loop", "repeat", "range"], [shortcut("l")]),
  "transport.cycleFollowMode": editorCommand("transport.cycleFollowMode", "Cycle Follow Mode", "Transport", ["playhead", "scroll"], [shortcut("f")]),
  "transport.tapMark": editorCommand("transport.tapMark", "Tap Mark", "Transport", ["beat", "marks"], [shortcut("m")]),
  // Mac keyboards have no Home key; Command-Left Arrow is the platform's line-start gesture.
  "transport.rewind": editorCommand("transport.rewind", "Rewind to Start", "Transport", ["beginning", "home"], isMac ? [shortcut("Home"), shortcut("ArrowLeft", { primary: true })] : [shortcut("Home")]),
  "transport.previousMark": editorCommand("transport.previousMark", "Previous Mark", "Transport", ["jump", "beat", "seek"], [shortcut("ArrowLeft", { alt: true })]),
  "transport.nextMark": editorCommand("transport.nextMark", "Next Mark", "Transport", ["jump", "beat", "seek"], [shortcut("ArrowRight", { alt: true })]),
  "transport.setRangeIn": editorCommand("transport.setRangeIn", "Set Range Start", "Transport", ["loop", "in point"], [shortcut("i")]),
  "transport.setRangeOut": editorCommand("transport.setRangeOut", "Set Range End", "Transport", ["loop", "out point"], [shortcut("o")]),
  "sequence.toggleSliceTool": editorCommand("sequence.toggleSliceTool", "Toggle Slice Tool", "Sequence", ["cut", "split", "razor"], [shortcut("c")]),
  "sequence.findLane": {
    ...editorCommand("sequence.findLane", "Find Fixture or Group", "Sequence", ["search", "lane", "jump"], [shortcut("f", { primary: true }), shortcut("/")]),
    shortcutOnly: true
  },
  "sequence.selectMatching": editorCommand("sequence.selectMatching", "Select Matching", "Sequence", ["similar", "selection"], [shortcut("s", { shift: true })])
};

export const commandRegistry: Record<CommandId, CommandDefinition> = { ...appCommands, ...editorCommands };

const APP_COMMAND_IDS = Object.keys(appCommands) as AppCommandId[];
// In key-matching order: where two commands share a key, the first the surface implements runs.
const EDITOR_COMMAND_IDS = Object.keys(editorCommands) as EditorCommandId[];

const bindingLookups = new WeakMap<KeyBinding[], Map<CommandId, Shortcut[]>>();

/** The command's keys in the settings' current bindings. */
export function commandShortcuts(id: CommandId): Shortcut[] {
  return boundShortcuts(useAppStore.getState().snapshot?.settings.keybindings ?? [], id);
}

/** The command's keys under `bindings`: its binding, else its defaults. */
export function boundShortcuts(bindings: KeyBinding[], id: CommandId): Shortcut[] {
  let lookup = bindingLookups.get(bindings);
  if (lookup === undefined) {
    lookup = new Map(bindings.map((binding) => [binding.command, binding.shortcuts]));
    bindingLookups.set(bindings, lookup);
  }
  return lookup.get(id) ?? commandRegistry[id].defaultShortcuts;
}

/** Whether a key press is one of the command's keys. */
export function matchesCommand(event: KeyboardEvent, id: CommandId): boolean {
  return commandShortcuts(id).some((pressed) => matchesShortcut(event, pressed, commandRegistry[id].shiftArgument));
}

/** Runs a command unless a workspace transition is in progress or the command is disabled. */
export function runCommand(id: CommandId) {
  if (useTransitionStore.getState().inProgress) return;
  const command = commandRegistry[id];
  if (!command.enabled()) return;
  void command.run();
}

/** The command's shortcuts as the platform writes them, such as "⇧⌘Z" or "Ctrl+Shift+Z / Ctrl+Y". */
export function shortcutLabel(id: CommandId): string | undefined {
  const shortcuts = commandShortcuts(id);
  return shortcuts.length === 0 ? undefined : shortcuts.map(formatShortcut).join(" / ");
}

// Widgets with their own keyboard navigation keep their unmodified keys while focused.
const KEYBOARD_OVERLAYS = "[role=\"dialog\"], [role=\"alertdialog\"], [role=\"menu\"], [role=\"menubar\"], [role=\"listbox\"]";
const KEYBOARD_WIDGETS = KEYBOARD_OVERLAYS + ", [role=\"tree\"]";
const SPACE = shortcut(" ");

function widgetOwnsKey(target: EventTarget | null, root: HTMLElement | null, pressed: Shortcut, selector = KEYBOARD_WIDGETS): boolean {
  if (pressed.primary || !(target instanceof Element)) return false;
  const widget = target.closest(selector);
  // A dialog that holds the surface, such as the graph editor, is the surface.
  return widget !== null && (root === null || !widget.contains(root));
}

/**
 * Runs the topmost editor surface's command for a key press. Text entry and the code editor keep
 * their keys, as do keyboard widgets outside the surface and handlers that already took the key.
 */
function dispatchEditorShortcut(event: KeyboardEvent): boolean {
  const root = editorSurfaceRoot();
  if (root === undefined || event.defaultPrevented || editTarget(event.target) !== "app") return false;
  for (const id of EDITOR_COMMAND_IDS) {
    const pressed = commandShortcuts(id).find((candidate) => matchesShortcut(event, candidate, editorCommands[id].shiftArgument));
    if (pressed === undefined || widgetOwnsKey(event.target, root, pressed)) continue;
    // Plain Space was already considered during capture, including any reason to leave it alone.
    if (id === "transport.togglePlayback" && sameShortcut(pressed, SPACE)) continue;
    const command = activeEditorCommand(id);
    if (command === undefined) continue;
    event.preventDefault();
    command.run({ shift: event.shiftKey, repeat: event.repeat });
    return true;
  }
  return false;
}

/** Preview has no DOM target. Both windows honor the user's binding for plain Space. */
export function dispatchPlaybackSpace(event?: KeyboardEvent) {
  if (event && (event.defaultPrevented || event.isComposing || !matchesShortcut(event, SPACE))) return;
  const id = "transport.togglePlayback";
  const root = editorSurfaceRoot();
  if (root === undefined || isPerforming() || useTransitionStore.getState().inProgress) return;
  if (event && (editTarget(event.target) !== "app" || widgetOwnsKey(event.target, root, SPACE, KEYBOARD_OVERLAYS))) return;
  if (!commandShortcuts(id).some((key) => sameShortcut(key, SPACE))) return;
  const command = activeEditorCommand(id);
  if (command === undefined) return;
  event?.preventDefault();
  event?.stopPropagation();
  command.run({ shift: false, repeat: event?.repeat ?? false });
}

/** Capture Space before trees, buttons and draggable tabs can take it. Other keys bubble. */
export function installKeyboardShortcuts() {
  const onKeyDown = (event: KeyboardEvent) => {
    if (dispatchEditorShortcut(event) || (isMac&&desktop)) return;
    const id = APP_COMMAND_IDS.find((candidate) => matchesCommand(event, candidate));
    if (id === undefined || !commandRegistry[id].enabled()) return;
    // Text fields and the code editor keep their own undo history.
    if ((id === "edit.undo" || id === "edit.redo") && editTarget(event.target) !== "app") return;
    event.preventDefault();
    runCommand(id);
  };
  window.addEventListener("keydown", dispatchPlaybackSpace, true);
  window.addEventListener("keydown", onKeyDown);
  return () => {
    window.removeEventListener("keydown", dispatchPlaybackSpace, true);
    window.removeEventListener("keydown", onKeyDown);
  };
}

function command(
  label: string,
  category: CommandDefinition["category"],
  keywords: string[],
  run: () => Promise<void> | void,
  enabled: () => boolean = always,
  defaultShortcuts: Shortcut[] = []
): CommandDefinition {
  return { label, category, keywords, defaultShortcuts, enabled, run };
}

/** Menus and the palette run an editor command as its key does, without Shift. */
function editorCommand(id: EditorCommandId, label: string, category: CommandDefinition["category"], keywords: string[], defaultShortcuts: Shortcut[]): CommandDefinition {
  return command(label, category, keywords, () => { activeEditorCommand(id)?.run({ shift: false, repeat: false }); }, () => activeEditorCommand(id) !== undefined, defaultShortcuts);
}
