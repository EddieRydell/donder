import { AlertTriangle, CircleX, FileInput, Wrench } from "lucide-react";
import { useMemo } from "react";
import { commands } from "../api";
import { runSnapshotCommand } from "../store";
import { THEME_METRICS } from "../theme";
import type { AppSnapshot } from "../types";
import type { AppStaticSnapshot } from "../store";
import { sameWorkspacePath, severityCounts } from "./helpers";
import { navigateToText } from "./navigation";
import { Badge, Button, IconButton } from "../ui/kit";
import { useGuiHub } from "../ui/gui/guiHub";
import { countOf } from "../ui/count";

export function ProblemsView({ snapshot, onNavigate }: { snapshot: AppStaticSnapshot; onNavigate?: () => void }) {
  const groups = useMemo(() => {
    const values = new Map<string, AppSnapshot["diagnostics"]>();
    for (const diagnostic of snapshot.diagnostics) {
      const entry = snapshot.projectEntries.find((candidate) =>
        sameWorkspacePath(diagnostic.path, candidate.path, snapshot.projectRoot)
      );
      const path = entry?.path ?? diagnostic.path;
      const group = values.get(path) ?? [];
      group.push(diagnostic);
      values.set(path, group);
    }
    return [...values.entries()].map(([path, diagnostics]) => [
      path,
      [...diagnostics].sort((left, right) => {
        const leftPosition = left.range?.start ?? {
          line: Number.MAX_SAFE_INTEGER,
          character: Number.MAX_SAFE_INTEGER
        };
        const rightPosition = right.range?.start ?? {
          line: Number.MAX_SAFE_INTEGER,
          character: Number.MAX_SAFE_INTEGER
        };
        return leftPosition.line - rightPosition.line
          || leftPosition.character - rightPosition.character;
      })
    ] as const);
  }, [snapshot.diagnostics, snapshot.projectEntries, snapshot.projectRoot]);
  const { errorCount: errors, warningCount: warnings } = severityCounts(snapshot.diagnostics);
  return (
    <section className="sidebar-view problems-view" aria-label="Problems">
      <header className="sidebar-view-header">
        <h2>Problems</h2>
        <div className="sidebar-toolbar">
          {(errors > 0 || warnings > 0) && (
            <IconButton
              icon={Wrench}
              label="Repair Project"
              command="project.repair"
              onClick={() => { useGuiHub.getState().openRepairWizard(); }}
            />
          )}
          <Badge icon={CircleX} tip={countOf(errors, "error")}>{errors}</Badge>
          <Badge icon={AlertTriangle} tip={countOf(warnings, "warning")}>{warnings}</Badge>
        </div>
      </header>
      <div className="sidebar-scroll">
        {groups.map(([path, diagnostics]) => (
          <section key={path} className="problem-file-group">
            <h3>{path}</h3>
            {diagnostics.map((diagnostic, index) => {
              const Icon = diagnostic.severity === "error" ? CircleX : AlertTriangle;
              return (
                <div className="problem-entry" key={`${diagnostic.code}:${index}`}>
                  <button
                    type="button"
                    className="problem-primary-location"
                    onClick={() => {
                      onNavigate?.();
                      void navigateToText(path, diagnostic.range);
                    }}
                  >
                    <Icon size={THEME_METRICS.iconSizeSmall} />
                    <span>
                      {diagnostic.message}
                      {diagnostic.detail !== null && <em>{diagnostic.detail}</em>}
                      <small>
                        {diagnostic.code}
                        {diagnostic.range !== null
                          ? ` · ${diagnostic.range.start.line + 1}:${diagnostic.range.start.character + 1}`
                          : ""}
                      </small>
                    </span>
                  </button>
                  {diagnostic.fix !== null && typeof diagnostic.fix === "object" && "include" in diagnostic.fix && (
                    <Button
                      variant="ghost"
                      icon={FileInput}
                      className="problem-fix"
                      tip="Import this document from the project root"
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
                  {diagnostic.fix === "scriptRepair" && (
                    <Button
                      variant="ghost"
                      icon={Wrench}
                      className="problem-fix"
                      tip="Open Repair Project to fix this mismatch"
                      onClick={() => { useGuiHub.getState().openRepairWizard(); }}
                    >
                      Repair…
                    </Button>
                  )}
                  {diagnostic.related.map((related, relatedIndex) => (
                    <button
                      type="button"
                      className="problem-related-location"
                      key={`${related.path}:${relatedIndex}`}
                      onClick={() => {
                        onNavigate?.();
                        void navigateToText(related.path, related.range);
                      }}
                    >
                      {related.message} · {related.path}
                      {related.range !== null
                        ? `:${related.range.start.line + 1}:${related.range.start.character + 1}`
                        : ""}
                    </button>
                  ))}
                </div>
              );
            })}
          </section>
        ))}
      </div>
    </section>
  );
}
