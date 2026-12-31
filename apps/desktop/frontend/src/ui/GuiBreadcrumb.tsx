import { ChevronDown, ChevronLeft, ChevronRight, Wrench } from "lucide-react";
import { isGuiShell } from "../editorViewMode";
import { openGuiParent, useAppStore, type AppStaticSnapshot } from "../store";
import type { GuiDocumentRequest, GuiObjectRef, ProjectGuiDocument } from "../types";
import { THEME_METRICS } from "../theme";
import { guiRequestKind } from "../workspace/guiIdentity";
import {
  navigateBackInGui,
  navigateToGuiObject,
  navigateToReturnStep,
  navigateToScript
} from "../workspace/navigation";
import { countOf } from "./count";
import {
  CATEGORY_LABELS,
  categoryForKind,
  useGuiHub,
  type ProjectHubListCategory
} from "./gui/guiHub";
import { Button, MenuButton, Tip, type MenuEntry } from "./kit";

function siblingObjects(document: ProjectGuiDocument, category: ProjectHubListCategory): GuiObjectRef[] {
  switch (category) {
    case "sequences": return document.sequences;
    case "consoles": return document.consoles;
    case "controllers": return document.controllers.map((controller) => controller.sourceRef);
    case "inputDevices": return document.inputDevices.map((device) => device.sourceRef);
    case "fixtures": return document.fixtures;
    case "curves": return document.curves.map((curve) => curve.sourceRef);
    case "gradients": return document.gradients.map((gradient) => gradient.sourceRef);
    case "scripts": return document.scripts.map((script) => script.sourceRef);
  }
}

/**
 * In GUI mode: `‹ Category / Object ▾` (or `‹ Caller / Object` when drilled in from another
 * workspace, independent of file layout). In Text mode: same-file nested parents.
 */
export function GuiBreadcrumb({ snapshot, request }: { snapshot: AppStaticSnapshot; request: GuiDocumentRequest | null }) {
  const parents = useAppStore((store) => store.guiParents);
  const pending = useAppStore((store) => store.guiEditPending);
  const returnStack = useGuiHub((state) => state.returnStack);
  const openRepairWizard = useGuiHub((state) => state.openRepairWizard);
  const cachedProject = useGuiHub((state) => state.projectDoc);
  const guiShell = isGuiShell(snapshot);
  const projectDoc = cachedProject !== null && cachedProject.epoch === snapshot.projectEpoch
    ? cachedProject.document
    : null;
  const scriptImpact = snapshot.scriptImpact !== null
    && snapshot.scriptImpact.path === snapshot.activeFile
    ? snapshot.scriptImpact
    : null;
  const impactPrompt = scriptImpact !== null && (
    <Button
      variant="ghost"
      icon={Wrench}
      className="gui-breadcrumb-deferred"
      tip="This script changed and breaks shows that use it. Open Repair Project to update them."
      disabled={pending}
      onClick={() => { openRepairWizard([scriptImpact.path]); }}
    >
      {countOf(scriptImpact.affectedCount, "show")} affected · Repair…
    </Button>
  );

  if (!guiShell) {
    const current = request === null ? null : request.objectKey;
    return <nav className="gui-breadcrumb" aria-label="Opened from">
      {request !== null && parents.map((parent, depth) => {
        const name = parent.request.objectKey;
        return <span className="gui-breadcrumb-step" key={depth}>
          <Button variant="ghost" tip={name} disabled={pending} onClick={() => { openGuiParent(depth); }}><span className="gui-breadcrumb-label">{name}</span></Button>
          <ChevronRight size={THEME_METRICS.iconSizeSmall} aria-hidden />
        </span>;
      })}
      {current !== null && <Tip label={current}><span className="gui-breadcrumb-current" aria-current="page">{current}</span></Tip>}
      {impactPrompt}
    </nav>;
  }

  const isScript = snapshot.activeBuffer?.syntax === "script";
  const kind = isScript ? "script" : guiRequestKind(request, snapshot.activeDocumentDescriptor);
  const category = categoryForKind(kind);
  const immediateCaller = returnStack[returnStack.length - 1];
  const backLabel = immediateCaller !== undefined
    ? immediateCaller.label
    : category !== null
      ? CATEGORY_LABELS[category]
      : "Project";
  const currentLabel = isScript
    ? (snapshot.activeBuffer?.name.replace(/\.donder$/i, "") ?? snapshot.activeFile ?? "")
    : (request?.objectKey ?? "");

  const siblingEntries: MenuEntry[] = (() => {
    if (projectDoc === null || category === null || returnStack.length > 0) return [];
    if (category === "scripts") {
      const uniquePaths = [...new Set(projectDoc.scripts.map((script) => script.sourceRef.path))].sort();
      if (uniquePaths.length < 2) return [];
      return uniquePaths.map((path) => ({
        type: "action",
        label: path.replace(/\.donder$/i, ""),
        checked: path === snapshot.activeFile,
        onSelect: () => { void navigateToScript(path); }
      }));
    }
    const items = siblingObjects(projectDoc, category);
    if (items.length < 2) return [];
    return items.map((item) => ({
      type: "action",
      label: item.objectKey,
      checked: request !== null && item.path === request.path && item.objectKey === request.objectKey,
      onSelect: () => { void navigateToGuiObject(item); }
    }));
  })();

  return <nav className="gui-breadcrumb" aria-label="Navigation">
    <Button
      variant="ghost"
      icon={ChevronLeft}
      tip={`Back to ${backLabel}`}
      command="file.closeEditor"
      disabled={pending}
      onClick={() => { void navigateBackInGui(); }}
    >
      {backLabel}
    </Button>
    {returnStack.length > 1 && returnStack.slice(0, -1).map((step, depth) => (
      <span className="gui-breadcrumb-step" key={depth}>
        <ChevronRight size={THEME_METRICS.iconSizeSmall} aria-hidden className="gui-breadcrumb-sep" />
        <Button variant="ghost" tip={step.label} disabled={pending} onClick={() => { void navigateToReturnStep(depth); }}>
          <span className="gui-breadcrumb-label">{step.label}</span>
        </Button>
      </span>
    ))}
    {currentLabel !== "" && <>
      <ChevronRight size={THEME_METRICS.iconSizeSmall} aria-hidden className="gui-breadcrumb-sep" />
      {siblingEntries.length > 0
        ? <MenuButton entries={siblingEntries}>
          <Button variant="ghost" className="gui-breadcrumb-switcher" disabled={pending}>
            <span className="gui-breadcrumb-current" aria-current="page">{currentLabel}</span>
            <ChevronDown size={THEME_METRICS.iconSizeExtraSmall} aria-hidden />
          </Button>
        </MenuButton>
        : <Tip label={isScript ? (snapshot.activeFile ?? currentLabel) : currentLabel}>
          <span className="gui-breadcrumb-current" aria-current="page">{currentLabel}</span>
        </Tip>}
    </>}
    {impactPrompt}
  </nav>;
}
