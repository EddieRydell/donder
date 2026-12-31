import { AlertTriangle, CircleX, FileInput, FileText, FolderOpen, RefreshCw, Wrench } from "lucide-react";
import { useMemo } from "react";
import { commands } from "../../api";
import { runCommand } from "../../commandRegistry";
import { runSnapshotCommand, type AppStaticSnapshot } from "../../store";
import { THEME_METRICS } from "../../theme";
import type { IoDiagnostic } from "../../types";
import { sameWorkspacePath } from "../../workspace/helpers";
import { navigateToText } from "../../workspace/navigation";
import { Button } from "../kit";
import { useGuiHub } from "./guiHub";

/** Calm core-project recovery view shown in GUI mode when a required project file cannot load. */
export function ProjectRecoveryView({ snapshot }: { snapshot: AppStaticSnapshot }) {
  const errors = useMemo(
    () => snapshot.diagnostics.filter((diagnostic) => diagnostic.severity === "error"),
    [snapshot.diagnostics]
  );
  const groups = useMemo(() => {
    const byPath = new Map<string, IoDiagnostic[]>();
    for (const diagnostic of errors) {
      const entry = snapshot.projectEntries.find((candidate) =>
        sameWorkspacePath(diagnostic.path, candidate.path, snapshot.projectRoot)
      );
      const path = entry?.path ?? diagnostic.path;
      const list = byPath.get(path) ?? [];
      list.push(diagnostic);
      byPath.set(path, list);
    }
    return [...byPath.entries()];
  }, [errors, snapshot.projectEntries, snapshot.projectRoot]);

  const versionMismatch = errors.some((diagnostic) =>
    diagnostic.message.includes("newer version of Donder")
    || diagnostic.message.includes("older version of Donder")
  );
  const hasConflict = snapshot.tabs.some((tab) => tab.externalState !== "current");
  const primary = errors[0];
  const primaryPath = groups[0]?.[0] ?? snapshot.activeFile ?? "project.data.donder";

  const heading = versionMismatch
    ? "Incompatible project version"
    : hasConflict
      ? "Project file changed on disk"
      : "Project needs repair";
  const subtitle = versionMismatch
    ? "This project uses a different Donder format version than this app supports."
    : hasConflict
      ? "A project file was modified outside Donder while it had unsaved changes."
      : "A core project file could not be loaded. Repair the issue below or reload from disk.";

  return (
    <section className="project-recovery" aria-label={heading}>
      <div className="project-recovery-card">
        <header className="project-recovery-header">
          <AlertTriangle size={THEME_METRICS.iconSizeSmall} aria-hidden className="project-recovery-icon" />
          <div>
            <h2>{heading}</h2>
            <p>{subtitle}</p>
          </div>
        </header>

        {groups.length > 0 && (
          <div className="project-recovery-files">
            {groups.map(([path, diagnostics]) => {
              const first = diagnostics[0];
              return (
                <div className="project-recovery-file" key={path}>
                  <div className="project-recovery-file-header">
                    <strong>{path}</strong>
                    <Button
                      variant="ghost"
                      icon={FileText}
                      onClick={() => { void navigateToText(path, first?.range ?? null); }}
                    >
                      Repair in text
                    </Button>
                  </div>
                  <ul className="project-recovery-diagnostics">
                    {diagnostics.map((diagnostic, index) => (
                      <li key={`${diagnostic.code}:${index}`}>
                        <CircleX size={THEME_METRICS.iconSizeExtraSmall} aria-hidden className="project-recovery-error-icon" />
                        <span className="project-recovery-message">
                          {diagnostic.message}
                          {diagnostic.range !== null && (
                            <small>Line {diagnostic.range.start.line + 1}, col {diagnostic.range.start.character + 1}</small>
                          )}
                        </span>
                        {diagnostic.fix !== null && typeof diagnostic.fix === "object" && "include" in diagnostic.fix && (
                          <Button
                            variant="ghost"
                            icon={FileInput}
                            onClick={() => {
                              const fix = diagnostic.fix;
                              if (fix === null || typeof fix !== "object" || !("include" in fix)) return;
                              const inclusion = fix.include;
                              void runSnapshotCommand(() => commands.includeDocument(snapshot.projectEpoch, inclusion));
                            }}
                          >
                            Import
                          </Button>
                        )}
                      </li>
                    ))}
                  </ul>
                </div>
              );
            })}
          </div>
        )}

        <footer className="project-recovery-actions">
          <Button
            icon={Wrench}
            onClick={() => { useGuiHub.getState().openRepairWizard(); }}
          >
            Repair wizard…
          </Button>
          <Button
            icon={FileText}
            onClick={() => { void navigateToText(primaryPath, primary?.range ?? null); }}
          >
            Repair in text
          </Button>
          <Button
            icon={RefreshCw}
            onClick={() => { void runSnapshotCommand(commands.reconcileExternalFiles); }}
          >
            Reload from disk
          </Button>
          <Button
            variant="ghost"
            icon={FolderOpen}
            onClick={() => { runCommand("file.openProject"); }}
          >
            Open another project
          </Button>
        </footer>
      </div>
    </section>
  );
}
