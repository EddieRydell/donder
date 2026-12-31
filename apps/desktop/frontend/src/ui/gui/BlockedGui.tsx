import { ChevronLeft, CircleX, FileText, RefreshCw, Wrench } from "lucide-react";
import { commands } from "../../api";
import { isGuiShell } from "../../editorViewMode";
import { runSnapshotCommand, useAppStore } from "../../store";
import { THEME_METRICS } from "../../theme";
import type { IoDiagnostic } from "../../types";
import { navigateToText, openProjectHub } from "../../workspace/navigation";
import { focusSidebar } from "../uiEvents";
import { Button } from "../kit";
import { useGuiHub } from "./guiHub";

export function BlockedGui({
  reason,
  diagnostics
}: {
  reason: string;
  diagnostics: IoDiagnostic[];
}) {
  const snapshot = useAppStore((store) => store.snapshot);
  const guiShell = isGuiShell(snapshot);
  const primaryDiagnostic = diagnostics[0];
  const targetPath = primaryDiagnostic?.path ?? snapshot?.activeFile ?? null;
  return (
    <div className="gui-blocked">
      <div className="gui-blocked-card">
        <div className="gui-blocked-header">
          <CircleX size={THEME_METRICS.iconSizeSmall} aria-hidden className="project-recovery-error-icon" />
          <strong>{reason}</strong>
        </div>
        {diagnostics.length > 0 && (
          <ul className="gui-diagnostics">
            {diagnostics.map((diagnostic, index) => (
              <li key={`${diagnostic.path}-${index}`}>
                <span>{diagnostic.message}</span>
                {diagnostic.range !== null && (
                  <small>Line {diagnostic.range.start.line + 1}, col {diagnostic.range.start.character + 1}</small>
                )}
              </li>
            ))}
          </ul>
        )}
        <div className="gui-blocked-actions">
          <Button icon={Wrench} onClick={() => { useGuiHub.getState().openRepairWizard(); }}>
            Repair wizard…
          </Button>
          {targetPath !== null && (
            <Button icon={FileText} onClick={() => { void navigateToText(targetPath, primaryDiagnostic?.range ?? null); }}>
              Repair in text
            </Button>
          )}
          <Button icon={RefreshCw} onClick={() => { void runSnapshotCommand(commands.reconcileExternalFiles); }}>
            Reload
          </Button>
          {guiShell ? (
            <Button variant="ghost" icon={ChevronLeft} onClick={() => { void openProjectHub(); }}>
              Back to Project
            </Button>
          ) : (
            <Button variant="ghost" onClick={() => { focusSidebar("problems"); }}>
              Problems
            </Button>
          )}
        </div>
      </div>
    </div>
  );
}
