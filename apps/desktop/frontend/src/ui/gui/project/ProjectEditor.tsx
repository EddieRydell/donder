import {
  Blend,
  Cable,
  ChartSpline,
  CircleX,
  CircuitBoard,
  Code2,
  FileText,
  FolderInput,
  FolderPlus,
  Keyboard,
  LayoutGrid,
  Lightbulb,
  ListVideo,
  Play,
  Plus,
  Radio,
  RefreshCw,
  Trash2,
  Wrench,
  type LucideIcon
} from "lucide-react";
import { useCallback, useState, type ReactNode } from "react";
import { commands, errorMessage } from "../../../api";
import { runGuiEditCommand, runSnapshotCommand, useAppStore } from "../../../store";
import { THEME_COLORS, THEME_METRICS } from "../../../theme";
import { useProjectSection } from "../../../viewStatePersistence";
import type {
  GuiEdit,
  GuiInputControl,
  GuiInputDriver,
  GuiObjectRef,
  PartialObjectError,
  ProjectCurve,
  ProjectGradient,
  ProjectGuiDocument,
  ProjectScriptKind,
  QuarantinedItem,
  SetupControllerConfig,
  SetupControllerPort,
  WorkspacePathChangePlan
} from "../../../types";
import { guiObjectKey } from "../../../workspace/guiIdentity";
import { naturalCollator } from "../../../workspace/helpers";
import { navigateToGuiObject, navigateToScript, navigateToText, playSequence } from "../../../workspace/navigation";
import { countOf } from "../../count";
import { useConfirmDialog } from "../../ConfirmDialog";
import { AddRow, Button, Dialog, Field, IconButton, Section, Select, TextField, Tip, type SelectOption } from "../../kit";
import { PerformButton } from "../../PerformBar";
import { MemberActions } from "../MemberActions";
import { NameDialog } from "../NameDialog";
import { ControllerForm } from "../controller/ControllerForm";
import { put } from "../edits";
import { InputDeviceForm } from "../inputDevice/InputDeviceForm";
import {
  LibraryStickySaveBar,
  LibraryTile,
  curvePersistedKey,
  gradientPersistedKey,
  isCurveDraftDirty,
  isGradientDraftDirty,
  type LibraryDraft
} from "../library/LibraryEditor";
import { PatchEditor } from "../patch/PatchEditor";
import { CATEGORY_LABELS, categoryForKind, useGuiHub, type ProjectHubCategory, type ProjectHubListCategory } from "../guiHub";

type CategoryMeta = {
  dir: string;
  addLabel: string;
  icon: LucideIcon;
  count: (doc: ProjectGuiDocument) => number;
  namedCreate?: {
    initial: (doc: ProjectGuiDocument) => string;
    draft: (name: string) => GuiEdit;
  };
};

const CATEGORIES: Record<ProjectHubListCategory, CategoryMeta> = {
  sequences: {
    dir: "sequences",
    addLabel: "Add sequence",
    icon: ListVideo,
    count: (doc) => doc.sequences.length,
    namedCreate: {
      initial: (doc) => doc.newSequenceName,
      draft: (name) => ({ type: "project", edit: { type: "addSequence", initialColor: THEME_COLORS.defaultSequenceColor, name } })
    }
  },
  consoles: {
    dir: "consoles",
    addLabel: "Add console",
    icon: Radio,
    count: (doc) => doc.consoles.length,
    namedCreate: {
      initial: (doc) => doc.newConsoleName,
      draft: (name) => ({ type: "project", edit: { type: "addConsole", initialColor: THEME_COLORS.defaultSequenceColor, name } })
    }
  },
  controllers: {
    dir: "controllers",
    addLabel: "Add controller",
    icon: CircuitBoard,
    count: (doc) => doc.controllers.length
  },
  inputDevices: {
    dir: "input_devices",
    addLabel: "Add input device",
    icon: Keyboard,
    count: (doc) => doc.inputDevices.length
  },
  fixtures: {
    dir: "fixtures",
    addLabel: "Add fixture",
    icon: Lightbulb,
    count: (doc) => doc.fixtures.length,
    namedCreate: {
      initial: (doc) => doc.newFixtureName,
      draft: (name) => ({ type: "project", edit: { type: "addFixture", name } })
    }
  },
  curves: {
    dir: "curves",
    addLabel: "Add curve",
    icon: ChartSpline,
    count: (doc) => doc.curves.length,
    namedCreate: {
      initial: (doc) => doc.newCurveName,
      draft: (name) => ({ type: "project", edit: { type: "addCurve", name } })
    }
  },
  gradients: {
    dir: "gradients",
    addLabel: "Add gradient",
    icon: Blend,
    count: (doc) => doc.gradients.length,
    namedCreate: {
      initial: (doc) => doc.newGradientName,
      draft: (name) => ({ type: "project", edit: { type: "addGradient", name } })
    }
  },
  scripts: {
    dir: "effects",
    addLabel: "Add script",
    icon: Code2,
    count: (doc) => doc.scripts.length
  }
};

const SCRIPT_KIND_OPTIONS: SelectOption<ProjectScriptKind>[] = [
  { value: "effect", label: "Effect" },
  { value: "operator", label: "Operator" }
];

type HubRow = {
  key: string;
  name: string;
  path: string;
  icon: LucideIcon;
  detail?: string;
  action?: ReactNode;
  onOpen: () => void;
  libraryCurve?: ProjectCurve;
  libraryGradient?: ProjectGradient;
  source?: GuiObjectRef;
  deletable?: boolean;
  movable?: boolean;
  scriptFile?: string;
  quarantined?: QuarantinedItem;
  partialError?: PartialObjectError;
};

/** Left vertical category rail shared by the Project Hub and hub-resident form/library editors. */
export function ProjectHubRail({
  document,
  activeCategory,
  onSelectCategory
}: {
  document: ProjectGuiDocument;
  activeCategory: ProjectHubCategory;
  onSelectCategory: (category: ProjectHubCategory) => void;
}) {
  const errorCounts = new Map<ProjectHubListCategory, number>();
  for (const item of document.quarantined) {
    const target = categoryForKind(item.kind) ?? "sequences";
    errorCounts.set(target, (errorCounts.get(target) ?? 0) + 1);
  }
  for (const item of document.partialErrors) {
    const target = categoryForKind(item.kind);
    if (target !== null) errorCounts.set(target, (errorCounts.get(target) ?? 0) + 1);
  }

  const categoryRailItem = (key: ProjectHubListCategory) => (
    <RailItem
      key={key}
      icon={CATEGORIES[key].icon}
      label={CATEGORY_LABELS[key]}
      count={CATEGORIES[key].count(document)}
      errors={errorCounts.get(key) ?? 0}
      active={activeCategory === key}
      onClick={() => { onSelectCategory(key); }}
    />
  );

  return (
    <nav className="project-hub-rail" aria-label="Project categories">
      <div className="project-hub-title">
        <small>Project</small>
        <strong>{document.objectKey}</strong>
      </div>

      <span className="project-hub-group">Show</span>
      {categoryRailItem("sequences")}
      {categoryRailItem("consoles")}

      <span className="project-hub-group">Stage</span>
      <RailItem icon={LayoutGrid} label="Layout" onClick={() => { void navigateToGuiObject(document.layoutRef); }} />
      <RailItem
        icon={Cable}
        label="Outputs"
        count={document.outputs.routes.length}
        active={activeCategory === "outputs"}
        onClick={() => { onSelectCategory("outputs"); }}
      />
      {categoryRailItem("controllers")}
      {categoryRailItem("inputDevices")}

      <span className="project-hub-group">Library</span>
      {categoryRailItem("fixtures")}
      {categoryRailItem("curves")}
      {categoryRailItem("gradients")}
      {categoryRailItem("scripts")}
    </nav>
  );
}

/** The project hub: left vertical category rail, inline Outputs workspace, and searchable directory-grouped browsers. */
export function ProjectEditor({ document }: { document: ProjectGuiDocument }) {
  const snapshot = useAppStore((state) => state.snapshot);
  const pending = useAppStore((state) => state.guiEditPending);
  const category = useGuiHub((state) => state.category);
  const setCategory = useGuiHub((state) => state.setCategory);
  const openRepairWizard = useGuiHub((state) => state.openRepairWizard);
  const [query, setQuery] = useState("");
  const [libraryDrafts, setLibraryDrafts] = useState<Record<string, LibraryDraft>>({});
  const [savingLibrary, setSavingLibrary] = useState(false);
  const [adding, setAdding] = useState(false);
  const [creatingFolder, setCreatingFolder] = useState(false);
  const [movingPath, setMovingPath] = useState<string | null>(null);
  const [pendingPlan, setPendingPlan] = useState<WorkspacePathChangePlan | null>(null);
  const { confirm, dialog: confirmDialog } = useConfirmDialog();

  const selectCategory = (next: ProjectHubCategory) => {
    setCategory(next);
    setQuery("");
  };

  if (category === "outputs") {
    return (
      <div className="project-hub">
        <ProjectHubRail document={document} activeCategory="outputs" onSelectCategory={selectCategory} />
        <PatchEditor document={document.outputs} />
      </div>
    );
  }

  const listCategory: ProjectHubListCategory = category;
  const projectEntries = snapshot?.projectEntries ?? [];
  const meta = CATEGORIES[listCategory];
  const defaultDir = meta.dir;

  const quarantinedByCategory = new Map<ProjectHubListCategory, QuarantinedItem[]>();
  const quarantinedPaths = new Set<string>();
  for (const item of document.quarantined) {
    quarantinedPaths.add(item.path);
    const target = categoryForKind(item.kind) ?? "sequences";
    const bucket = quarantinedByCategory.get(target) ?? [];
    bucket.push(item);
    quarantinedByCategory.set(target, bucket);
  }
  const partialByKey = new Map<string, PartialObjectError>();
  for (const item of document.partialErrors) {
    partialByKey.set(`${item.path}::${item.objectKey}`, item);
  }
  const singleObjectPaths = countPathOccurrences([
    ...document.sequences,
    ...document.consoles,
    ...document.controllers.map((controller) => controller.sourceRef),
    ...document.inputDevices.map((device) => device.sourceRef),
    ...document.fixtures,
    ...document.curves.map((curve) => curve.sourceRef),
    ...document.gradients.map((gradient) => gradient.sourceRef)
  ]);

  const makeObjectRow = (
    source: GuiObjectRef,
    icon: LucideIcon,
    extras?: { name?: string; detail?: string; action?: ReactNode; checkPartial?: boolean }
  ): HubRow => {
    const key = guiObjectKey(source);
    const partialError = extras?.checkPartial === true ? partialByKey.get(key) : undefined;
    return {
      key,
      name: extras?.name ?? source.objectKey,
      path: source.path,
      icon,
      source,
      movable: (singleObjectPaths.get(source.path) ?? 0) === 1,
      onOpen: () => { void navigateToGuiObject(source); },
      ...(extras?.detail !== undefined ? { detail: extras.detail } : {}),
      ...(extras?.action !== undefined ? { action: extras.action } : {}),
      ...(partialError !== undefined ? { partialError } : {})
    };
  };

  const quarantinedRows: HubRow[] = (quarantinedByCategory.get(listCategory) ?? []).map((item) => ({
    key: `quarantined:${item.path}`,
    name: item.name,
    path: item.path,
    icon: CircleX,
    detail: item.message,
    quarantined: item,
    onOpen: () => {
      if (item.missing) return;
      if (item.kind === "script" || (item.path.endsWith(".donder") && !item.path.endsWith(".data.donder"))) {
        void navigateToScript(item.path, item.range);
      } else {
        void navigateToText(item.path, item.range);
      }
    }
  }));

  const healthyRows: HubRow[] = (() => {
    switch (listCategory) {
      case "sequences":
        return document.sequences.map((source) => makeObjectRow(source, ListVideo, {
          checkPartial: true,
          action: <IconButton icon={Play} label={`Play ${source.objectKey}`} onClick={() => void playSequence(source)} />
        }));
      case "consoles":
        return document.consoles.map((source, index) => makeObjectRow(source, Radio, {
          checkPartial: true,
          action: <PerformButton index={index} />
        }));
      case "controllers":
        return document.controllers.map((controller) => makeObjectRow(controller.sourceRef, CircuitBoard, {
          name: controller.label,
          detail: controller.config.type === "donder"
            ? countOf(controller.ports.length, "output")
            : countOf(controller.config.universes.count, "universe")
        }));
      case "inputDevices":
        return document.inputDevices.map((device) => makeObjectRow(device.sourceRef, Keyboard, {
          name: device.name,
          detail: countOf(device.controls.length, "control")
        }));
      case "fixtures":
        return document.fixtures.map((source) => makeObjectRow(source, Lightbulb));
      case "curves":
        return document.curves.map((curve) => ({
          ...makeObjectRow(curve.sourceRef, ChartSpline, curve.description !== null ? { detail: curve.description } : undefined),
          libraryCurve: curve
        }));
      case "gradients":
        return document.gradients.map((gradient) => ({
          ...makeObjectRow(gradient.sourceRef, Blend, gradient.description !== null ? { detail: gradient.description } : undefined),
          libraryGradient: gradient
        }));
      case "scripts": {
        const declaredPaths = new Set(document.scripts.map((script) => script.sourceRef.path));
        const declared: HubRow[] = document.scripts.map((script) => ({
          key: guiObjectKey(script.sourceRef),
          name: script.sourceRef.objectKey,
          path: script.sourceRef.path,
          icon: Code2,
          detail: script.kind === "effect" ? "Effect" : "Operator",
          scriptFile: script.sourceRef.path,
          onOpen: () => { void navigateToScript(script.sourceRef.path, script.sourceRef.objectKey); }
        }));
        const extraFiles: HubRow[] = projectEntries
          .filter((entry) => entry.kind === "file" && entry.path.endsWith(".donder") && !entry.path.endsWith(".data.donder") && !declaredPaths.has(entry.path) && !quarantinedPaths.has(entry.path))
          .map((entry) => ({
            key: `file:${entry.path}`,
            name: entry.name.replace(/\.donder$/i, ""),
            path: entry.path,
            icon: Code2,
            detail: "Script file",
            scriptFile: entry.path,
            onOpen: () => { void navigateToScript(entry.path); }
          }));
        return [...declared, ...extraFiles];
      }
    }
  })();

  const rows: HubRow[] = [...quarantinedRows, ...healthyRows];
  const existingFolders = projectEntries
    .filter((entry) => entry.kind === "directory" && entry.path.startsWith(`${defaultDir}/`))
    .map((entry) => entry.path.slice(defaultDir.length + 1));

  const terms = query.trim().toLowerCase().split(/[_\s-]+/).filter(Boolean);
  const matches = rows
    .filter((row) => terms.length === 0 || terms.every((term) => `${row.name} ${row.path} ${row.detail ?? ""}`.toLowerCase().includes(term)))
    .sort((left, right) => naturalCollator.compare(left.name, right.name));

  const requestMove = async (source: string, destination: string) => {
    if (snapshot === null) return;
    const request = { source, destination, projectRevision: snapshot.projectRevision };
    const plan = await commands.planWorkspacePathChange(request);
    if (plan.structural) setPendingPlan(plan);
    else await runSnapshotCommand(() => commands.applyWorkspacePathChange(request));
  };

  const deleteScriptFile = async (path: string) => {
    const changes = await commands.planDeletePath(path);
    const label = path.split("/").pop() ?? path;
    if (!await confirm({
      title: `Delete ${label}`,
      description: `Delete ${label}? This cannot be undone.`,
      ...(changes.length > 0 ? { details: changes } : {}),
      confirmLabel: "Delete",
      danger: true
    })) return;
    await runSnapshotCommand(() => commands.deletePath(path));
  };

  const deleteQuarantined = async (item: QuarantinedItem) => {
    const label = item.path.split("/").pop() ?? item.path;
    if (!await confirm({
      title: item.missing ? `Remove import for ${label}` : `Delete ${label}`,
      description: item.missing
        ? `Remove the broken import for ${item.path} from project.data.donder?`
        : `Delete broken file ${item.path}? This cannot be undone.`,
      confirmLabel: item.missing ? "Remove import" : "Delete",
      danger: true
    })) return;
    await runSnapshotCommand(() => commands.deletePath(item.path));
  };

  const updateLibraryDraft = (key: string, baseKey: string, patch: Partial<Omit<LibraryDraft, "baseKey">>) => {
    setLibraryDrafts((current) => {
      const existing = current[key]?.baseKey === baseKey ? current[key] : { baseKey };
      return { ...current, [key]: { ...existing, ...patch, baseKey } };
    });
  };

  const dirtyCurves = listCategory === "curves"
    ? document.curves.filter((curve) => isCurveDraftDirty(curve.points, curve.description, libraryDrafts[guiObjectKey(curve.sourceRef)]))
    : [];
  const dirtyGradients = listCategory === "gradients"
    ? document.gradients.filter((gradient) => isGradientDraftDirty(gradient.gradient, gradient.description, libraryDrafts[guiObjectKey(gradient.sourceRef)]))
    : [];
  const dirtyLibraryCount = dirtyCurves.length + dirtyGradients.length;

  const discardAllLibraryDrafts = () => {
    const keysToClear = new Set([
      ...dirtyCurves.map((curve) => guiObjectKey(curve.sourceRef)),
      ...dirtyGradients.map((gradient) => guiObjectKey(gradient.sourceRef))
    ]);
    setLibraryDrafts((current) => {
      const next: Record<string, LibraryDraft> = {};
      for (const [key, draft] of Object.entries(current)) {
        if (!keysToClear.has(key)) next[key] = draft;
      }
      return next;
    });
  };

  const saveAllLibraryDrafts = async () => {
    if (savingLibrary || pending || dirtyLibraryCount === 0) return;
    setSavingLibrary(true);
    try {
      const savedKeys: string[] = [];
      for (const curve of dirtyCurves) {
        const key = guiObjectKey(curve.sourceRef);
        const draft = libraryDrafts[key];
        if (draft === undefined) continue;
        let ok = true;
        if (draft.points !== undefined && JSON.stringify(draft.points) !== JSON.stringify(curve.points)) {
          const result = await put({ object: curve.sourceRef, member: null, field: { type: "points" } }, { type: "curve", points: draft.points });
          if (result === null) ok = false;
        }
        if (ok && draft.description !== undefined && draft.description.trim() !== (curve.description ?? "").trim()) {
          const trimmed = draft.description.trim();
          const result = await put({ object: curve.sourceRef, member: null, field: { type: "description" } }, { type: "optionalText", text: trimmed === "" ? null : trimmed });
          if (result === null) ok = false;
        }
        if (ok) savedKeys.push(key);
      }
      for (const gradient of dirtyGradients) {
        const key = guiObjectKey(gradient.sourceRef);
        const draft = libraryDrafts[key];
        if (draft === undefined) continue;
        let ok = true;
        if (draft.gradient !== undefined && JSON.stringify(draft.gradient) !== JSON.stringify(gradient.gradient)) {
          const result = await put({ object: gradient.sourceRef, member: null, field: { type: "points" } }, { type: "gradient", gradient: draft.gradient });
          if (result === null) ok = false;
        }
        if (ok && draft.description !== undefined && draft.description.trim() !== (gradient.description ?? "").trim()) {
          const trimmed = draft.description.trim();
          const result = await put({ object: gradient.sourceRef, member: null, field: { type: "description" } }, { type: "optionalText", text: trimmed === "" ? null : trimmed });
          if (result === null) ok = false;
        }
        if (ok) savedKeys.push(key);
      }
      if (savedKeys.length > 0) {
        const cleared = new Set(savedKeys);
        setLibraryDrafts((current) => {
          const next: Record<string, LibraryDraft> = {};
          for (const [key, draft] of Object.entries(current)) {
            if (!cleared.has(key)) next[key] = draft;
          }
          return next;
        });
      }
    } finally {
      setSavingLibrary(false);
    }
  };

  const renderRow = (row: HubRow, options?: { showPath?: boolean; keyPrefix?: string }) => {
    const quarantined = row.quarantined;
    const partial = row.partialError;
    const rowKey = options?.keyPrefix !== undefined ? `${options.keyPrefix}:${row.key}` : row.key;
    const rowError = quarantined !== undefined
      ? quarantined.message
      : partial !== undefined
        ? `${countOf(partial.errorCount, "broken item")} · ${partial.message}`
        : null;

    const standardActions = (
      <>
        {row.action}
        {row.movable === true && (
          <IconButton icon={FolderInput} label={`Move ${row.name}`} disabled={pending} onClick={() => { setMovingPath(row.path); }} />
        )}
        {row.source !== undefined && (
          <MemberActions source={row.source} label={row.name} deletable={row.deletable ?? true} />
        )}
        {row.scriptFile !== undefined && row.source === undefined && (
          <IconButton
            icon={Trash2}
            label={`Delete ${row.scriptFile}`}
            danger
            disabled={pending}
            onClick={() => { if (row.scriptFile !== undefined) void deleteScriptFile(row.scriptFile); }}
          />
        )}
      </>
    );

    if (rowError !== null) {
      return (
        <div className="object-overview-row-with-actions quarantined" key={rowKey}>
          <a href="#" className="object-overview-row quarantined" onClick={(event) => { event.preventDefault(); row.onOpen(); }}>
            <span className="object-overview-icon quarantined"><CircleX aria-hidden /></span>
            <span className="object-overview-label-group">
              <strong className="object-overview-label">{row.name}</strong>
              {options?.showPath === true && <code className="object-overview-path">{row.path}</code>}
            </span>
            <Tip label={rowError}><span className="object-overview-error">{rowError}</span></Tip>
          </a>
          <IconButton icon={Wrench} label={`Repair ${row.name}`} disabled={pending} onClick={() => { openRepairWizard(); }} />
          {quarantined !== undefined ? (
            <>
              {!quarantined.missing && (
                <IconButton icon={FileText} label={`Repair ${row.name} in text`} onClick={() => { void navigateToText(quarantined.path, quarantined.range); }} />
              )}
              <IconButton icon={RefreshCw} label="Reload from disk" disabled={pending} onClick={() => { void runSnapshotCommand(commands.reconcileExternalFiles); }} />
              <IconButton
                icon={Trash2}
                label={quarantined.missing ? `Remove broken import for ${row.name}` : `Delete ${row.name}`}
                danger
                disabled={pending}
                onClick={() => { void deleteQuarantined(quarantined); }}
              />
            </>
          ) : standardActions}
        </div>
      );
    }
    if (row.libraryCurve !== undefined) {
      const curve = row.libraryCurve;
      const baseKey = curvePersistedKey(curve.points, curve.description);
      const activeDraft = libraryDrafts[row.key]?.baseKey === baseKey ? libraryDrafts[row.key] : undefined;
      return (
        <LibraryTile
          key={rowKey}
          kind="curve"
          name={row.name}
          description={activeDraft?.description ?? curve.description ?? ""}
          points={activeDraft?.points ?? curve.points}
          dirty={isCurveDraftDirty(curve.points, curve.description, activeDraft)}
          disabled={pending || savingLibrary}
          actions={standardActions}
          onChangePoints={(points) => { updateLibraryDraft(row.key, baseKey, { points }); }}
          onChangeDescription={(description) => { updateLibraryDraft(row.key, baseKey, { description }); }}
        />
      );
    }
    if (row.libraryGradient !== undefined) {
      const gradient = row.libraryGradient;
      const baseKey = gradientPersistedKey(gradient.gradient, gradient.description);
      const activeDraft = libraryDrafts[row.key]?.baseKey === baseKey ? libraryDrafts[row.key] : undefined;
      return (
        <LibraryTile
          key={rowKey}
          kind="gradient"
          name={row.name}
          description={activeDraft?.description ?? gradient.description ?? ""}
          gradient={activeDraft?.gradient ?? gradient.gradient}
          dirty={isGradientDraftDirty(gradient.gradient, gradient.description, activeDraft)}
          disabled={pending || savingLibrary}
          actions={standardActions}
          onChangeGradient={(next) => { updateLibraryDraft(row.key, baseKey, { gradient: next }); }}
          onChangeDescription={(description) => { updateLibraryDraft(row.key, baseKey, { description }); }}
        />
      );
    }
    return (
      <div className="object-overview-row-with-actions" key={rowKey}>
        <a href="#" className="object-overview-row" onClick={(event) => { event.preventDefault(); row.onOpen(); }}>
          <span className="object-overview-icon"><row.icon aria-hidden /></span>
          <strong className="object-overview-label">{row.name}</strong>
          {row.detail !== undefined && <span className="object-overview-detail">{row.detail}</span>}
        </a>
        {standardActions}
      </div>
    );
  };

  const totalRepairCount = document.quarantined.length + document.partialErrors.length;
  const pinnedQuarantined = matches.filter((row) => row.quarantined !== undefined || row.partialError !== undefined);
  const grouped = groupRows(matches, defaultDir, existingFolders, listCategory === "scripts");

  return (
    <div className="project-hub">
      <ProjectHubRail document={document} activeCategory={listCategory} onSelectCategory={selectCategory} />

      <main className="project-hub-main">
        <header className="project-hub-header">
          <h2>{CATEGORY_LABELS[listCategory]}</h2>
          <div className="project-hub-actions">
            {totalRepairCount > 0 && (
              <Button icon={Wrench} disabled={pending} onClick={() => { openRepairWizard(); }}>
                Repair ({totalRepairCount})…
              </Button>
            )}
            {listCategory !== "scripts" && (
              <Button icon={FolderPlus} disabled={pending} onClick={() => { setCreatingFolder(true); }}>New folder</Button>
            )}
            <Button icon={Plus} disabled={pending} onClick={() => { setAdding(true); }}>{meta.addLabel}</Button>
          </div>
        </header>

        {rows.length > 0 && (
          <TextField
            live
            name={`Search ${CATEGORY_LABELS[listCategory].toLowerCase()}`}
            placeholder={`Search ${CATEGORY_LABELS[listCategory].toLowerCase()}…`}
            value={query}
            onCommit={setQuery}
            onCancel={() => { setQuery(""); }}
          />
        )}

        <div className="project-hub-list">
          {rows.length === 0 && existingFolders.length === 0 && (
            <AddRow label={meta.addLabel} disabled={pending} onAdd={() => { setAdding(true); }} />
          )}
          {rows.length > 0 && matches.length === 0 && (
            <span className="object-overview-detail" role="status">No matches</span>
          )}
          {terms.length === 0 && pinnedQuarantined.length > 0 && (
            <div className="project-hub-quarantined" role="region" aria-label="Needs repair">
              <div className="project-hub-quarantined-header">
                <CircleX size={THEME_METRICS.iconSizeExtraSmall} aria-hidden />
                <span>Needs repair ({pinnedQuarantined.length})</span>
              </div>
              {pinnedQuarantined.map((row) => renderRow(row, { showPath: true, keyPrefix: "pinned" }))}
            </div>
          )}
          {terms.length > 0 ? (
            listCategory === "curves" || listCategory === "gradients"
              ? <div className="library-tile-grid">{matches.map((row) => renderRow(row, { showPath: row.quarantined !== undefined }))}</div>
              : matches.map((row) => renderRow(row, { showPath: row.quarantined !== undefined }))
          ) : (
            <FolderRows
              folder={grouped}
              path={listCategory}
              renderRow={renderRow}
              gridRows={listCategory === "curves" || listCategory === "gradients"}
              onOpenScriptFile={listCategory === "scripts" ? (filePath) => { void navigateToScript(filePath); } : undefined}
            />
          )}
        </div>
        {(listCategory === "curves" || listCategory === "gradients") && (
          <LibraryStickySaveBar
            kindLabel={listCategory === "curves" ? "curve" : "gradient"}
            dirtyCount={dirtyLibraryCount}
            saving={pending || savingLibrary}
            onDiscardAll={discardAllLibraryDrafts}
            onSaveAll={() => { void saveAllLibraryDrafts(); }}
          />
        )}
      </main>

      {adding && <CreateObjectDialog category={listCategory} document={document} onClose={() => { setAdding(false); }} />}
      {creatingFolder && (
        <NewFolderDialog
          defaultDir={defaultDir}
          existingPaths={new Set(projectEntries.map((entry) => entry.path))}
          onClose={() => { setCreatingFolder(false); }}
        />
      )}
      {movingPath !== null && (
        <MoveItemDialog
          sourcePath={movingPath}
          defaultDir={defaultDir}
          folders={existingFolders}
          onMove={async (destination) => {
            await requestMove(movingPath, destination);
            setMovingPath(null);
          }}
          onClose={() => { setMovingPath(null); }}
        />
      )}
      <PathMoveConfirmDialog
        plan={pendingPlan}
        onCancel={() => { setPendingPlan(null); }}
        onConfirm={() => {
          if (pendingPlan === null) return;
          const request = pendingPlan.request;
          setPendingPlan(null);
          void runSnapshotCommand(() => commands.applyWorkspacePathChange(request));
        }}
      />
      {confirmDialog}
    </div>
  );
}

function RailItem({
  icon: Icon,
  label,
  count,
  errors = 0,
  active = false,
  onClick
}: {
  icon: LucideIcon;
  label: string;
  count?: number;
  errors?: number;
  active?: boolean;
  onClick: () => void;
}) {
  return (
    <button type="button" className="project-hub-rail-item" aria-current={active ? "page" : undefined} onClick={onClick}>
      <Icon size={THEME_METRICS.iconSizeExtraSmall} aria-hidden className="project-hub-rail-icon" />
      <span>{label}</span>
      {errors > 0 && (
        <Tip label={countOf(errors, "file with errors")}>
          <span className="project-hub-rail-errors" aria-label={countOf(errors, "file with errors")}>
            <CircleX size={THEME_METRICS.iconSizeExtraSmall} aria-hidden />
            {errors}
          </span>
        </Tip>
      )}
      {count !== undefined && <span className="project-hub-rail-count">{count}</span>}
    </button>
  );
}

function countPathOccurrences(refs: GuiObjectRef[]): Map<string, number> {
  const counts = new Map<string, number>();
  for (const ref of refs) counts.set(ref.path, (counts.get(ref.path) ?? 0) + 1);
  return counts;
}

type Folder = { children: Map<string, Folder>; rows: HubRow[]; count: number; errors: number; scriptFilePath?: string };

function emptyFolder(scriptFilePath?: string): Folder {
  return scriptFilePath === undefined
    ? { children: new Map(), rows: [], count: 0, errors: 0 }
    : { children: new Map(), rows: [], count: 0, errors: 0, scriptFilePath };
}

function ensureChild(folder: Folder, name: string, scriptFilePath?: string): Folder {
  let child = folder.children.get(name);
  if (child === undefined) {
    child = emptyFolder(scriptFilePath);
    folder.children.set(name, child);
  }
  return child;
}

function groupRows(rows: HubRow[], directory: string, emptySubfolders: string[], byScriptFile: boolean): Folder {
  const root = emptyFolder();
  if (!byScriptFile) {
    for (const sub of emptySubfolders) {
      let folder = root;
      for (const part of sub.split("/").filter(Boolean)) folder = ensureChild(folder, part);
    }
  }
  for (const row of rows) {
    const isError = row.quarantined !== undefined || row.partialError !== undefined ? 1 : 0;
    const segments = row.path.split(/[\\/]/);
    const file = segments.pop() ?? row.path;
    if (!byScriptFile && segments[0] === directory) segments.shift();
    let folder = root;
    folder.count++;
    folder.errors += isError;
    for (const part of segments) {
      folder = ensureChild(folder, part);
      folder.count++;
      folder.errors += isError;
    }
    if (byScriptFile) {
      folder = ensureChild(folder, file.replace(/\.donder$/i, ""), row.path);
      folder.count++;
      folder.errors += isError;
    }
    folder.rows.push(row);
  }
  return root;
}

function FolderRows({
  folder,
  path,
  renderRow,
  gridRows = false,
  onOpenScriptFile
}: {
  folder: Folder;
  path: string;
  renderRow: (row: HubRow) => ReactNode;
  gridRows?: boolean;
  onOpenScriptFile?: ((path: string) => void) | undefined;
}) {
  const renderedRows = folder.rows.map((row) => renderRow(row));
  return <>
    {[...folder.children].sort(([a], [b]) => naturalCollator.compare(a, b)).map(([name, child]) =>
      <ProjectFolder key={name} name={name} path={`${path}/${name}`} folder={child} renderRow={renderRow} gridRows={gridRows} onOpenScriptFile={onOpenScriptFile} />)}
    {gridRows && renderedRows.length > 0 ? <div className="library-tile-grid">{renderedRows}</div> : renderedRows}
  </>;
}

function ProjectFolder({
  name,
  path,
  folder,
  renderRow,
  gridRows = false,
  onOpenScriptFile
}: {
  name: string;
  path: string;
  folder: Folder;
  renderRow: (row: HubRow) => ReactNode;
  gridRows?: boolean;
  onOpenScriptFile?: ((path: string) => void) | undefined;
}) {
  const [open, setOpen] = useProjectSection(path, false);
  const scriptPath = folder.scriptFilePath;
  const errorBadge = folder.errors > 0 ? (
    <Tip label={countOf(folder.errors, "file with errors")}>
      <span className="project-hub-folder-errors" aria-label={countOf(folder.errors, "file with errors")}>
        <CircleX size={THEME_METRICS.iconSizeExtraSmall} aria-hidden />
        {folder.errors}
      </span>
    </Tip>
  ) : null;
  const openButton = scriptPath !== undefined && onOpenScriptFile !== undefined
    ? <IconButton icon={Code2} label={`Open ${scriptPath}`} onClick={() => { onOpenScriptFile(scriptPath); }} />
    : null;
  return (
    <Section
      title={`${name} · ${folder.count}`}
      open={open}
      onOpenChange={setOpen}
      actions={errorBadge !== null || openButton !== null ? <>{errorBadge}{openButton}</> : undefined}
    >
      <FolderRows folder={folder} path={path} renderRow={renderRow} gridRows={gridRows} onOpenScriptFile={onOpenScriptFile} />
    </Section>
  );
}

function CreateObjectDialog({
  category,
  document,
  onClose
}: {
  category: ProjectHubListCategory;
  document: ProjectGuiDocument;
  onClose: () => void;
}) {
  const meta = CATEGORIES[category];
  if (meta.namedCreate !== undefined) {
    const { initial, draft } = meta.namedCreate;
    return (
      <NameDialog
        title={meta.addLabel}
        action="Add"
        initial={initial(document)}
        draft={draft}
        submit={(name) => runGuiEditCommand((request) => commands.applyGuiEdit(request, draft(name)))}
        onClose={onClose}
      />
    );
  }
  if (category === "controllers") {
    return (
      <Dialog open onOpenChange={(open) => { if (!open) onClose(); }} title="Add controller" size="md">
        <AddController newName={document.newControllerName} onApplied={onClose} />
      </Dialog>
    );
  }
  if (category === "inputDevices") {
    return (
      <Dialog open onOpenChange={(open) => { if (!open) onClose(); }} title="Add input device" size="md">
        <AddInputDevice document={document} onApplied={onClose} />
      </Dialog>
    );
  }
  return <AddScriptDialog onClose={onClose} />;
}

function ActionDialog({
  title,
  submitLabel,
  pendingLabel,
  canSubmit,
  onSubmit,
  onClose,
  children
}: {
  title: string;
  submitLabel: string;
  pendingLabel: string;
  canSubmit: boolean;
  onSubmit: () => Promise<void>;
  onClose: () => void;
  children: (saving: boolean) => ReactNode;
}) {
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const submit = async () => {
    if (!canSubmit || saving) return;
    setSaving(true);
    setError(null);
    try {
      await onSubmit();
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setSaving(false);
    }
  };
  return (
    <Dialog
      open
      onOpenChange={(open) => { if (!open && !saving) onClose(); }}
      title={title}
      size="sm"
      actions={<>
        <Button disabled={saving} onClick={onClose}>Cancel</Button>
        <Button variant="primary" disabled={!canSubmit || saving} onClick={() => { void submit(); }}>
          {saving ? pendingLabel : submitLabel}
        </Button>
      </>}
    >
      {children(saving)}
      {error !== null && <div className="kit-status-error" role="alert">{error}</div>}
    </Dialog>
  );
}

function AddScriptDialog({ onClose }: { onClose: () => void }) {
  const [kind, setKind] = useState<ProjectScriptKind>("effect");
  const [name, setName] = useState("");
  const slug = name.trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "");
  const typeName = slug.split("_").filter(Boolean).map((part) => (part[0]?.toUpperCase() ?? "") + part.slice(1)).join("");
  const valid = slug.length > 0 && /^[a-z]/.test(slug) && typeName.length > 0;

  return (
    <ActionDialog
      title="Add script"
      submitLabel="Create"
      pendingLabel="Creating…"
      canSubmit={valid}
      onClose={onClose}
      onSubmit={async () => {
        const dir = kind === "effect" ? "effects" : "operators";
        const fileName = `${slug}.donder`;
        const fullPath = `${dir}/${fileName}`;
        const entries = useAppStore.getState().snapshot?.projectEntries ?? [];
        if (!entries.some((entry) => entry.path === dir && entry.kind === "directory")) {
          await runSnapshotCommand(() => commands.createDirectory("", dir));
        }
        const created = await runSnapshotCommand(() => commands.createFile(dir, fileName));
        const tab = created.tabs.find((entry) => entry.path === fullPath);
        const template = kind === "effect"
          ? `effect ${typeName} {\n  param color: color;\n\n  sample { color }\n}\n`
          : `operator ${typeName} {\n  input input;\n\n  sample { input }\n}\n`;
        if (tab !== undefined) {
          await runSnapshotCommand(() => commands.updateDocument({
            projectEpoch: created.projectEpoch,
            path: fullPath,
            expectedDocumentRevision: tab.documentRevision,
            changes: [[{ range: { start: { line: 0, character: 0 }, end: { line: 0, character: 0 } }, text: template }]]
          }));
        }
        const latest = useAppStore.getState().snapshot;
        if (latest !== null) {
          const suggested = latest.diagnostics.find((diagnostic) =>
            diagnostic.path === fullPath
            && diagnostic.fix !== null
            && typeof diagnostic.fix === "object"
            && "include" in diagnostic.fix
          )?.fix;
          const inclusion = suggested !== undefined && suggested !== null && typeof suggested === "object" && "include" in suggested
            ? suggested.include
            : { document: fullPath, alias: dir };
          await runSnapshotCommand(() => commands.includeDocument(latest.projectEpoch, inclusion));
        }
        onClose();
        await navigateToScript(fullPath, typeName);
      }}
    >
      {(saving) => (
        <>
          <Field label="Kind">
            <Select<ProjectScriptKind> name="Script kind" value={kind} options={SCRIPT_KIND_OPTIONS} disabled={saving} onChange={setKind} />
          </Field>
          <Field label="Name" tip="Starts with a letter; creates a .donder script file">
            <TextField name="Script name" live autoFocus disabled={saving} value={name} placeholder={kind === "effect" ? "sparkle" : "dimmer"} onCommit={setName} />
          </Field>
        </>
      )}
    </ActionDialog>
  );
}

function NewFolderDialog({
  defaultDir,
  existingPaths,
  onClose
}: {
  defaultDir: string;
  existingPaths: Set<string>;
  onClose: () => void;
}) {
  const [name, setName] = useState("");
  const trimmed = name.trim();
  const validation = trimmed === "" ? "Name required"
    : trimmed === "." || trimmed === ".." || trimmed.includes("/") || trimmed.includes("\\") ? "Enter a single folder name"
    : null;

  return (
    <ActionDialog
      title="New folder"
      submitLabel="Create"
      pendingLabel="Creating…"
      canSubmit={validation === null}
      onClose={onClose}
      onSubmit={async () => {
        if (!existingPaths.has(defaultDir)) {
          await runSnapshotCommand(() => commands.createDirectory("", defaultDir));
        }
        await runSnapshotCommand(() => commands.createDirectory(defaultDir, trimmed));
        onClose();
      }}
    >
      {(saving) => (
        <Field label="Folder" error={name === "" ? null : validation}>
          <TextField name="Folder name" live autoFocus disabled={saving} value={name} placeholder="folder_name" onCommit={setName} />
        </Field>
      )}
    </ActionDialog>
  );
}

function MoveItemDialog({
  sourcePath,
  defaultDir,
  folders,
  onMove,
  onClose
}: {
  sourcePath: string;
  defaultDir: string;
  folders: string[];
  onMove: (destination: string) => Promise<void>;
  onClose: () => void;
}) {
  const fileName = sourcePath.split(/[\\/]/).pop() ?? sourcePath;
  const currentDir = sourcePath.split(/[\\/]/).slice(0, -1).join("/");
  const initialFolder = currentDir === defaultDir
    ? ""
    : currentDir.startsWith(`${defaultDir}/`) ? currentDir.slice(defaultDir.length + 1) : "";
  const [target, setTarget] = useState(initialFolder);
  const options: SelectOption<string>[] = [
    { value: "", label: "Top level" },
    ...folders.map((folder) => ({ value: folder, label: folder }))
  ];
  const destination = target === "" ? `${defaultDir}/${fileName}` : `${defaultDir}/${target}/${fileName}`;

  return (
    <ActionDialog
      title="Move to folder"
      submitLabel="Move"
      pendingLabel="Moving…"
      canSubmit={destination !== sourcePath}
      onClose={onClose}
      onSubmit={() => onMove(destination)}
    >
      {(saving) => (
        <Field label="Folder">
          <Select name="Destination folder" value={target} options={options} disabled={saving} onChange={setTarget} />
        </Field>
      )}
    </ActionDialog>
  );
}

function PathMoveConfirmDialog({
  plan,
  onCancel,
  onConfirm
}: {
  plan: WorkspacePathChangePlan | null;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  return (
    <Dialog
      open={plan !== null}
      onOpenChange={(open) => { if (!open) onCancel(); }}
      title="Move and update references"
      size="md"
      actions={<>
        <Button onClick={onCancel}>Cancel</Button>
        <Button variant="primary" autoFocus onClick={onConfirm}>Move</Button>
      </>}
    >
      <p><strong>{plan?.request.source}</strong> → <strong>{plan?.request.destination}</strong></p>
      <p className="dialog-warning">Moving updates project imports and clears undo history.</p>
    </Dialog>
  );
}

function AddController({ newName, onApplied }: { newName: string; onApplied: () => void }) {
  const [name, setName] = useState(newName);
  const edit = useCallback((config: SetupControllerConfig, ports: SetupControllerPort[]): GuiEdit =>
    ({ type: "project", edit: { type: "addController", config, ports, name: name.trim() } }), [name]);
  return <>
    <NewName name={name} onChange={setName} />
    <ControllerForm edit={edit} onApplied={onApplied} />
  </>;
}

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
