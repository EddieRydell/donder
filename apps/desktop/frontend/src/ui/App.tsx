import {BrowserPreview} from "./BrowserPreview";
import {desktop,previewHost} from "#host";
import { useCallback, useEffect, useState } from "react";
import { listenForAuthoring } from "../authoring";
import { commands, events } from "../api";
import { FolderOpen, Plus } from "lucide-react";
import { dispatchPlaybackSpace, installKeyboardShortcuts, runCommand } from "../commandRegistry";
import { isGuiShell } from "../editorViewMode";
import { installNativeMenu } from "../nativeMenu";
import { isMac } from "../platform";
import { runSnapshotCommand, subscribeToSnapshots, useAppStore, useStaticAppSnapshot, type AppStaticSnapshot } from "../store";
import type { WorkspaceLayoutState } from "../types";
import { EditorPane } from "./EditorPane";
import { useGuiHub } from "./gui/guiHub";
import { NewProjectDialog } from "./NewProjectDialog";
import { PerformBar } from "./PerformBar";
import { RecoveryWizardDialog } from "./RecoveryWizardDialog";
import { SettingsDialog } from "./SettingsDialog";
import { StatusBar } from "./StatusBar";
import { TitleBar } from "./TitleBar";
import { WorkspaceResizeHandle } from "./WorkspaceResizeHandle";
import { THEME_METRICS } from "../theme";
import { CommandOverlays } from "../workspace/CommandOverlays";
import { WorkspaceSidebar } from "../workspace/WorkspaceSidebar";
import { runWorkspaceTransition, useTransitionStore } from "../workspaceTransitions";
import { UnsavedChangesDialog } from "./UnsavedChangesDialog";
import { EditConfirmationDialog } from "./EditConfirmationDialog";
import { Button, TipProvider } from "./kit";
import { scheduleViewStateSave } from "../viewStatePersistence";

const PROJECT_TREE_MIN_WIDTH_PX = THEME_METRICS.projectPanelMinWidth;
const PROJECT_TREE_MAX_WIDTH_PX = THEME_METRICS.projectPanelMaxWidth;

export function App() {
  const snapshot = useStaticAppSnapshot();
  const hydrate = useAppStore((store) => store.hydrate);
  const hydrateError = useAppStore((store) => store.hydrateError);

  useEffect(() => {
    void hydrate();
    let disposed = false;
    const disposeShortcuts = installKeyboardShortcuts();
    let disposeMenu: (() => void) | undefined;
    if (desktop&&isMac) {
      void installNativeMenu().then((dispose) => {
        if (disposed) dispose();
        else disposeMenu = dispose;
      });
    }
    let disposeEvents: (() => void) | undefined;
    void subscribeToSnapshots().then((dispose) => {
      disposeEvents = dispose;
    });
    return () => {
      disposed = true;
      disposeShortcuts();
      disposeMenu?.();
      disposeEvents?.();
    };
  }, [hydrate]);

  // Donder draws its own context menus; the webview's native menu never shows.
  useEffect(() => {
    const suppressNativeMenu = (event: MouseEvent) => { event.preventDefault(); };
    window.addEventListener("contextmenu", suppressNativeMenu);
    return () => { window.removeEventListener("contextmenu", suppressNativeMenu); };
  }, []);

  useEffect(() => {
    if(!desktop)return;
    const stopAuthoring = listenForAuthoring();
    const close = events.closeRequested.listen(() => { void runWorkspaceTransition({ type: "closeApplication" }); });
    const space = events.previewSpacePressed.listen(() => { dispatchPlaybackSpace(); });
    const onFocus = () => { void runSnapshotCommand(commands.reconcileExternalFiles); };
    window.addEventListener("focus", onFocus);
    return () => {
      stopAuthoring();
      void close.then((unlisten) => { unlisten(); });
      void space.then((unlisten) => { unlisten(); });
      window.removeEventListener("focus", onFocus);
    };
  }, []);

  if (!snapshot) {
    if (hydrateError !== null) {
      return (
        <div className="app-loading">
          <div className="app-fatal">
            <div className="app-fatal-title">Donder could not start</div>
            <div className="app-fatal-message">{hydrateError}</div>
            <Button onClick={() => { void hydrate(); }}>Retry</Button>
          </div>
        </div>
      );
    }
    return <div className="app-loading">Donder</div>;
  }

  return (
    <TipProvider><div className="app-shell">
      <TitleBar />
      <WorkspaceMain snapshot={snapshot} />
      {snapshot.previewOpen&&previewHost!==null&&<BrowserPreview {...previewHost} />}
      {desktop&&<PerformBar projectEpoch={snapshot.projectEpoch} projectRevision={snapshot.projectRevision} />}
      <StatusBar snapshot={snapshot} />
      <NewProjectDialog />
      <SettingsDialog />
      <RecoveryWizardDialog />
      <UnsavedChangesDialog />
      <EditConfirmationDialog />
      <CommandOverlays />
      {snapshot.projectRoot === null && (
        <div className="empty-project">
          <Button icon={FolderOpen} tip="Open Project" command="file.openProject" onClick={() => { runCommand("file.openProject"); }}>Open</Button>
          <Button icon={Plus} tip="New Project" command="file.newProject" onClick={() => { runCommand("file.newProject"); }}>New</Button>
        </div>
      )}
    </div></TipProvider>
  );
}

function WorkspaceMain({ snapshot }: { snapshot: AppStaticSnapshot }) {
  const transitionInProgress = useTransitionStore((store) => store.inProgress);
  const [workspaceLayout, setWorkspaceLayout] = useState<WorkspaceLayoutState>(() => snapshot.workspaceLayout);
  const [serverLayout, setServerLayout] = useState<WorkspaceLayoutState>(() => snapshot.workspaceLayout);

  if (!sameWorkspaceLayout(serverLayout, snapshot.workspaceLayout)) {
    setServerLayout(snapshot.workspaceLayout);
    setWorkspaceLayout(snapshot.workspaceLayout);
  }

  const updateWorkspaceLayout = useCallback((next: WorkspaceLayoutState, immediate = false) => {
    setWorkspaceLayout(next);
    scheduleViewStateSave("layout", async () => {
      useAppStore.getState().setSnapshot(await commands.saveViewState({ type: "workspaceLayout", state: next }));
    }, immediate);
  }, []);

  const layout = workspaceLayout;
  const guiShell = isGuiShell(snapshot);

  useEffect(() => {
    useGuiHub.getState().resetForProject();
  }, [snapshot.projectEpoch]);

  return (
    <main className="workbench" inert={transitionInProgress}>
      {!guiShell && (
        <div
          className={`project-panel-shell ${layout.sidebarCollapsed ? "collapsed" : ""}`}
          style={{ width: layout.sidebarCollapsed ? undefined : layout.sidebarWidthPx }}
        >
          <WorkspaceSidebar snapshot={snapshot} layout={layout} onLayoutChange={updateWorkspaceLayout} />
          <WorkspaceResizeHandle
            ariaLabel="Resize side bar"
            collapsed={layout.sidebarCollapsed}
            direction="left"
            min={PROJECT_TREE_MIN_WIDTH_PX}
            max={PROJECT_TREE_MAX_WIDTH_PX}
            value={layout.sidebarWidthPx}
            onChange={(update) => {
              updateWorkspaceLayout({
                ...layout,
                sidebarCollapsed: update.collapsed,
                sidebarWidthPx: update.width
              });
            }}
          />
        </div>
      )}
      <EditorPane snapshot={snapshot} workspaceLayout={layout} onWorkspaceLayoutChange={updateWorkspaceLayout} />
    </main>
  );
}

function sameWorkspaceLayout(left: WorkspaceLayoutState, right: WorkspaceLayoutState) {
  return left.sidebarWidthPx === right.sidebarWidthPx
    && left.sidebarCollapsed === right.sidebarCollapsed
    && left.activeSidebarView === right.activeSidebarView
    && left.inspectorWidthPx === right.inspectorWidthPx
    && left.inspectorCollapsed === right.inspectorCollapsed;
}
