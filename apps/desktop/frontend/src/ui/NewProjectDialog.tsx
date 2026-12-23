import { desktop } from "#host";
import { FolderOpen } from "lucide-react";
import { useEffect, useState } from "react";
import { commands, errorMessage } from "../api";
import { useAppStore } from "../store";
import { runWorkspaceTransition } from "../workspaceTransitions";
import { THEME_COLORS } from "../theme";
import { Button, Dialog, Field, TextField, Select } from "./kit";
import { dispatchUiEvent, listenUiEvent } from "./uiEvents";
import { useProjectLaunch } from "../host/controls";

const DEFAULT_DIRECTORY_NAME = "New Project";

type Mode = "createProject" | "importProject";

const TITLES: Record<Mode, string> = { createProject: "New Project", importProject: "Import Project" };
const ACTIONS: Record<Mode, string> = { createProject: "Create", importProject: "Import" };

export function NewProjectDialog() {
  const [mode, setMode] = useState<Mode>("createProject");
  const [open, setOpen] = useState(false);
  const [directoryName, setDirectoryName] = useState(DEFAULT_DIRECTORY_NAME);
  const [parentPath, setParentPath] = useState("");
  const [paths, setPaths] = useState<string[]>([]);
  const [selection, setSelection] = useState("all");
  const [profilePath, setProfilePath] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);

  useEffect(() => {
    const opener = (next: Mode) => () => {
      setMode(next);
      setDirectoryName(DEFAULT_DIRECTORY_NAME);
      // Beside the open project unless a location was already chosen.
      const root = useAppStore.getState().snapshot?.projectRoot ?? null;
      if (root !== null) setParentPath((current) => current === "" ? parentDirectory(root) : current);
      setError(null);
      setOpen(true);
    };
    const stops = [
      listenUiEvent("newProject", opener("createProject")),
      listenUiEvent("importProject", opener("importProject"))
    ];
    return () => { for (const stop of stops) stop(); };
  }, []);

  const launch = useProjectLaunch(state => state.action);
  useEffect(() => {
    if (launch === null) return;
    useProjectLaunch.setState({ action: null });
    dispatchUiEvent(launch);
  }, [launch]);

  const nameError = validateDirectoryName(directoryName);
  const projectPath = parentPath === "" || directoryName === "" ? "" : `${parentPath.replace(/[\\/]+$/, "")}/${directoryName}`;
  const createDisabled = creating || (desktop && parentPath === "") || nameError !== null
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
        const [path, sequences] = selected;
        setProfilePath(path);
        setPaths(sequences);
        setSelection(sequences.length ? "all" : "setup");
        const folder = path.split(/[\\/]/).pop();
        if (directoryName === DEFAULT_DIRECTORY_NAME && folder !== undefined && folder !== "") setDirectoryName(folder + " - Donder");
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
      const applied = await runWorkspaceTransition(mode === "createProject"
        ? { type: mode, parentPath, directoryName, initialColor: THEME_COLORS.defaultSequenceColor }
        : { type: mode, parentPath, directoryName, initialColor: THEME_COLORS.defaultSequenceColor, profilePath,
            sequenceFiles: selection === "all" ? null : selection === "setup" ? [] : [selection] });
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
        {creating ? "Creating…" : ACTIONS[mode]}
      </Button>
    </>}
  >
    {mode === "importProject" && <Field label="Profile" tip="The xLights show folder (holds xlights_rgbeffects.xml) or the Vixen profile folder (holds SystemData)">
      <FolderButton path={profilePath} disabled={creating} onClick={() => void browseProfile()} />
    </Field>}
    {mode === "importProject" && profilePath && <Field label="Import" tip="Includes music found in the folder. Check import-report.txt for missing files and approximate effects.">
      <Select name="Sequences to import" value={selection} onChange={setSelection} disabled={creating} options={[
        ...(paths.length ? [{ value: "all", label: `All sequences (${paths.length}) and music` }] : []),
        { value: "setup", label: "Setup only" },
        ...paths.map(path => ({ value: path, label: path }))
      ]} />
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
    {desktop && <Field label="Location">
      <FolderButton path={parentPath} tip={projectPath} disabled={creating} onClick={() => void browseParent()} />
    </Field>}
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
