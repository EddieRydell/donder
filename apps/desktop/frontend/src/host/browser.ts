import { browserRasters } from "./browserRasters";
import { useProjectLaunch, useWebsiteControls } from "./controls";
import type { Commands, Events } from "./contract";
import type { BrowserEditor, Website, WebsiteAction } from "./website";
import type {
  AppSnapshot,
  AppSettings,
  DocumentDescriptor,
  EditorTab,
  GuiDocument,
  GuiDocumentRequest,
  GuiEdit,
  GuiEditUpdate,
  ProjectRestoreState,
  WorkspaceLayoutState,
  WorkspaceEntry,
  DocumentTextEdit,
  TextPosition
} from "../generated/bindings";
import { BrowserEngine } from "./engine";
import { browserAudio } from "./browserAudio";
import { objectViewKey } from "../workspace/guiIdentity";
export { convertFileSrc } from "./browserAudio";
export { ACCESS_POINT_PASSWORD } from "../generated/bindings";

export const desktop = false;
export function exportChannel(onmessage: (progress: import("../types").ExportProgress) => void) {
  return { onmessage };
}
export const appWindow = null;

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

import { BrowserFiles, changedPaths, type Tree } from "./browserFiles";
type Project = Tree & {
  revision: string;
  canUndo: boolean;
  canRedo: boolean;
  entries: WorkspaceEntry[];
  descriptors: Record<string, DocumentDescriptor>;
  settings: AppSettings;
  layout: WorkspaceLayoutState;
};
type Change = Pick<GuiEditUpdate, "change"> & Partial<Pick<GuiEditUpdate, "selection" | "created">>;
const engine = new BrowserEngine();
const workspace = new BrowserFiles(engine);
const bus = new EventTarget();
function eventPort(name: string) {
  return {
    listen: (receive: (event: Event) => void) => {
      const handler = (event: Event) => {
        receive(event);
      };
      bus.addEventListener(name, handler);
      return Promise.resolve(() => {
        bus.removeEventListener(name, handler);
      });
    }
  };
}
export const events = Object.fromEntries(
  [
    "languageServerMessage",
    "appSnapshotChanged",
    "audioTransportChanged",
    "previewWindowChanged",
    "liveOutputChanged"
  ].map((name) => [name, eventPort(name)])
) as unknown as Events;
function emit(name: string, payload: unknown) {
  bus.dispatchEvent(Object.assign(new Event(name), { payload }));
}
import { PREVIEW_APPEARANCE } from "../previewAppearance";
let appearance = PREVIEW_APPEARANCE;
let previewOpen = false;
export const previewHost = {
  engine,
  appearance: () => appearance,
  current: () => ({ name: sequence, revision: version, seconds: audio.current().positionSeconds }),
  close: () => {
    previewOpen = false;
    publish();
  }
};
let website: Website;
let session: Project;
let settings: AppSettings;
let layout: WorkspaceLayoutState;
let explorer = { expandedPaths: [] as string[] };
const restore: ProjectRestoreState = {
  editorStates: {},
  sequenceViewports: {},
  spatialViews: {},
  graphViews: {},
  collapsedGroupPaths: [],
  projectSections: {}
};
let active: string | null = null;
let sequence: string | null = null;
const paths: string[] = [];
let loaded = false;
let stateRevision = 0;
let version = 1;
let saved: Tree;
let title: string | null = null;
export function projectLabel() {
  return title ?? "Local draft";
}
export function cloudSaved() { return title !== null; }
const revisions = new Map<string, number>();
const drafts = new Map<string, string>();
let diagnostics: AppSnapshot["diagnostics"] = [];
let status = "Changes stay in this tab until saved.";
let readyResolve: () => void;
const ready = new Promise<void>((resolve) => {
  readyResolve = resolve;
});
const audio = browserAudio((transport) => {
  emit("audioTransportChanged", { transport });
}, getSnapshot);

function tab(path: string): EditorTab {
  const dirty = drafts.has(path) || session.files[path] !== saved.files[path];
  const documentRevision = revisions.get(path) ?? 1;
  return {
    path,
    name: path.split("/").pop() ?? path,
    syntax: path.endsWith(".data.donder") ? "data" : "script",
    dirty,
    documentRevision,
    savedRevision: dirty ? 0 : documentRevision,
    saveState: { type: dirty ? "dirty" : "saved" },
    externalState: "current"
  };
}
function snapshot(): AppSnapshot {
  const tabs = paths.map(tab);
  return {
    stateRevision: ++stateRevision,
    projectEpoch: 1,
    projectRevision: version,
    projectRoot: "/project",
    settings,
    workspaceLayout: layout,
    workspaceExplorer: explorer,
    projectHealth: drafts.size === 0 ? "ready" : "invalid",
    projectEntries: session.entries,
    tabs,
    pendingSaves: [...new Set([...changedPaths(saved, session), ...drafts.keys()])].map((path) => ({
      path,
      state: suspended ? { type: "failed", message: status } : { type: saving === null ? "dirty" : "saving" }
    })),
    activeFile: active,
    activeBuffer: tabs.find((t) => t.path === active) ?? null,
    activeDocumentDescriptor: active === null ? null : (session.descriptors[active] ?? null),
    scriptImpact: null,
    diagnostics,
    status,
    renderError: null,
    previewError: null,
    previewOpen,
    audioTransport: audio.current(),
    liveOutput: {
      enabled: false,
      state: "disabled",
      generation: 0,
      activeControllerCount: 0,
      activeUniverseCount: 0,
      controllers: [],
      lastError: null
    },
    devices: [],
    history: { canUndo: session.canUndo && drafts.size === 0, canRedo: session.canRedo && drafts.size === 0 }
  };
}
async function getSnapshot() {
  await ready;
  return snapshot();
}
function publish() {
  emit("appSnapshotChanged", { snapshot: snapshot() });
}
function dirty() {
  return drafts.size > 0 || changedPaths(saved, session).length > 0;
}
window.addEventListener("beforeunload", (event) => {
  if (loaded && dirty()) event.preventDefault();
});
function checkDrafts() {
  if (drafts.size > 0) throw Error("Correct the source errors first. Your edits are still in this tab.");
}

// Coalesce edits locally. Demo and folder drafts need an explicit first save.
const idleDelay = 15000;
const minimumInterval = 60000;
let timer: number | undefined;
let lastWrite = 0;
let saving: Promise<void> | null = null;
let suspended = false;
function schedule() {
  window.clearTimeout(timer);
  if (title === null || !settings.autosaveProjectEdits || suspended || saving !== null || drafts.size > 0 || !dirty())
    return;
  timer = window.setTimeout(
    () => {
      void save(false, true).catch(() => {
        publish();
      });
    },
    Math.max(idleDelay, lastWrite + minimumInterval - Date.now())
  );
}
async function save(asNew = false, automatic = false, name?: string) {
  if (saving !== null) await saving;
  checkDrafts();
  if (!asNew && title !== null && !dirty()) return snapshot();
  window.clearTimeout(timer);
  const files = session;
  status = "Saving...";
  saving = website
    .save(workspace.snapshot(files), asNew, name)
    .then((name) => {
      saved = files;
      title = name;
      lastWrite = Date.now();
      suspended = false;
      status = dirty() ? "Unsaved changes" : automatic ? "Autosaved" : "Saved";
    })
    .catch((error: unknown) => {
      suspended = true;
      status = "Save paused. " + messageOf(error);
      throw error;
    })
    .finally(() => {
      saving = null;
      schedule();
      publish();
    });
  publish();
  await saving;
  return snapshot();
}

function accept(next: Project, committed?: Map<string, string>) {
  // Reverting an invalid draft can restore the last good text byte for byte.
  // The language server still needs a new revision to retire its diagnostics.
  if ((committed !== undefined && drafts.size > 0) || changedPaths(session, next).length > 0) {
    diagnostics = [];
    version++;
    for (const [path, text] of Object.entries(next.files)) {
      if (drafts.has(path) || session.files[path] !== text) revisions.set(path, version);
    }
    for (const path of [...paths]) if (next.files[path] === undefined) paths.splice(paths.indexOf(path), 1);
    if (active !== null && next.files[active] === undefined) active = paths[0] ?? null;
  }
  if (committed !== undefined) for (const [path, text] of committed) if (drafts.get(path) === text) drafts.delete(path);
  session = next;
  status = dirty() ? "Unsaved changes" : title === null ? "Changes stay in this tab until saved." : "Saved";
  schedule();
}
function stale(request: GuiDocumentRequest) {
  if (request.projectRevision !== version) throw Error("This document changed. Try again.");
}
function decorate(document: GuiDocument) {
  if (document.type === "sequence") workspace.resolveAudio(session, document.document);
  return document;
}
async function inspect(request: GuiDocumentRequest) {
  stale(request);
  return decorate(await engine.call<GuiDocument>({ type: "inspect", request }));
}
async function edit(request: GuiDocumentRequest, edits?: GuiEdit[]): Promise<GuiEditUpdate> {
  checkDrafts();
  stale(request);
  const next = await engine.call<Project & { result: Change }>({
    type: edits === undefined ? "confirm" : "edit",
    request,
    edits,
    revision: session.revision
  });
  const { change, created, selection } = next.result;
  if (change.type === "document") {
    accept(next);
    decorate(change.document);
  }
  return { snapshot: snapshot(), change, created: created ?? [], selection: selection ?? null };
}
async function history(type: "undo" | "redo") {
  checkDrafts();
  accept(await engine.call<Project>({ type }));
  return snapshot();
}

function applyText(text: string, changes: DocumentTextEdit[][]) {
  for (const batch of changes) {
    const starts = [0];
    for (let i = 0; i < text.length; i++) if (text[i] === "\n") starts.push(i + 1);
    const offset = (pos: TextPosition) => {
      const start = starts[pos.line];
      if (start === undefined) throw Error("Invalid line.");
      return start + pos.character;
    };
    for (const change of [...batch].sort((a, b) => offset(b.range.start) - offset(a.range.start))) {
      text = text.slice(0, offset(change.range.start)) + change.text + text.slice(offset(change.range.end));
    }
  }
  return text;
}
const updateDocument: Commands["updateDocument"] = async (update) => {
  const path = update.path;
  if (update.expectedDocumentRevision !== tab(path).documentRevision)
    throw Error("This file changed. Reload it before editing.");
  drafts.set(path, applyText(drafts.get(path) ?? session.files[path] ?? "", update.changes));
  const committed = new Map(drafts);
  const changes = Array.from(committed, ([path, text]) => ({ type: "replace", path, text }));
  try {
    const next = await engine.call<Project>({
      type: "tool",
      name: "edit_sources",
      args: { revision: session.revision, changes }
    });
    accept(next, committed);
  } catch (error) {
    revisions.set(path, ++version);
    status = String(error);
    schedule();
  }
  return snapshot();
};

function open(path: string) {
  if (session.files[path] === undefined) throw Error("Unknown source.");
  if (!paths.includes(path)) paths.push(path);
  active = path;
  return snapshot();
}
export async function websiteAction(name: WebsiteAction) {
  try {
    if (name === "saveAs") {
      await save(true, false, "");
      return;
    }
    if (name === "projects") {
      await website.openCloudProject("", "");
      return;
    }
    if (name === "saveCopy") checkDrafts();
    website.action(name, workspace.snapshot(session));
  } catch (error) {
    website.report(messageOf(error));
  }
}
const chooseSequenceAudio: Commands["chooseSequenceAudio"] = async (request) => {
  const path = await workspace.choose(session, "audio");
  if (path !== null)
    return edit(request, [
      {
        type: "put",
        sites: [{ object: null, member: null, field: { type: "audio" } }],
        value: { type: "optionalText", text: path }
      }
    ]);
  const doc = await inspect(request);
  return { snapshot: snapshot(), change: { type: "document", document: doc }, created: [], selection: null };
};

function file<T>(operation: string, path: string, target = "") {
  checkDrafts();
  return engine.call<T>({ type: "file", operation, path, target, revision: session.revision });
}
async function mutate(operation: string, path: string, target = "") {
  const next = await file<Project>(operation, path, target);
  if (operation === "move") {
    const remap = (old: string) => (old === path || old.startsWith(path + "/") ? target + old.slice(path.length) : old);
    paths.splice(0, paths.length, ...paths.map(remap));
    if (active !== null) active = remap(active);
    explorer.expandedPaths = explorer.expandedPaths.map(remap);
  }
  accept(next);
  return operation === "create" ? open(path) : snapshot();
}
const child = (parent: string, name: string) => (parent === "" ? name : parent + "/" + name);
let clipboard = "";
async function clip(request: GuiDocumentRequest, operation: string, data: unknown): Promise<GuiEditUpdate> {
  checkDrafts();
  stale(request);
  const next = await engine.call<Project & { result: Change & { text: string | null } }>({
    type: "clipboard",
    operation,
    request,
    data,
    text: clipboard
  });
  const { text, change, selection } = next.result;
  if (text !== null) clipboard = text;
  if (operation !== "copy") accept(next);
  if (change.type === "document") decorate(change.document);
  return { snapshot: snapshot(), selection: selection ?? null, change, created: [] };
}
async function download(request: GuiDocumentRequest, extension: string, message: Record<string, unknown>) {
  checkDrafts();
  stale(request);
  const bytes = await engine.call<Uint8Array<ArrayBuffer>>({ ...message, request });
  const name = request.objectKey + "." + extension;
  await website.download(name, bytes);
  return name;
}
// Pin one compiled show for the lifetime of the download. Each read crosses
// the worker boundary once and lets other editor requests run between chunks.
const exportFseqFile: Commands["exportFseqFile"] = async (request, outputs, step, progress) => {
  checkDrafts();
  stale(request);
  progress.onmessage({ stage: "preparing" });
  const name = request.objectKey + ".fseq";
  const { header, channels, frames } = await engine.call<{
    header: Uint8Array<ArrayBuffer>;
    channels: number;
    frames: number;
  }>({ type: "startFseq", request, outputs, step });
  try {
    let sentHeader = false;
    let completed = 0;
    await website.download(name, {
      size: header.byteLength + channels * frames,
      async read() {
        if (!sentHeader) {
          sentHeader = true;
          progress.onmessage({ stage: "rendering", completed, total: frames });
          return header;
        }
        const chunk = await engine.call<Uint8Array<ArrayBuffer>>({ type: "readFseq" });
        completed += chunk.byteLength / channels;
        progress.onmessage({ stage: "rendering", completed, total: frames });
        return chunk;
      }
    });
    return name;
  } finally {
    await engine.call({ type: "closeFseq" });
  }
};

const handlers: Partial<Commands> = {
  ...audio.commands,
  listCloudProjects: () => website.listCloudProjects(),
  openCloudProject: (projectId, versionId) => website.openCloudProject(projectId, versionId),
  importProjectZip: (name, file) => website.importProjectZip(name, file),
  saveToCloud: async (name) => { await save(true, false, name.trim()); },
  chooseImageFile: () => workspace.choose(session, "images"),
  chooseFontFile: () => workspace.choose(session, "fonts"),
  searchProject: (request) => engine.call({ type: "search", request, drafts: Object.fromEntries(drafts) }),
  includeDocument: (_epoch, inclusion) => mutate("include", "project.data.donder", JSON.stringify(inclusion)),
  createFile: (parent, name) => mutate("create", child(parent, name)),
  createDirectory: (parent, name) => mutate("mkdir", child(parent, name)),
  deletePath: (path) => mutate("delete", path),
  planDeletePath: (path) => file("planDelete", path),
  planWorkspacePathChange: async (request) => {
    if (request.projectRevision !== version) throw Error("Project changed.");
    const { structural, ...impact } = await file<{
      structural: boolean;
      documents: string[];
      assets: string[];
      imports: string[];
    }>("plan", request.source, request.destination);
    return {
      request,
      structural,
      impact: {
        ...impact,
        openFiles: paths.filter((path) => path === request.source || path.startsWith(request.source + "/")),
        persistedState: []
      }
    };
  },
  applyWorkspacePathChange: async (request) => {
    if (request.projectRevision !== version) throw Error("Project changed.");
    return mutate("move", request.source, request.destination);
  },
  copySequenceSelection: (request, data) => clip(request, "copy", data),
  cutSequenceSelection: (request, data) => clip(request, "cut", data),
  pasteSequence: (request, data) => clip(request, "paste", data),
  detectSequenceBeats: (request) => engine.call({ type: "beats", request }),
  previewAudioCurve: (request, settings, clip) => engine.call({ type: "curve", request, settings, clip }),
  getSequenceAudioVisualization: (() => {
    let urls: string[] = [];
    return async (request, includeSpectrogram) => {
      const bytes = await engine.call<Uint8Array<ArrayBuffer>>({
        type: "audioVisualization",
        request,
        includeSpectrogram
      });
      for (const url of urls) URL.revokeObjectURL(url);
      urls = [];
      const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
      const durationSeconds = view.getFloat64(0, true);
      const wavLen = view.getUint32(8, true);
      const spcLen = view.getUint32(12, true);
      const waveformToken = URL.createObjectURL(new Blob([bytes.subarray(16, 16 + wavLen)]));
      urls.push(waveformToken);
      let spectrogramToken: string | null = null;
      if (spcLen > 0) {
        spectrogramToken = URL.createObjectURL(new Blob([bytes.subarray(16 + wavLen, 16 + wavLen + spcLen)]));
        urls.push(spectrogramToken);
      }
      return { durationSeconds, waveformToken, spectrogramToken };
    };
  })(),
  sequenceExportOptions: (request) => engine.call({ type: "options", request }),
  exportShowFile: (request, outputs) => download(request, "dondershow", { type: "export", outputs }),
  exportFseqFile,
  exportPreviewFile: async (request, appearance, options) => {
    if (options.type !== "frame") throw Error("Use desktop for video exports.");
    return download(request, "png", {
      type: "frame",
      name: request.objectKey,
      appearance,
      revision: version,
      seconds: options.atSeconds,
      view: [1920, 1080, 0, 0, 0]
    });
  },
  ...browserRasters(
    engine,
    () => settings.clipRaster.maxRows,
    () => version
  ),
  toggleProjectTree: () => {
    layout = { ...layout, sidebarCollapsed: !layout.sidebarCollapsed };
    return getSnapshot();
  },
  getSnapshot,
  setPreviewAppearance: (next) => {
    appearance = next;
    return getSnapshot();
  },
  setPreviewWindowOpen: (open) => {
    previewOpen = open;
    return getSnapshot();
  },
  finishCompositionGraphEditing: getSnapshot,
  getRestoredViewState: () => Promise.resolve(restore),
  updateAppSettings: (next) => {
    settings = next;
    schedule();
    return getSnapshot();
  },
  setEditorViewMode: (mode) => {
    settings = { ...settings, editorViewMode: mode };
    return getSnapshot();
  },
  saveViewState: (update) => {
    switch (update.type) {
      case "workspaceLayout":
        layout = update.state;
        break;
      case "workspaceExplorer":
        explorer = update.state;
        break;
      case "editor":
        restore.editorStates[update.state.path] = update.state.state;
        break;
      case "graph":
        restore.graphViews[objectViewKey(update.state)] = update.state.state;
        break;
      case "spatial":
        restore.spatialViews[objectViewKey(update.state)] = update.state.state;
        break;
      case "sequenceViewport":
        restore.sequenceViewports[objectViewKey(update.state)] = update.state.state;
        break;
      case "collapsedGroupPaths":
        restore.collapsedGroupPaths = update.state;
        break;
      case "projectSections":
        restore.projectSections = update.state;
        break;
    }
    return getSnapshot();
  },
  openFile: (path) => Promise.resolve(open(path)),
  openProjectDialog: async () => {
    await websiteAction("open");
    return null;
  },
  moveTab: (path, index) => {
    if (paths.includes(path)) {
      paths.splice(paths.indexOf(path), 1);
      paths.splice(index, 0, path);
    }
    return getSnapshot();
  },
  resolveGuiSource: (path, objectKey) => Promise.resolve({ path, objectKey, projectRevision: version }),
  documentText: (_epoch, path) =>
    Promise.resolve({
      text: drafts.get(path) ?? session.files[path] ?? "",
      documentRevision: tab(path).documentRevision
    }),
  updateDocument,
  languageServerSend: async (message) => {
    const revision = version;
    const { messages, diagnostics: reported } = await engine.call<{
      messages: unknown[];
      diagnostics: AppSnapshot["diagnostics"] | null;
    }>({
      type: "language",
      message,
      version,
      drafts: Object.fromEntries(drafts)
    });
    if (revision === version && reported !== null) {
      diagnostics = reported;
      publish();
    }
    for (const reply of messages) emit("languageServerMessage", { message: JSON.stringify(reply) });
    return null;
  },
  applyTextEdits: async (_epoch, edits) => {
    const changes = new Map(drafts);
    for (const edit of edits) {
      const url = new URL(edit.uri);
      const path = decodeURIComponent(url.pathname);
      if (url.protocol !== "file:" || url.host !== "" || !path.startsWith("/project/"))
        throw Error("Edit outside this project.");
      const relative = path.slice("/project/".length);
      const text = changes.get(relative) ?? session.files[relative];
      if (text === undefined) throw Error("Unknown document.");
      changes.set(relative, applyText(text, [edit.edits]));
    }
    const next = await engine.call<Project>({
      type: "tool",
      name: "edit_sources",
      args: {
        revision: session.revision,
        changes: Array.from(changes, ([path, text]) => ({ type: "replace", path, text }))
      }
    });
    accept(next, changes);
    return snapshot();
  },
  saveAll: () => save(),
  chooseProfileDirectory: () => workspace.chooseProfile(),
  requestTransition: async ({ transition, projectEpoch, projectRevision }) => {
    if (projectEpoch !== 1 || projectRevision !== version) throw Error("Project changed. Refresh the snapshot.");
    if (transition.type === "createProject" || transition.type === "importProject") {
      if (saving !== null) await saving;
      if (dirty() && !website.confirmReplace()) throw Error("Opening cancelled.");
      const created = await workspace.create(
        transition.directoryName,
        transition.initialColor,
        transition.type === "importProject" ? transition.sequenceFiles : undefined
      );
      await website.replace(created, transition.directoryName);
      window.clearTimeout(timer);
    } else if (transition.type === "closeFile") {
      if (drafts.has(transition.path)) checkDrafts();
      const index = paths.indexOf(transition.path);
      if (index >= 0) paths.splice(index, 1);
      if (active === transition.path) active = paths[index] ?? paths[index - 1] ?? null;
    } else if (transition.type === "reloadProject") {
      checkDrafts();
      await engine.call({ type: "tool", name: "check_sources", args: {} });
    } else throw Error("Use My projects to open a saved version.");
    return { type: "applied", snapshot: snapshot(), closeApplication: false };
  },
  getGuiDocument: async (request) => {
    const document = await inspect(request);
    if (active === request.path && version === request.projectRevision)
      sequence = document.type === "sequence" ? request.objectKey : null;
    return { request, projectRevision: request.projectRevision, document };
  },
  getSequenceClipDetails: async (request, clipIds) => ({
    projectRevision: request.projectRevision,
    details: await engine.call({ type: "inspect", request, clipIds })
  }),
  matchSequenceClips: (request, query) => engine.call({ type: "inspect", request, query }),
  applyGuiBatch: (_epoch, request, edits) => edit(request, edits),
  applyGuiEdit: (request, change) => edit(request, [change]),
  confirmGuiEdit: (request) => edit(request),
  checkGuiEdit: (request, check) => engine.call({ type: "inspect", request, check }),
  undoActiveEdit: () => history("undo"),
  redoActiveEdit: () => history("redo"),
  chooseSequenceAudio,
  loadSequenceAudio: async (request) => {
    const doc = await inspect(request);
    return audio.load(doc.type === "sequence" ? doc.document : null);
  },
  analyzeProjectRepairs: () => Promise.reject(Error("Project repair requires Donder desktop."))
};
export const commands = new Proxy(handlers, {
  get(target, key: keyof Commands) {
    return target[key] ?? (() => Promise.reject(Error("This action requires Donder desktop.")));
  }
}) as Commands;

// The same-origin website owns storage, sign-in and the ChatGPT connection.
const editor: BrowserEditor = {
  launch(action) { useProjectLaunch.setState({ action }); },
  async canLeave() {
    if (saving !== null) await saving;
    return !dirty() || website.confirmReplace();
  },
  setControls(controls) {
    useWebsiteControls.setState(controls, true);
  },
  async start(host) {
    website = host;
    session = await workspace.mount<Project>(host.files);
    saved = session;
    title = host.title;
    if (title !== null) status = "Opened " + title;
    layout = session.layout;
    settings = session.settings;
    const initial = "sequences/layer_test.data.donder";
    const sequences = Object.keys(session.descriptors).filter(
      (path) => session.descriptors[path]?.guiObjects.some((o) => o.kind === "sequence") === true
    );
    const imported = host.files.assets["import-report.txt"];
    if (imported) status = (await imported.slice(0, 512).text()).split("\n")[0] ?? status;
    const first = imported ? sequences.find(path => path !== "sequences/sequence.data.donder") : undefined;
    open(first ?? (session.files[initial] !== undefined ? initial : sequences[0] ?? "project.data.donder"));
    loaded = true;
    readyResolve();
  },
  async tool(name, args) {
    if (name === "describe_editor" || name === "call_editor") {
      const { callEditor, describeEditor } = await import("../editorBindings");
      const params = args as { name?: string; args?: unknown };
      if (name === "describe_editor") return describeEditor(params.name);
      if (typeof params.name !== "string") throw Error("Choose an editor binding.");
      return callEditor(params.name, params.args ?? {});
    }
    checkDrafts();
    if (name !== "edit_sources") return engine.call({ type: "tool", name, args });
    const next = await engine.call<Project & { result: unknown }>({ type: "tool", name, args });
    accept(next);
    publish();
    return next.result;
  }
};
Object.assign(window, { donder: editor });
