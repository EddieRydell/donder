import { create } from "zustand";
import { commands, errorMessage, events } from "./api";
import type { AppSnapshot, GuiDocument, GuiDocumentRequest, GuiEditResult, GuiEditUpdate, GuiProblem, RestoreState } from "./types";
import { sameGuiDocument } from "./snapshotState";
import { setDocumentUi } from "./ui/gui/documentUi";

export type AppStaticSnapshot = AppSnapshot;
type Failure = "command" | "menu" | "language" | "sync";
type Parent = { request: GuiDocumentRequest };
type PendingText = { epoch: string; path: string; text: string };
type AppStore = {
  snapshot: AppSnapshot | null;
  staticSnapshot: AppStaticSnapshot | null;
  transportSerial: number;
  guiDocument: GuiDocument | null;
  guiDocumentRevision: string | null;
  guiRequest: GuiDocumentRequest | null;
  guiParents: Parent[];
  guiEditPending: boolean;
  guiHistoryRevision: number;
  guiResetRevision: number;
  refusedEdit: GuiProblem | null;
  refusedEditClaims: number;
  editConfirmation: { changes: string[]; decide: (approve: boolean) => void } | null;
  restoreState: RestoreState | null;
  documentEditsPending: boolean;
  failedDocumentSync: PendingText | null;
  textReload: number;
  failures: Partial<Record<Failure, string>>;
  setSnapshot: (snapshot: AppSnapshot, parents?: Parent[]) => void;
  setGuiDocument: (document: GuiDocument | null) => void;
  reportFailure: (kind: Failure, message: string | null) => void;
  hydrate: () => Promise<void>;
  bumpGuiHistory: () => void;
  resetGuiLocalState: () => void;
};

export const useAppStore = create<AppStore>((set) => ({
  snapshot: null, staticSnapshot: null, transportSerial: -1, guiRequest: null, guiDocument: null, guiDocumentRevision: null,
  guiEditPending: false, guiParents: [], guiResetRevision: 0, guiHistoryRevision: 0,
  restoreState: null, refusedEdit: null, refusedEditClaims: 0, editConfirmation: null,
  documentEditsPending: false, failedDocumentSync: null, textReload: 0, failures: {},
  async hydrate() {
    try { await runSnapshotCommand(commands.current); } catch { /* displayed in the app */ }
  },
  reportFailure: (kind, message) => { set((state) => {
    const failures = { ...state.failures };
    if (message === null) Reflect.deleteProperty(failures, kind);
    else failures[kind] = message;
    return { failures };
  }); },
  setSnapshot: (snapshot, parents) => { set((state) => {
    if (state.snapshot !== null && snapshot.serial <= state.snapshot.serial) return state;
    const switched = state.snapshot?.projectEpoch !== snapshot.projectEpoch;
    const same = !switched && sameGuiDocument(snapshot.guiRequest, state.guiRequest);
    const guiRequest = same && snapshot.guiRequest?.projectRevision === state.guiRequest?.projectRevision
      ? state.guiRequest : snapshot.guiRequest;
    return {
      snapshot: state.snapshot !== null && snapshot.serial < state.transportSerial
        ? { ...snapshot, audioTransport: state.snapshot.audioTransport } : snapshot,
      staticSnapshot: snapshot, guiRequest,
      transportSerial: Math.max(snapshot.serial, state.transportSerial),
      guiParents: switched ? [] : parents ?? (same ? state.guiParents : []),
      restoreState: switched ? snapshot.restoreState : state.restoreState,
      ...(same ? {} : {
        guiDocument: null, guiDocumentRevision: null, refusedEdit: null,
        guiResetRevision: state.guiResetRevision + 1
      })
    };
  }); },
  setGuiDocument: (guiDocument) => { set((state) => ({
    guiDocument, guiDocumentRevision: guiDocument === null ? null : state.guiRequest?.projectRevision ?? null
  })); },
  resetGuiLocalState: () => { set((s) => ({ guiResetRevision: s.guiResetRevision + 1, refusedEdit: null })); },
  bumpGuiHistory: () => { set((s) => ({ guiHistoryRevision: s.guiHistoryRevision + 1, refusedEdit: null })); }
}));

const app = useAppStore.getState;
export const useStaticAppSnapshot = () => useAppStore((s) => s.staticSnapshot);
export const showRefusedEdit = (refusedEdit: GuiProblem) => { useAppStore.setState({ refusedEdit }); };

export async function subscribeToSnapshots() {
  const offState = await events.appChanged.listen(() => {
    void commands.current().then((snapshot) => { app().setSnapshot(snapshot); })
      .catch((error: unknown) => { app().reportFailure("command", errorMessage(error)); });
  });
  const offAudio = await events.transportChanged.listen(({ payload: { serial, transport } }) => {
    useAppStore.setState((state) => state.snapshot === null || serial <= state.transportSerial ? state : { transportSerial: serial, snapshot: { ...state.snapshot, audioTransport: transport } });
  });
  return () => { offAudio(); offState(); };
}

export async function runSnapshotCommand(command: () => Promise<AppSnapshot>, options?: { nested?: boolean; depth?: number }) {
  try {
    const { guiParents, guiRequest } = app();
    const snapshot = await command();
    const parents = options?.depth !== undefined ? guiParents.slice(0, options.depth) :
      options?.nested === true && guiRequest !== null && !sameGuiDocument(guiRequest, snapshot.guiRequest)
        ? [...guiParents, { request: guiRequest }] : undefined;
    app().setSnapshot(snapshot, parents);
    app().reportFailure("command", null);
    return snapshot;
  } catch (error) {
    app().reportFailure("command", errorMessage(error));
    throw error;
  }
}

export function openGuiParent(depth: number) {
  const parent = app().guiParents[depth];
  if (parent !== undefined) void runSnapshotCommand(() => commands.openObject(parent.request), { depth });
}

// Selection, cut/paste and data changes share the order in which the user
// issued them. An operation must still refer to the same document on dequeue.
let ordered = Promise.resolve();
export function orderAuthoring<T>(work: () => Promise<T>): Promise<T> {
  const result = ordered.then(work);
  ordered = result.then(() => undefined, () => undefined);
  return result;
}
let pending = 0;

// A selection changes the attachment token, never the meaning of document-local ids.
const selectionRevisions = new Set<string>();
export function acceptSelection(snapshot: AppSnapshot, request: GuiDocumentRequest) {
  const state = app();
  if (state.guiRequest !== request || !sameGuiDocument(snapshot.guiRequest, request)) return;
  if (snapshot.projectRevision !== request.projectRevision) selectionRevisions.add(request.projectRevision);
  state.setSnapshot(snapshot);
  if (state.guiDocument !== null && app().snapshot?.projectRevision === snapshot.projectRevision) state.setGuiDocument(state.guiDocument);
}
useAppStore.subscribe((state, previous) => {
  const old = previous.guiRequest;
  if (old !== null && old !== state.guiRequest && !selectionRevisions.has(old.projectRevision)) selectionRevisions.clear();
});

export function runGuiEditCommand(command: (request: GuiDocumentRequest) => Promise<GuiEditResult>,
  origin = app().guiRequest): Promise<GuiEditUpdate | null> {
  const epoch = app().snapshot?.projectEpoch;
  pending++;
  useAppStore.setState({ guiEditPending: true, refusedEdit: null });
  return orderAuthoring(async () => {
    try {
      const request = app().guiRequest;
      if (request === null || origin === null || (origin.projectRevision !== request.projectRevision && !selectionRevisions.has(origin.projectRevision)) || !sameGuiDocument(request, origin) || epoch !== app().snapshot?.projectEpoch) {
        throw new Error("The document changed before the edit could be applied.");
      }
      let result = await command(request);
      while (result.type === "confirm") {
        const { token, changes } = result;
        const approve = await new Promise<boolean>((decide) => { useAppStore.setState({ editConfirmation: { changes, decide } }); });
        useAppStore.setState({ editConfirmation: null });
        result = await commands.confirmEdit(token, approve);
      }
      if (result.type === "refused") { showRefusedEdit(result.problem); return null; }
      if (result.type === "canceled") return null;
      const { snapshot, change, selection } = result.update;
      app().setSnapshot(snapshot);
      if (app().snapshot?.projectRevision === snapshot.projectRevision && sameGuiDocument(app().guiRequest, snapshot.guiRequest)) {
        if (change.type === "document") app().setGuiDocument(change.document);
        if (selection !== null) setDocumentUi({ selection });
      }
      return result.update;
    } catch (error) {
      showRefusedEdit({ site: null, message: errorMessage(error) });
      return null;
    } finally {
      pending--;
      useAppStore.setState({ guiEditPending: pending !== 0 });
    }
  });
}

const revisions = new Map<string, string>();
const buffered = new Map<string, PendingText>();
const key = (epoch: string, path: string) => JSON.stringify([epoch, path]);
let writing: Promise<void> | null = null;

async function drainText() {
  while (buffered.size > 0) {
    const entry = buffered.entries().next().value;
    if (entry === undefined) break;
    const [id, value] = entry;
    const { epoch, path, text } = value;
    try {
      const revision = revisions.get(id);
      if (revision === undefined) throw new Error("Load the document before editing.");
      const snapshot = await commands.updateDocument(epoch, path, revision, text);
      const active = snapshot.activeBuffer;
      const version = active?.path === path ? active.documentRevision : (await commands.documentText(epoch, path)).documentRevision;
      revisions.set(id, version);
      if (buffered.get(id) === value) buffered.delete(id);
      app().setSnapshot(snapshot);
      app().reportFailure("sync", null);
    } catch (error) {
      app().reportFailure("sync", errorMessage(error));
      useAppStore.setState({ failedDocumentSync: buffered.get(id) ?? value });
      break;
    }
  }
}
function writeText() {
  if (writing === null && app().failedDocumentSync === null) {
    writing = drainText().finally(() => {
      writing = null;
      useAppStore.setState({ documentEditsPending: buffered.size !== 0 });
      if (buffered.size !== 0 && app().failedDocumentSync === null) writeText();
    });
  }
}
export const documentSync = {
  revision: (epoch: string, path: string) => revisions.get(key(epoch, path)) ?? null,
  loaded(epoch: string, path: string, revision: string) { revisions.set(key(epoch, path), revision); },
  pending: (epoch: string, path: string) => buffered.has(key(epoch, path)),
  queue(epoch: string, path: string, text: string) {
    buffered.set(key(epoch, path), { epoch, path, text });
    useAppStore.setState({ documentEditsPending: true });
    writeText();
  },
  async flush() {
    while (writing !== null) await writing;
    if (buffered.size !== 0) throw new Error("Resolve the unsaved document before continuing.");
  }
};

export async function resolveDocumentSyncFailure(keep: boolean) {
  const failed = app().failedDocumentSync;
  if (failed === null) return;
  const { epoch, path } = failed;
  try {
    const id = key(epoch, path);
    const current = await commands.documentText(epoch, path);
    if (keep) revisions.set(id, current.documentRevision);
    else {
      buffered.delete(id);
      revisions.set(id, "discarded");
      app().setSnapshot(await commands.current());
    }
    app().reportFailure("sync", null);
    useAppStore.setState((s) => ({ failedDocumentSync: null, textReload: s.textReload + 1 }));
    writeText();
  } catch (error) { app().reportFailure("sync", errorMessage(error)); }
}
