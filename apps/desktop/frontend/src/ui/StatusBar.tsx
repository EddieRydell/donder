import { projectLabel, desktop, cloudSaved } from "#host";
import { useEffect, useState } from "react";
import { Dialog, Tip } from "./kit";
import { AlertTriangle, CheckCircle2, CircleAlert, CircleX, FolderOpen, Link2, Unlink, Save, Wrench } from "lucide-react";
import { useWebsiteControls } from "../host/controls";
import { focusSidebar } from "./uiEvents";
import { effectiveEditorViewMode, isGuiShell } from "../editorViewMode";
import { THEME_METRICS } from "../theme";
import { useAppStore, type AppStaticSnapshot } from "../store";
import { displayedProjectHealth, severityCounts } from "../workspace/helpers";
import { ProblemsView } from "../workspace/ProblemsView";
import { countOf } from "./count";
import { useUnplacedRefusal } from "./gui/problems";
import { useDocumentUi } from "./gui/documentUi";
import { useGuiHub } from "./gui/guiHub";

export function StatusBar({ snapshot }: { snapshot: AppStaticSnapshot }) {
  const connection = useWebsiteControls((controls) => controls.status);
  const account = useWebsiteControls((controls) => controls.account);
  const editsPending = useAppStore((store) => store.documentEditsPending);
  const settledHealth = useAppStore((store) => store.settledProjectHealth);
  const failures = useSystemFailures(snapshot);
  const refusal = useUnplacedRefusal();
  const buffer = snapshot.activeBuffer;
  const pending = snapshot.pendingSaves;
  const localDirty = effectiveEditorViewMode(snapshot) === "text" && buffer !== null && editsPending;
  const saveLabel = pending.some((document) => document.state.type === "conflict") ? "File conflict"
    : pending.some((document) => document.state.type === "failed") ? "Save failed"
    : localDirty ? "Unsaved"
    : pending.some((document) => document.state.type === "saving") ? "Saving"
    : pending.length > 0 ? "Unsaved" : desktop ? "Saved" : cloudSaved() ? "Saved to cloud" : "Not saved to cloud";
  // Conflicts and failures show at once; "Unsaved" and "Saving" only once they last.
  const shownSaveLabel = useSteadyLabel(saveLabel, desktop && (saveLabel === "Unsaved" || saveLabel === "Saving"));
  const saveTooltip = pending.length > 0
    ? pending.map((document) => `${document.path}: ${document.state.type === "failed" ? document.state.message : document.state.type}`).join(" · ")
    : localDirty ? "The active editor has unsaved changes." : !desktop && !cloudSaved() ? "Use File → Save All to keep this draft." : "All project files are saved.";
  const { errorCount: errors, warningCount: warnings } = severityCounts(snapshot.diagnostics);
  const projectParts = snapshot.projectRoot?.replace(/\\/g, "/").split("/") ?? [];
  const projectName = projectLabel(projectParts[projectParts.length - 1] ?? "No project");
  const health = displayedProjectHealth(snapshot, settledHealth);
  const steadyStatus = useSteadyLabel(snapshot.status, snapshot.projectHealth === "checking");
  // A refused edit no field shows is the latest thing to say.
  const status = refusal ?? steadyStatus;
  const guiShell = isGuiShell(snapshot);
  const problemsOpen = useGuiHub((state) => state.problemsOpen);
  const setProblemsOpen = useGuiHub((state) => state.setProblemsOpen);
  const openRepairWizard = useGuiHub((state) => state.openRepairWizard);
  const hasFixableDiagnostics = snapshot.diagnostics.some((diagnostic) => diagnostic.fix !== null);
  const openProblems = () => {
    if (guiShell) setProblemsOpen(true);
    else focusSidebar("problems");
  };
  return (
    <footer className="status-bar">
      <StatusChip
        label={health === "invalid" ? `${projectName} · Invalid` : health === "checking" ? `${projectName} · Checking` : projectName}
        tooltip={projectHealthTooltip(health, snapshot.projectRoot)}
        icon={<FolderOpen size={THEME_METRICS.iconSizeSmall} />}
        tone={`project-health-${health}`}
        {...(health === "invalid"
          ? { onClick: openProblems }
          : {})}
      />
      {status === "" ? <span className="status-spacer" /> : <Tip label={status}><span className="status-spacer">{status}</span></Tip>}
      {account !== undefined && <StatusChip label={account.label} tooltip={account.label} onClick={() => { account.run(); }} icon={null} />}
      {connection !== undefined && <StatusChip label="" tooltip={connection.message} icon={
        connection.connected
          ? <Link2 size={THEME_METRICS.iconSizeSmall} aria-label={connection.message} />
          : <Unlink size={THEME_METRICS.iconSizeSmall} aria-label={connection.message} />
      } />}
      {snapshot.projectRoot !== null && (
        <StatusChip label={shownSaveLabel} tooltip={saveTooltip}
          icon={<Save size={THEME_METRICS.iconSizeSmall} />} />
      )}
      {failures.length > 0 && <StatusChip label="" tooltip={failures.join(" · ")}
        icon={<CircleAlert size={THEME_METRICS.iconSizeSmall} aria-label="Failure" />} tone="status-problem" />}
      {snapshot.projectRoot !== null && (errors > 0 || hasFixableDiagnostics) && (
        <StatusChip
          label="Repair"
          tooltip="Open Recovery Wizard"
          icon={<Wrench size={THEME_METRICS.iconSizeSmall} />}
          onClick={() => { openRepairWizard(); }}
        />
      )}
      <StatusChip
        label={String(errors)}
        tooltip={countOf(errors, "error")}
        icon={errors > 0
          ? <CircleX size={THEME_METRICS.iconSizeSmall} />
          : <CheckCircle2 size={THEME_METRICS.iconSizeSmall} />}
        tone={errors > 0 ? "status-problem" : "status-ok"}
        onClick={openProblems}
      />
      <StatusChip
        label={String(warnings)}
        tooltip={countOf(warnings, "warning")}
        icon={<AlertTriangle size={THEME_METRICS.iconSizeSmall} />}
        tone={warnings > 0 ? "status-warning" : ""}
        onClick={openProblems}
      />
      <Dialog open={guiShell && problemsOpen} onOpenChange={setProblemsOpen} title="Problems" size="md" className="problems-dialog">
        {snapshot.diagnostics.length === 0
          ? <p>No problems found.</p>
          : <ProblemsView snapshot={snapshot} onNavigate={() => { setProblemsOpen(false); }} />}
      </Dialog>
    </footer>
  );
}

/** What failed outside an edit and has not succeeded since: commands, saves, rendering and the preview. */
function useSystemFailures(snapshot: AppStaticSnapshot): string[] {
  const failures = useAppStore((store) => store.failures);
  // The layer graph editor shows its own graph while it edits; the render follows once it closes.
  const graphEditing = useDocumentUi((ui) => ui.graphOpen);
  return [
    ...Object.values(failures),
    ...(!graphEditing && snapshot.renderError !== null && snapshot.renderError !== "" ? [snapshot.renderError] : []),
    ...(snapshot.previewError !== null && snapshot.previewError !== "" ? [snapshot.previewError] : [])
  ];
}

function projectHealthTooltip(health: AppStaticSnapshot["projectHealth"], projectRoot: string | null): string {
  if (health === "invalid") {
    return "A core project file has errors and needs repair.";
  }
  return projectRoot ?? "No project is open";
}

function StatusChip({
  label,
  tooltip,
  icon,
  tone = "",
  onClick
}: {
  label: string;
  tooltip: string;
  icon: React.ReactNode;
  tone?: string;
  onClick?: () => void;
}) {
  const content = onClick === undefined
    ? <span className={`status-chip ${tone}`}>{icon}{label}</span>
    : <button type="button" className={`status-chip ${tone}`} onClick={onClick}>{icon}{label}</button>;
  return <Tip label={tooltip}>{content}</Tip>;
}

/**
 * Shows a transient label only once it lasts; until then the label shown before stays. Each
 * keystroke autosaves and re-checks the project within milliseconds, so without this the
 * save and status labels would flash on every keystroke.
 */
function useSteadyLabel(label: string, transient: boolean): string {
  // A label that starts transient has nothing before it to keep showing, so it waits blank.
  const [shown, setShown] = useState(transient ? "" : label);
  if (!transient && shown !== label) setShown(label);
  useEffect(() => {
    if (!transient) return;
    const timer = window.setTimeout(() => { setShown(label); }, THEME_METRICS.unsavedIndicatorDelayMs);
    return () => { window.clearTimeout(timer); };
  }, [label, transient]);
  return transient ? shown : label;
}


