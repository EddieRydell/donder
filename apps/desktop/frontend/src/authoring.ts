import { commands, errorMessage, events } from "./api";
import { previewAppearance } from "./previewAppearance";
import { runGuiEditCommand, useAppStore } from "./store";
import type { AuthoringAction, GuiEdit } from "./types";
import { setDocumentUi, useDocumentUi } from "./ui/gui/documentUi";
import { reconcileSequenceSelection, singleSelectionFocus } from "./ui/gui/sequence/sequenceSelection";
import { timelineWindow } from "./ui/gui/sequence/timelineWindow";

// A client may hold a revision across playback, never across a tab, edit,
// selection, focus change or webview restart. No polling during playback.
let generation = crypto.randomUUID();
function revision() {
  const { snapshot, guiRequest } = useAppStore.getState();
  return [generation, snapshot?.projectEpoch, guiRequest?.projectRevision].join(".");
}

export function listenForAuthoring() {
  let disposed = false;
  const unsubscribe = useDocumentUi.subscribe((ui, previous) => {
    if (ui.key !== previous.key || ui.selection !== previous.selection || ui.focus !== previous.focus || ui.graphOpen !== previous.graphOpen) {
      generation = crypto.randomUUID();
    }
  });
  const listen = events.authoringRequested.listen(({ payload }) => {
    if (disposed) return;
    void respond(payload.action).then(
      (result) => commands.authoringReply(payload.id, JSON.stringify(result), null),
      (error: unknown) => commands.authoringReply(payload.id, null, errorMessage(error))
    );
  });
  return () => {
    disposed = true;
    unsubscribe();
    void listen.then((stop) => { stop(); });
  };
}

async function respond(action: AuthoringAction) {
  if (action.type === "binding") {
    const { callEditor, describeEditor } = await import("./editorBindings");
    if (action.arguments === null) return describeEditor(action.name);
    if (action.name === null) throw Error("Choose an editor binding.");
    return callEditor(action.name, JSON.parse(action.arguments));
  }
  const { snapshot, guiRequest: request, guiDocument, guiDocumentRevision, guiEditPending } = useAppStore.getState();
  const ui = useDocumentUi.getState();
  if (snapshot === null) throw new Error("The editor is starting.");
  const base = { project: snapshot.projectRoot, activeFile: snapshot.activeFile, health: snapshot.projectHealth,
    pendingSaves: snapshot.pendingSaves, history: snapshot.history, playhead: snapshot.audioTransport };
  if (guiDocument?.type !== "sequence" || request === null || ui.key === null) {
    if (action.type === "context") return { ...base, sequence: null };
    throw new Error("Open a sequence in the GUI first.");
  }
  if (guiEditPending || guiDocumentRevision !== request.projectRevision || snapshot.projectRevision !== request.projectRevision ||
      snapshot.projectHealth !== "ready" || request.path !== snapshot.activeFile) {
    throw new Error("The active sequence is not ready. Refresh context.");
  }
  const document = guiDocument.document;
  const selection = reconcileSequenceSelection(document, ui.selection);
  const ids = selection?.type === "clips" ? selection.ids : [];
  const current = revision();
  if (action.type === "context") {
    const selected = new Set(ids);
    const range = action.range;
    const clips = document.clips.filter(({ id, placement }) => selected.has(id) ||
      (range !== null && placement.type === "timed" && placement.startSeconds < range.endSeconds &&
        placement.startSeconds + placement.durationSeconds > range.startSeconds));
    const effectIds = clips.filter((clip) => clip.content.type === "effect" && selected.has(clip.id)).map((clip) => clip.id);
    const details = effectIds.length > 0 ? await commands.getSequenceClipDetails(request, effectIds) : null;
    if (current !== revision() || (details !== null && details.projectRevision !== request.projectRevision)) {
      throw new Error("The sequence changed while reading. Refresh context.");
    }
    return { ...base, revision: current, sequence: request, selection, focus: ui.focus ?? singleSelectionFocus(selection),
      graphOpen: ui.graphOpen, visible: timelineWindow, activeMarks: ui.activeMarks, visibleMarks: [...ui.visibleMarks],
      durationSeconds: document.durationSeconds, frameRate: document.frameRate, derivedData: document.derivedData,
      layers: document.layers, clipCount: document.clips.length, clips, parameters: details?.details ?? [],
      marks: document.markCollections.map(({ id, name, marksSeconds }) => ({ id, name, count: marksSeconds.length,
        times: range === null ? undefined : marksSeconds.filter((time) => time >= range.startSeconds && time < range.endSeconds) })),
      effects: action.effects ? document.effectDefinitions : undefined, graph: action.graph ? document.compositionGraph : undefined };
  }
  if (action.type === "preview") {
    return [snapshot.projectEpoch, request, previewAppearance(snapshot.settings), action.export ?? { type: "frame", atSeconds: snapshot.audioTransport.positionSeconds }];
  }
  if (action.revision !== current) throw new Error("Stale sequence or selection. Refresh context.");
  if (action.type === "select") {
    const available = new Set(document.clips.map(({ id }) => id));
    if (action.ids.some((id) => !available.has(id))) throw new Error("Unknown clip ID.");
    const next = action.ids.length === 0 ? null : { type: "clips" as const, ids: [...new Set(action.ids)] };
    setDocumentUi({ selection: next, focus: null, bindingChooser: null });
    return { revision: revision(), selection: next };
  }
  if (action.type !== "edit" && ids.length === 0) throw new Error("Select one or more clips.");
  const edits: GuiEdit[] = action.type === "edit" ? action.edits : action.type === "move"
    ? [{ type: "sequence", edit: { type: "moveClips", ids, timeDeltaSeconds: action.seconds, anchorLane: 0, laneDelta: 0 } }]
    : [{ type: "put", sites: ids.map((id) => ({ object: null, member: { type: "clip", id }, field: { type: "param", name: action.name } })),
      value: { type: "param", value: action.value } }];
  const before = generation;
  const result = await runGuiEditCommand((origin) => commands.applyGuiBatch(snapshot.projectEpoch, origin, edits), request);
  if (result === null) throw new Error(useAppStore.getState().refusedEdit?.message ?? "Editor changed. Refresh context before retrying.");
  if (generation === before && result.selection !== null) setDocumentUi({ selection: result.selection, focus: null });
  return { revision: revision(), created: result.created, history: result.snapshot.history };
}
