import { applyPathChange, runWorkspaceTransition } from "../workspaceTransitions";
import {
  ChevronDown,
  ChevronRight,
  File,
  FilePlus2,
  AudioLines,
  Blend,
  ChartSpline,
  CircuitBoard,
  Folder,
  FolderOpen,
  FolderPlus,
  Keyboard,
  LayoutGrid,
  Lightbulb,
  Lock,
  Pencil,
  Play,
  RefreshCw,
  SlidersHorizontal,
  Sparkles,
  SquareStack,
  Trash2,
  Workflow,
  type LucideIcon
} from "lucide-react";
import {
  useMemo,
  useRef,
  useState,
  type CSSProperties
} from "react";
import type { NodeApi, TreeApi } from "react-arborist";
import { Tree } from "react-arborist";
import { useResizeObserver } from "use-resize-observer";
import { commands, errorMessage } from "../api";
import { runSnapshotCommand, useAppStore } from "../store";
import { THEME_METRICS } from "../theme";
import type {
  WorkspaceEntryKind,
  WorkspaceEntryRole,
  WorkspaceExplorerState,
  WorkspaceOperation
} from "../types";
import type { AppStaticSnapshot } from "../store";
import { buildSemanticTree, type WorkspaceTreeNode } from "./helpers";
import { startPerforming, usePerformStore } from "../perform";
import { useConfirmDialog, type Confirm } from "../ui/ConfirmDialog";
import { Badge, Button, ContextMenuArea, Dialog, Field, IconButton, TextField, type MenuEntry } from "../ui/kit";

type CreateEntry = { parent: string; kind: WorkspaceEntryKind };
type RenameEntry = { path: string; parent: string; value: string; error: string | null };

function childPath(parent: string, name: string) {
  return parent === "" ? name : `${parent}/${name}`;
}

export function ExplorerView({
  snapshot,
  onRequestPathChange
}: {
  snapshot: AppStaticSnapshot;
  onRequestPathChange: (source: string, destination: string) => Promise<void>;
}) {
  const data = useMemo(
    () => buildSemanticTree(snapshot.projectEntries, snapshot.diagnostics, snapshot.projectRoot),
    [snapshot.diagnostics, snapshot.projectEntries, snapshot.projectRoot]
  );
  const treeRef = useRef<TreeApi<WorkspaceTreeNode> | null>(null);
  const { ref: treeHostRef, width = 1, height = 1 } = useResizeObserver<HTMLDivElement>();
  const [creating, setCreating] = useState<CreateEntry | null>(null);
  const [renaming, setRenaming] = useState<RenameEntry | null>(null);
  const { confirm, dialog: confirmDialog } = useConfirmDialog();
  const explorer = snapshot.workspaceExplorer;

  const saveExplorer = (next: WorkspaceExplorerState) => {
    void runSnapshotCommand(() => commands.saveViewState({ type: "workspaceExplorer", state: next }));
  };
  const commitRename = async (typed: string) => {
    if (renaming === null) return;
    const value = typed.trim();
    const validation = validateName(value);
    if (validation !== null) {
      setRenaming({ ...renaming, value: typed, error: validation });
      return;
    }
    try {
      await onRequestPathChange(renaming.path, childPath(renaming.parent, value));
      setRenaming(null);
    } catch (error) {
      setRenaming({ ...renaming, value: typed, error: errorMessage(error) });
    }
  };
  const reload = () => void runWorkspaceTransition({ type: "reloadProject" });
  const rootEntries: MenuEntry[] = [
    { type: "action", label: "New file", icon: FilePlus2, onSelect: () => { setCreating({ parent: "", kind: "file" }); } },
    { type: "action", label: "New folder", icon: FolderPlus, onSelect: () => { setCreating({ parent: "", kind: "directory" }); } },
    { type: "separator" },
    { type: "action", label: "Collapse all", icon: SquareStack, onSelect: () => treeRef.current?.closeAll() },
    { type: "action", label: "Refresh", icon: RefreshCw, shortcut: "project.reload", onSelect: reload }
  ];

  return (
    <section className="sidebar-view explorer-view" aria-label="Explorer">
      <header className="sidebar-view-header">
        <h2>Explorer</h2>
        <div className="sidebar-toolbar">
          <IconButton icon={FilePlus2} label="New file" onClick={() => { setCreating({ parent: "", kind: "file" }); }} />
          <IconButton icon={FolderPlus} label="New folder" onClick={() => { setCreating({ parent: "", kind: "directory" }); }} />
          <IconButton icon={SquareStack} label="Collapse all" onClick={() => treeRef.current?.closeAll()} />
          <IconButton icon={RefreshCw} label="Refresh" command="project.reload" onClick={reload} />
        </div>
      </header>
      <ContextMenuArea entries={rootEntries}>
        <div className="explorer-tree-host" ref={treeHostRef}>
          <Tree
            ref={treeRef}
            data={data}
            idAccessor={(node) => node.path}
            width={width}
            height={height}
            indent={THEME_METRICS.projectTreeIndent}
            rowHeight={THEME_METRICS.projectTreeRowHeight}
            openByDefault={explorer.expandedPaths.length === 0}
            initialOpenState={Object.fromEntries(explorer.expandedPaths.map((path) => [path, true]))}
            // react-arborist memoizes on the prop values, so the prop set must stay fixed; it deselects on "".
            selection={snapshot.activeFile ?? ""}
            onToggle={(id) => {
              const expanded = new Set(explorer.expandedPaths);
              if (expanded.has(id)) expanded.delete(id);
              else expanded.add(id);
              saveExplorer({ ...explorer, expandedPaths: [...expanded].sort() });
            }}
            onActivate={(node) => {
              if (node.data.kind === "file") void runSnapshotCommand(() => commands.openFile(node.data.path));
            }}
            disableDrag={(node) => !hasOperation(node, "move")}
            disableDrop={({ parentNode }) =>
              !parentNode.isRoot && !hasOperation(parentNode.data, "create")
            }
            onMove={async ({ dragIds, parentId }) => {
              const source = dragIds[0];
              if (source === undefined) return;
              const parts = source.split("/");
              const name = parts[parts.length - 1];
              if (name === undefined) return;
              await onRequestPathChange(source, childPath(parentId ?? "", name));
            }}
          >
            {(props) => (
              <TreeRow
                {...props}
                editing={renaming}
                onCommit={commitRename}
                onCancel={() => { setRenaming(null); }}
                onBeginCreate={setCreating}
                onBeginRename={({ path, parent, name }) => { setRenaming({ path, parent, value: name, error: null }); }}
                onDelete={(node) => { void deletePath(node, confirm); }}
              />
            )}
          </Tree>
        </div>
      </ContextMenuArea>
      {creating !== null && <CreateEntryDialog
        entry={creating}
        onClose={() => { setCreating(null); }}
        onCreated={(name) => {
          setCreating(null);
          if (creating.parent !== "") treeRef.current?.open(creating.parent);
          void treeRef.current?.scrollTo(childPath(creating.parent, name));
        }}
      />}
      {confirmDialog}
    </section>
  );
}

function TreeRow({
  node,
  style,
  dragHandle,
  editing,
  onCommit,
  onCancel,
  onBeginCreate,
  onBeginRename,
  onDelete
}: {
  node: NodeApi<WorkspaceTreeNode>;
  style: CSSProperties;
  dragHandle?: (element: HTMLDivElement | null) => void;
  editing: RenameEntry | null;
  onCommit: (value: string) => Promise<void>;
  onCancel: () => void;
  onBeginCreate: (entry: CreateEntry) => void;
  onBeginRename: (node: WorkspaceTreeNode) => void;
  onDelete: (node: WorkspaceTreeNode) => void;
}) {
  const isRenaming = editing?.path === node.data.path;
  const consoles = usePerformStore((store) => store.perform?.consoles);
  const performable = node.data.kind === "file" ? (consoles ?? []).filter((performed) => performed.path === node.data.path) : [];
  const entries: MenuEntry[] = [
    ...performable.map((performed): MenuEntry => ({ type: "action", label: `Perform ${performed.name}`, icon: Play, onSelect: () => { startPerforming(performed.index); } })),
    ...(performable.length > 0 ? [{ type: "separator" } as const] : []),
    ...(node.data.kind === "directory" && hasOperation(node.data, "create") ? [
      { type: "action", label: "New file", icon: FilePlus2, onSelect: () => { onBeginCreate({ parent: node.data.path, kind: "file" }); } },
      { type: "action", label: "New folder", icon: FolderPlus, onSelect: () => { onBeginCreate({ parent: node.data.path, kind: "directory" }); } }
    ] satisfies MenuEntry[] : []),
    { type: "action", label: "Rename", icon: Pencil, disabled: !hasOperation(node.data, "rename"), onSelect: () => { onBeginRename(node.data); } },
    { type: "action", label: "Delete", icon: Trash2, danger: true, disabled: !hasOperation(node.data, "delete"), onSelect: () => { onDelete(node.data); } }
  ];
  return (
    <ContextMenuArea entries={entries}>
      <div
        ref={dragHandle}
        style={{ ...style, "--tree-row-tint": ROLE_STYLES[node.data.role].tint } as CSSProperties}
        className={`tree-row ${node.isSelected ? "selected" : ""}`}
        onClick={() => {
          if (node.data.kind === "directory") node.toggle();
        }}
      >
        <span className="tree-row-chevron">
          {node.data.kind === "directory" && (node.data.children?.length ?? 0) > 0
            ? node.isOpen
              ? <ChevronDown size={THEME_METRICS.iconSizeExtraSmall} />
              : <ChevronRight size={THEME_METRICS.iconSizeExtraSmall} />
            : null}
        </span>
        {roleIcon(node.data.role, node.data.kind === "directory" && node.isOpen)}
        {isRenaming ? (
          <div className="inline-tree-edit">
            <TextField autoFocus name="New name" value={editing.value} invalid={editing.error !== null}
              onCommit={(value) => void onCommit(value)} onCancel={onCancel} />
            {editing.error !== null && <span className="inline-edit-error">{editing.error}</span>}
          </div>
        ) : (
          <span className="tree-row-name">{node.data.name}</span>
        )}
        {!hasOperation(node.data, "rename") && node.data.operationExplanation !== null && <Badge icon={Lock} tip={node.data.operationExplanation} />}
        {node.data.errorCount > 0 && <span className="diagnostic-badge error">{node.data.errorCount}</span>}
        {node.data.warningCount > 0 && <span className="diagnostic-badge warning">{node.data.warningCount}</span>}
      </div>
    </ContextMenuArea>
  );
}

function CreateEntryDialog({ entry, onClose, onCreated }: {
  entry: CreateEntry;
  onClose: () => void;
  onCreated: (name: string) => void;
}) {
  const [name, setName] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const value = name.trim();
  const problem = error ?? (name === "" ? null : validateName(value));
  const blocked = pending || value === "" || problem !== null;
  const create = async () => {
    if (blocked) return;
    setPending(true);
    try {
      await runSnapshotCommand(() => entry.kind === "file"
        ? commands.createFile(entry.parent, value)
        : commands.createDirectory(entry.parent, value));
      onCreated(value);
    } catch (caught) {
      setError(errorMessage(caught));
      setPending(false);
    }
  };
  return <Dialog
    open
    title={entry.kind === "file" ? "New file" : "New folder"}
    onOpenChange={(open) => { if (!open && !pending) onClose(); }}
    actions={<>
      <Button disabled={pending} onClick={onClose}>Cancel</Button>
      <Button variant="primary" disabled={blocked} onClick={() => void create()}>Create</Button>
    </>}
  >
    <Field label="Location"><span className="explorer-create-location">{entry.parent || "Project root"}</span></Field>
    <Field label="Name">
      <TextField
        autoFocus
        live
        name="Name"
        value={name}
        disabled={pending}
        invalid={problem !== null}
        onCommit={(next) => { setName(next); setError(null); }}
        onSubmit={() => void create()}
      />
    </Field>
    {problem !== null && <div className="kit-status-error" role="alert">{problem}</div>}
  </Dialog>;
}

/** Deleting from disk cannot be undone, so it asks first, listing what the documents that stay lose. */
async function deletePath(node: WorkspaceTreeNode, confirm: Confirm) {
  const revision = useAppStore.getState().snapshot?.projectRevision;
  if (revision === undefined) return;
  let changes: string[];
  try {
    changes = await commands.planDeletePath(node.path);
  } catch (error) {
    useAppStore.getState().reportFailure("command", errorMessage(error));
    return;
  }
  const confirmed = await confirm({
    title: `Delete ${node.name}`,
    description: node.kind === "directory" ? "Deletes the folder and its contents from disk." : "Deletes the file from disk.",
    details: changes,
    confirmLabel: "Delete",
    danger: true
  });
  if (confirmed) await applyPathChange(() => commands.deletePath(node.path, revision));
}

function hasOperation(node: WorkspaceTreeNode, operation: WorkspaceOperation): boolean {
  return node.operations.includes(operation);
}

function validateName(value: string): string | null {
  if (value === "") return "Name is required.";
  if (value === "." || value === ".." || value.includes("/") || value.includes("\\")) {
    return "Use a single file or directory name.";
  }
  return null;
}

/** Each entry role's icon and the row tint of an object document; plain entries are untinted. */
const ROLE_STYLES: Record<WorkspaceEntryRole, { icon: LucideIcon; tint: string | undefined }> = {
  directory: { icon: Folder, tint: undefined },
  audio: { icon: AudioLines, tint: undefined },
  file: { icon: File, tint: undefined },
  entrypoint: { icon: Workflow, tint: "var(--donder-project-file-project)" },
  project: { icon: Workflow, tint: "var(--donder-project-file-project)" },
  controller: { icon: CircuitBoard, tint: "var(--donder-project-file-controller)" },
  inputDevice: { icon: Keyboard, tint: "var(--donder-project-file-input-device)" },
  layout: { icon: LayoutGrid, tint: "var(--donder-project-file-layout)" },
  fixture: { icon: Lightbulb, tint: "var(--donder-project-file-fixture)" },
  curve: { icon: ChartSpline, tint: "var(--donder-project-file-curve)" },
  gradient: { icon: Blend, tint: "var(--donder-project-file-gradient)" },
  script: { icon: Sparkles, tint: "var(--donder-project-file-script)" },
  sequence: { icon: SquareStack, tint: "var(--donder-project-file-sequence)" },
  console: { icon: SlidersHorizontal, tint: "var(--donder-project-file-console)" }
};

function roleIcon(role: WorkspaceEntryRole, open: boolean) {
  const Icon = role === "directory" && open ? FolderOpen : ROLE_STYLES[role].icon;
  return <Icon size={THEME_METRICS.iconSizeCompact} />;
}
