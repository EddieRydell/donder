import { create } from "zustand";
import type { GuiObjectRef, ObjectKind, ProjectGuiDocument } from "../../types";

export type ProjectHubListCategory =
  | "sequences"
  | "consoles"
  | "controllers"
  | "inputDevices"
  | "fixtures"
  | "curves"
  | "gradients"
  | "scripts";

export type ProjectHubCategory = ProjectHubListCategory | "outputs";

export const CATEGORY_LABELS: Record<ProjectHubCategory, string> = {
  sequences: "Sequences",
  consoles: "Consoles",
  outputs: "Outputs",
  controllers: "Controllers",
  inputDevices: "Input devices",
  fixtures: "Fixtures",
  curves: "Curves",
  gradients: "Gradients",
  scripts: "Scripts"
};

export function categoryForKind(kind: ObjectKind | null | undefined): ProjectHubListCategory | null {
  switch (kind) {
    case "sequence": return "sequences";
    case "console": return "consoles";
    case "controller": return "controllers";
    case "inputDevice": return "inputDevices";
    case "fixture": return "fixtures";
    case "curve": return "curves";
    case "gradient": return "gradients";
    case "script": return "scripts";
    case "project":
    case "layout":
    case null:
    case undefined:
      return null;
  }
}

/** Whether `kind` renders inside the Project Hub shell (keeping the left category rail visible). */
export function isHubResidentKind(kind: ObjectKind | null | undefined): boolean {
  return kind === "project"
    || kind === "controller"
    || kind === "inputDevice"
    || kind === "curve"
    || kind === "gradient";
}

/** One logical caller pushed when drilling from one workspace into another (independent of file layout). */
export type GuiReturnStep =
  | { type: "hub"; category: ProjectHubCategory; label: string }
  | { type: "object"; ref: Pick<GuiObjectRef, "path" | "objectKey">; label: string };

type GuiHubState = {
  category: ProjectHubCategory;
  returnStack: GuiReturnStep[];
  projectDoc: { epoch: number; revision: number; document: ProjectGuiDocument } | null;
  problemsOpen: boolean;
  repairWizard: { open: boolean; extraScriptPaths: string[] };
  setCategory: (category: ProjectHubCategory) => void;
  setReturnStack: (stack: GuiReturnStep[]) => void;
  clearReturnStack: () => void;
  setProjectDoc: (epoch: number, revision: number, document: ProjectGuiDocument) => void;
  setProblemsOpen: (open: boolean) => void;
  openRepairWizard: (extraScriptPaths?: string[]) => void;
  closeRepairWizard: () => void;
  resetForProject: () => void;
};

export const useGuiHub = create<GuiHubState>((set) => ({
  category: "sequences",
  returnStack: [],
  projectDoc: null,
  problemsOpen: false,
  repairWizard: { open: false, extraScriptPaths: [] },
  setCategory: (category) => { set({ category, returnStack: [] }); },
  setReturnStack: (returnStack) => { set({ returnStack }); },
  clearReturnStack: () => { set({ returnStack: [] }); },
  setProjectDoc: (epoch, revision, document) => {
    set((current) => (
      current.projectDoc?.epoch === epoch
      && current.projectDoc.revision === revision
      && current.projectDoc.document === document
        ? current
        : { projectDoc: { epoch, revision, document } }
    ));
  },
  setProblemsOpen: (problemsOpen) => { set({ problemsOpen }); },
  openRepairWizard: (extraScriptPaths = []) => {
    set({ repairWizard: { open: true, extraScriptPaths } });
  },
  closeRepairWizard: () => {
    set({ repairWizard: { open: false, extraScriptPaths: [] } });
  },
  resetForProject: () => {
    set({
      category: "sequences",
      returnStack: [],
      projectDoc: null,
      problemsOpen: false,
      repairWizard: { open: false, extraScriptPaths: [] }
    });
  }
}));
