import { AlertTriangle, CheckCircle2, FolderOpen, Wrench } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { commands, errorMessage } from "../api";
import { flushDocumentSync, runSnapshotCommand, useAppStore } from "../store";
import { THEME_METRICS } from "../theme";
import type { ProjectRepairPlan, RepairCategory, RepairChoice, RepairIssue, RepairOption } from "../types";
import { countOf } from "./count";
import { useGuiHub } from "./gui/guiHub";
import { Button, Dialog, Select, Tip, type SelectOption } from "./kit";

const CATEGORY_LABEL: Record<RepairCategory, string> = {
  scriptSchema: "Script change",
  missingImport: "Missing import",
  unreferencedDocument: "Unreferenced file",
  syntaxFix: "Quick fix"
};

export function RecoveryWizardDialog() {
  const { open, extraScriptPaths } = useGuiHub((state) => state.repairWizard);
  const closeRepairWizard = useGuiHub((state) => state.closeRepairWizard);
  const extraKey = extraScriptPaths.join("\0");
  if (!open) return null;
  return (
    <RecoveryWizardModal
      key={extraKey}
      extraKey={extraKey}
      onClose={closeRepairWizard}
    />
  );
}

function RecoveryWizardModal({
  extraKey,
  onClose
}: {
  extraKey: string;
  onClose: () => void;
}) {
  const snapshot = useAppStore((store) => store.snapshot);

  const [plan, setPlan] = useState<ProjectRepairPlan | null>(null);
  const [loading, setLoading] = useState(true);
  const [applying, setApplying] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selectedOptions, setSelectedOptions] = useState<Record<string, string>>({});
  const [selectedPaths, setSelectedPaths] = useState<Record<string, string>>({});

  useEffect(() => {
    let cancelled = false;
    const scripts = extraKey === "" ? [] : extraKey.split("\0");
    void flushDocumentSync()
      .then(() => commands.analyzeProjectRepairs(scripts))
      .then((nextPlan) => {
        if (cancelled) return;
        setPlan(nextPlan);
        const defaults: Record<string, string> = {};
        for (const issue of nextPlan.issues) {
          defaults[issue.id] = issue.options[0]?.id ?? "skip";
        }
        setSelectedOptions(defaults);
        setSelectedPaths({});
      })
      .catch((caught: unknown) => {
        if (!cancelled) setError(errorMessage(caught));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [extraKey]);

  const activeChoices = useMemo<RepairChoice[]>(() => {
    if (plan === null) return [];
    const choices: RepairChoice[] = [];
    for (const issue of plan.issues) {
      const optionId = selectedOptions[issue.id] ?? issue.options[0]?.id ?? "skip";
      if (optionId === "skip") continue;
      choices.push({
        issueId: issue.id,
        optionId,
        filePath: selectedPaths[issue.id] ?? null
      });
    }
    return choices;
  }, [plan, selectedOptions, selectedPaths]);

  const missingRequiredFile = useMemo(() => {
    if (plan === null) return false;
    for (const choice of activeChoices) {
      const issue = plan.issues.find((item) => item.id === choice.issueId);
      const option = issue?.options.find((item) => item.id === choice.optionId);
      if (option?.needsFilePath === true && (choice.filePath === null || choice.filePath.trim() === "")) {
        return true;
      }
    }
    return false;
  }, [plan, activeChoices]);

  const applyRepairs = async () => {
    if (snapshot === null || activeChoices.length === 0 || missingRequiredFile) return;
    setApplying(true);
    setError(null);
    const scripts = extraKey === "" ? [] : extraKey.split("\0");
    try {
      await runSnapshotCommand(() =>
        commands.applyProjectRepairs(snapshot.projectEpoch, scripts, activeChoices)
      );
      onClose();
    } catch (caught: unknown) {
      setError(errorMessage(caught));
    } finally {
      setApplying(false);
    }
  };

  const browseFile = async (issueId: string, filter: string | null) => {
    setError(null);
    try {
      const chosen = await commands.chooseRepairFile(filter);
      if (chosen !== null) {
        setSelectedPaths((current) => ({ ...current, [issueId]: chosen }));
      }
    } catch (caught: unknown) {
      setError(errorMessage(caught));
    }
  };

  const applyLabel = activeChoices.length === 0
    ? "Apply repairs"
    : `Apply ${countOf(activeChoices.length, "repair")}`;

  return (
    <Dialog
      open
      onOpenChange={(next) => { if (!next && !applying) onClose(); }}
      title="Repair Project"
      size="md"
      className="repair-wizard-dialog"
      actions={
        <>
          <Button variant="ghost" disabled={applying} onClick={onClose}>
            {plan !== null && plan.issues.length === 0 ? "Close" : "Cancel"}
          </Button>
          {plan !== null && plan.issues.length > 0 && (
            <Button
              variant="primary"
              icon={Wrench}
              disabled={loading || applying || activeChoices.length === 0 || missingRequiredFile}
              onClick={() => { void applyRepairs(); }}
            >
              {applying ? "Applying…" : applyLabel}
            </Button>
          )}
        </>
      }
    >
      {error !== null && (
        <div className="repair-wizard-error" role="alert">
          <AlertTriangle size={THEME_METRICS.iconSizeSmall} aria-hidden />
          <span>{error}</span>
        </div>
      )}

      {loading && (
        <p className="repair-wizard-empty">Checking project for repairable issues…</p>
      )}

      {!loading && plan !== null && plan.issues.length === 0 && (
        <div className="repair-wizard-clean">
          <CheckCircle2 size={THEME_METRICS.iconSizeSmall} aria-hidden />
          <div>
            <strong>No repairable issues found</strong>
            {plan.scannedDeferred.length > 0 ? (
              <p>Checked {countOf(plan.scannedDeferred.length, "unopened show")} — everything matches the current definitions.</p>
            ) : (
              <p>Any remaining syntax errors can be edited directly in text mode.</p>
            )}
          </div>
        </div>
      )}

      {!loading && plan !== null && plan.issues.length > 0 && (
        <div className="repair-wizard-body">
          {plan.scannedDeferred.length > 0 && (
            <p className="repair-wizard-note">
              Checked {countOf(plan.scannedDeferred.length, "affected unopened show")}.
            </p>
          )}
          <div className="repair-wizard-list">
            {plan.issues.map((issue) => (
              <RepairIssueRow
                key={issue.id}
                issue={issue}
                selectedOptionId={selectedOptions[issue.id] ?? issue.options[0]?.id ?? "skip"}
                selectedPath={selectedPaths[issue.id] ?? null}
                disabled={applying}
                onSelectOption={(optionId) => {
                  setSelectedOptions((current) => ({ ...current, [issue.id]: optionId }));
                }}
                onBrowse={(filter) => { void browseFile(issue.id, filter); }}
              />
            ))}
          </div>
        </div>
      )}
    </Dialog>
  );
}

function RepairIssueRow({
  issue,
  selectedOptionId,
  selectedPath,
  disabled,
  onSelectOption,
  onBrowse
}: {
  issue: RepairIssue;
  selectedOptionId: string;
  selectedPath: string | null;
  disabled: boolean;
  onSelectOption: (optionId: string) => void;
  onBrowse: (filter: string | null) => void;
}) {
  const selectOptions = useMemo<SelectOption<string>[]>(
    () => [
      ...issue.options.map((option) => ({ value: option.id, label: option.label })),
      { value: "skip", label: "Skip" }
    ],
    [issue.options]
  );

  const selectedOption: RepairOption | undefined = issue.options.find(
    (option) => option.id === selectedOptionId
  );

  const visibleFiles = issue.affectedFiles.slice(0, 3);
  const extraFiles = issue.affectedFiles.length - visibleFiles.length;

  return (
    <div className="repair-wizard-issue">
      <div className="repair-wizard-issue-header">
        <span className="repair-wizard-category">{CATEGORY_LABEL[issue.category]}</span>
        <strong className="repair-wizard-issue-title">{issue.title}</strong>
        <span className="repair-wizard-issue-count">
          {countOf(issue.affectedFiles.length, "file")}
        </span>
      </div>
      <p className="repair-wizard-issue-summary">{issue.summary}</p>
      {issue.affectedFiles.length > 0 && (
        <div className="repair-wizard-files">
          {visibleFiles.map((file) => (
            <code key={file}>{file}</code>
          ))}
          {extraFiles > 0 && (
            <Tip label={issue.affectedFiles.slice(3).join("\n")}>
              <span className="repair-wizard-files-more">+{extraFiles} more</span>
            </Tip>
          )}
        </div>
      )}
      <div className="repair-wizard-choice">
        <Select
          name={`Repair action for ${issue.title}`}
          value={selectedOptionId}
          options={selectOptions}
          disabled={disabled}
          onChange={onSelectOption}
        />
        {selectedOption?.needsFilePath === true && (
          <div className="repair-wizard-file-picker">
            <Button
              icon={FolderOpen}
              disabled={disabled}
              onClick={() => { onBrowse(selectedOption.fileFilter); }}
            >
              Browse…
            </Button>
            <span className={selectedPath === null ? "repair-wizard-file-placeholder" : "repair-wizard-file-selected"}>
              {selectedPath ?? "Choose a file…"}
            </span>
          </div>
        )}
      </div>
      {selectedOption?.description !== null && selectedOption?.description !== undefined && (
        <p className={`repair-wizard-option-note${selectedOption.destructive ? " destructive" : ""}`}>
          {selectedOption.description}
        </p>
      )}
    </div>
  );
}
