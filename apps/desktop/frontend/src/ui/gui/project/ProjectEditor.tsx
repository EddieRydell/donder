import { Cable, CircuitBoard, Keyboard, LayoutGrid, ListVideo, Play, Plus, Radio, Search, X, type LucideIcon } from "lucide-react";
import { useCallback, useRef, useState, type ReactNode } from "react";
import { commands } from "../../../api";
import { runGuiEditCommand, useAppStore } from "../../../store";
import { THEME_COLORS } from "../../../theme";
import { useProjectSection } from "../../../viewStatePersistence";
import type { GuiEdit, GuiInputControl, GuiInputDriver, GuiObjectRef, ProjectGuiDocument, SetupControllerConfig, SetupControllerPort } from "../../../types";
import { guiObjectKey } from "../../../workspace/guiIdentity";
import { naturalCollator } from "../../../workspace/helpers";
import { navigateToGuiObject, playSequence } from "../../../workspace/navigation";
import { countOf } from "../../count";
import { AddRow, Dialog, Field, IconButton, Section, TextField } from "../../kit";
import { PerformButton } from "../../PerformBar";
import { MemberActions } from "../MemberActions";
import { NameDialog } from "../NameDialog";
import { ControllerForm } from "../controller/ControllerForm";
import { InputDeviceForm } from "../inputDevice/InputDeviceForm";
import { PatchEditor } from "../patch/PatchEditor";

const addSequence = (name: string): GuiEdit =>
  ({ type: "project", edit: { type: "addSequence", initialColor: THEME_COLORS.defaultSequenceColor, name } });
const addConsole = (name: string): GuiEdit =>
  ({ type: "project", edit: { type: "addConsole", initialColor: THEME_COLORS.defaultSequenceColor, name } });

/** The project's overview: its layout and outputs, controllers, input devices, sequences and consoles. */
export function ProjectEditor({ document }: { document: ProjectGuiDocument }) {
  const [outputs, setOutputs] = useState(false);
  if (outputs) return <PatchEditor document={document.outputs} onClose={() => { setOutputs(false); }} />;
  return (
    <main className="project-overview">
      <header className="object-overview-header">
        <div>
          <span className="object-overview-eyebrow">Project</span>
          <h2>{document.objectKey}</h2>
        </div>
        <span>{countOf(document.sequences.length, "sequence")} · {countOf(document.consoles.length, "console")}</span>
      </header>

      <ProjectSection title="Consoles" directory="consoles" create={namedMember("Add console", document.newConsoleName, addConsole)}
        rows={document.consoles.map((source, index) => ({
          name: source.objectKey, source, icon: Radio, action: <PerformButton index={index} />
        }))} />
      <ProjectSection title="Controllers" directory="controllers" create={setupMember("Add controller", (close) =>
        <AddController newName={document.newControllerName} onApplied={close} />)}
        rows={document.controllers.map((controller) => ({
          name: controller.label, source: controller.sourceRef, icon: CircuitBoard,
          detail: controller.config.type === "donder" ? countOf(controller.ports.length, "output") : countOf(controller.config.universes.count, "universe")
        }))} />
      <ProjectSection title="Display" rows={[
        { name: "Layout", source: document.layoutRef, icon: LayoutGrid, deletable: false },
        { name: "Outputs", icon: Cable, detail: countOf(document.outputs.routes.length, "output"), onOpen: () => { setOutputs(true); } }
      ]} />
      <ProjectSection title="Input devices" directory="input_devices" create={setupMember("Add input device", (close) =>
        <AddInputDevice document={document} onApplied={close} />)}
        rows={document.inputDevices.map((device) => ({
          name: device.name, source: device.sourceRef, icon: Keyboard, detail: countOf(device.controls.length, "control")
        }))} />
      <ProjectSection title="Sequences" directory="sequences" create={namedMember("Add sequence", document.newSequenceName, addSequence)}
        rows={document.sequences.map((source) => ({
          name: source.objectKey, source, icon: ListVideo,
          action: <IconButton icon={Play} label={`Play ${source.objectKey}`} onClick={() => void playSequence(source)} />
        }))} />
    </main>
  );
}

type ProjectRow = {
  name: string;
  icon: LucideIcon;
  detail?: string;
  action?: ReactNode;
} & ({ source: GuiObjectRef; deletable?: boolean } | { onOpen: () => void });

type Creation = { label: string; dialog: (close: () => void) => ReactNode };

function namedMember(label: string, initial: string, add: (name: string) => GuiEdit): Creation {
  return { label, dialog: (close) => <NameDialog title={label} action="Add" initial={initial} draft={add}
    submit={(name) => runGuiEditCommand((request) => commands.applyGuiEdit(request, add(name)))}
    onClose={close} /> };
}

function setupMember(label: string, form: (close: () => void) => ReactNode): Creation {
  return { label, dialog: (close) => <Dialog open onOpenChange={(open) => { if (!open) close(); }} title={label} size="md">
    {form(close)}
  </Dialog> };
}

/** Keep actions bound to the original project objects and console indices as the view changes. */
function ProjectSection({ title, directory, rows, create }: { title: string; directory?: string; rows: ProjectRow[]; create?: Creation }) {
  const pending = useAppStore((state) => state.guiEditPending);
  const [open, setOpen] = useProjectSection(title, true);
  const [adding, setAdding] = useState(false);
  const [query, setQuery] = useState<string | null>(null);
  const searchButton = useRef<HTMLButtonElement>(null);
  const searchLabel = `Search ${title.toLowerCase()}`;
  const searching = open && query !== null;
  const terms = (query ?? "").toLowerCase().split(/[_\s-]+/).filter(Boolean);
  const matches = rows.filter(({ name }) => {
    const lower = name.toLowerCase();
    return terms.every((term) => lower.includes(term));
  }).sort((left, right) => naturalCollator.compare(left.name, right.name));
  const count = terms.length === 0 ? rows.length : `${matches.length} / ${rows.length}`;
  const closeSearch = () => {
    setQuery(null);
    searchButton.current?.focus();
  };
  const showSearch = () => {
    setOpen(true);
    setQuery(query ?? "");
  };
  const showAdd = () => {
    setOpen(true);
    setQuery(null);
    setAdding(true);
  };
  return <>
    <Section title={`${title} · ${count}`} open={open} onOpenChange={setOpen} actions={<>
      {rows.length > 0 && <IconButton ref={searchButton} icon={searching ? X : Search}
        label={searching ? `Close ${title.toLowerCase()} search` : searchLabel}
        onClick={searching ? closeSearch : showSearch} />}
      {create !== undefined && (rows.length > 0 || !open) &&
        <IconButton icon={Plus} label={create.label} disabled={pending} onClick={showAdd} />}
    </>}>
      {query !== null && rows.length > 0 &&
        <TextField name={searchLabel} placeholder={searchLabel} live autoFocus value={query} onCommit={setQuery} onCancel={closeSearch} />}
      {rows.length === 0 && create !== undefined && <AddRow label={create.label} disabled={pending} onAdd={showAdd} />}
      {rows.length > 0 && matches.length === 0 && <span className="object-overview-detail" role="status">No matches</span>}
      {directory === undefined || terms.length > 0 ? matches.map(renderRow) :
        <FolderRows folder={groupRows(matches, directory)} path={directory} />}
    </Section>
    {adding && create?.dialog(() => { setAdding(false); })}
  </>;
}

type Folder = { children: Map<string, Folder>; rows: ProjectRow[]; count: number };

function emptyFolder(): Folder {
  return { children: new Map(), rows: [], count: 0 };
}

function groupRows(rows: ProjectRow[], directory: string): Folder {
  const root = emptyFolder();
  for (const row of rows) {
    const parts = "source" in row ? row.source.path.split(/[\\/]/).slice(0, -1) : [];
    if (parts[0] === directory) parts.shift();
    let folder = root;
    folder.count++;
    for (const name of parts) {
      let child = folder.children.get(name);
      if (child === undefined) {
        child = emptyFolder();
        folder.children.set(name, child);
      }
      folder = child;
      folder.count++;
    }
    folder.rows.push(row);
  }
  return root;
}

function FolderRows({ folder, path }: { folder: Folder; path: string }) {
  return <>
    {[...folder.children].sort(([a], [b]) => naturalCollator.compare(a, b)).map(([name, child]) =>
      <ProjectFolder key={name} name={name} path={`${path}/${name}`} folder={child} />)}
    {folder.rows.map(renderRow)}
  </>;
}

function ProjectFolder({ name, path, folder }: { name: string; path: string; folder: Folder }) {
  const [open, setOpen] = useProjectSection(path, false);
  return <Section title={`${name} ? ${folder.count}`} open={open} onOpenChange={setOpen}>
    <FolderRows folder={folder} path={path} />
  </Section>;
}

function renderRow(row: ProjectRow) {
  return <ObjectRow key={"source" in row ? guiObjectKey(row.source) : row.name} row={row} />;
}

function ObjectRow({ row }: { row: ProjectRow }) {
  const onOpen = "source" in row ? () => void navigateToGuiObject(row.source) : row.onOpen;
  return <div className="object-overview-row-with-actions">
    <a href="#" className="object-overview-row" onClick={(event) => { event.preventDefault(); onOpen(); }}>
      <span className="object-overview-icon"><row.icon aria-hidden /></span>
      <strong className="object-overview-label">{row.name}</strong>
      {row.detail !== undefined && <span className="object-overview-detail">{row.detail}</span>}
    </a>
    {row.action}
    {"source" in row && <MemberActions source={row.source} label={row.source.objectKey} deletable={row.deletable ?? true} />}
  </div>;
}

/** A new controller's name, then its connection and outputs. */
function AddController({ newName, onApplied }: { newName: string; onApplied: () => void }) {
  const [name, setName] = useState(newName);
  const edit = useCallback((config: SetupControllerConfig, ports: SetupControllerPort[]): GuiEdit =>
    ({ type: "project", edit: { type: "addController", config, ports, name: name.trim() } }), [name]);
  return <>
    <NewName name={name} onChange={setName} />
    <ControllerForm edit={edit} onApplied={onApplied} />
  </>;
}

/** A new input device's name, then its driver and controls. */
function AddInputDevice({ document, onApplied }: { document: ProjectGuiDocument; onApplied: () => void }) {
  const [name, setName] = useState(document.newInputDeviceName);
  const edit = useCallback((driver: GuiInputDriver, controls: GuiInputControl[]): GuiEdit =>
    ({ type: "project", edit: { type: "addInputDevice", driver, controls, name: name.trim() } }), [name]);
  return <>
    <NewName name={name} onChange={setName} />
    <InputDeviceForm keyCodes={document.keyCodes} limits={document.inputLimits} edit={edit} onApplied={onApplied} />
  </>;
}

function NewName({ name, onChange }: { name: string; onChange: (name: string) => void }) {
  return <Field label="Name"><TextField name="Name" live autoFocus value={name} invalid={name.trim() === ""} onCommit={onChange} /></Field>;
}
