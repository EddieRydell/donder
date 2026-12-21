import { FolderOpen } from "lucide-react";
import { useEffect, useState } from "react";
import { commands, errorMessage } from "../api";
import { useAppStore } from "../store";
import { runWorkspaceTransition } from "../workspaceTransitions";
import { THEME_COLORS } from "../theme";
import { Button, Dialog, Field, TextField } from "./kit";
import { listenUiEvent } from "./uiEvents";

const DEFAULT_DIRECTORY_NAME = "New Project";

type Mode = "createProject" | "importProject" | "copyProject";

const TITLES: Record<Mode, string> = { createProject: "New Project", importProject: "Import Project", copyProject: "Copy Project" };
const BUSY: Record<Mode, string> = { createProject: "Creating…", importProject: "Importing…", copyProject: "Copying…" };
const ACTIONS: Record<Mode, string> = { createProject: "Create", importProject: "Import", copyProject: "Copy" };

export function NewProjectDialog() {
  const [mode, setMode] = useState<Mode>("createProject");
  const [open, setOpen] = useState(false);
  const [directoryName, setDirectoryName] = useState(DEFAULT_DIRECTORY_NAME);
  const [parentPath, setParentPath] = useState("");
  const [profilePath, setProfilePath] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);

  useEffect(() => {
    const opener = (next: Mode) => () => {
      setMode(next);
      // Beside the open project unless a location was already chosen.
      const root = useAppStore.getState().snapshot?.projectRoot ?? null;
      const name = root?.split(/[\\/]/).pop();
      setDirectoryName(next === "copyProject" && name !== undefined && name !== "" ? name + " Copy" : DEFAULT_DIRECTORY_NAME);
      if (root !== null) setParentPath((current) => current === "" ? parentDirectory(root) : current);
      setError(null);
      setOpen(true);
    };
    const stops = [
      listenUiEvent("newProject", opener("createProject")),
      listenUiEvent("copyProject", opener("copyProject")),
      listenUiEvent("importProject", opener("importProject"))
    ];
    return () => { for (const stop of stops) stop(); };
  }, []);

  const nameError = validateDirectoryName(directoryName);
  const projectPath = parentPath === "" || directoryName === "" ? "" : `${parentPath.replace(/[\\/]+$/, "")}/${directoryName}`;
  const createDisabled = creating || parentPath === "" || nameError !== null
    || (mode === "importProject" && profilePath === "");

  async function browseParent() {
    try {
      const selected = await commands.chooseNewProjectParentDirectory();
      if (selected !== null) {
        setParentPath(selected);
        setError(null);
      }
    } catch (caught) {
      setError(errorMessage(caught));
    }
  }

  async function browseProfile() {
    try {
      const selected = await commands.chooseProfileDirectory();
      if (selected !== null) {
        setProfilePath(selected);
        setError(null);
      }
    } catch (caught) {
      setError(errorMessage(caught));
    }
  }

  async function createProject() {
    if (createDisabled) return;
    setCreating(true);
    setError(null);
    try {
      const applied = await runWorkspaceTransition(mode === "copyProject"
        ? { type: mode, parentPath, directoryName }
        : mode === "createProject"
          ? { type: mode, parentPath, directoryName, initialColor: THEME_COLORS.defaultSequenceColor }
          : { type: mode, parentPath, directoryName, initialColor: THEME_COLORS.defaultSequenceColor, profilePath });
      if (!applied) {
        setError(useAppStore.getState().failures.command ?? null);
        return;
      }
      setOpen(false);
      setProfilePath("");
    } catch (caught) {
      setError(errorMessage(caught));
    } finally {
      setCreating(false);
    }
  }

  const shownError = error ?? nameError;
  return <Dialog
    open={open}
    onOpenChange={(value) => { if (!creating) setOpen(value); }}
    title={TITLES[mode]}
    actions={<>
      <Button disabled={creating} onClick={() => { setOpen(false); }}>Cancel</Button>
      <Button variant="primary" disabled={createDisabled} onClick={() => void createProject()}>
        {creating ? BUSY[mode] : ACTIONS[mode]}
      </Button>
    </>}
  >
    {mode === "importProject" && <Field label="Profile" tip="The xLights show folder (holds xlights_rgbeffects.xml) or the Vixen profile folder (holds SystemData)">
      <FolderButton path={profilePath} disabled={creating} onClick={() => void browseProfile()} />
    </Field>}
    <Field label="Name" tip="The project's folder name">
      <TextField
        autoFocus
        name="Project folder name"
        disabled={creating}
        invalid={nameError !== null}
        value={directoryName}
        onCommit={(value) => {
          setDirectoryName(value);
          setError(null);
        }}
      />
    </Field>
    <Field label="Location">
      <FolderButton path={parentPath} tip={projectPath} disabled={creating} onClick={() => void browseParent()} />
    </Field>
    {shownError !== null && <div className="kit-status-error" role="alert">{shownError}</div>}
  </Dialog>;
}

/** A folder choice that shows the chosen folder's name; the full path is its tooltip. */
function FolderButton({ path, tip, disabled, onClick }: { path: string; tip?: string; disabled: boolean; onClick: () => void }) {
  const label = tip !== undefined && tip !== "" ? tip : path === "" ? "Choose folder" : path;
  return <Button icon={FolderOpen} tip={label} disabled={disabled} onClick={onClick}>
    {path === "" ? "Choose…" : path.replace(/[\\/]+$/, "").split(/[\\/]/).pop()}
  </Button>;
}

function parentDirectory(path: string): string {
  return path.replace(/[\\/]+$/, "").replace(/[\\/][^\\/]*$/, "");
}

function validateDirectoryName(name: string): string | null {
  if (name.trim() === "") return "Name required";
  if (name.trim() !== name) return "No leading or trailing spaces";
  if (name === "." || name === "..") return "Not a folder name";
  if (name.includes("/") || name.includes("\\")) return "Name, not a path";
  return null;
}
