import { AlertTriangle, FileText, FolderOpen, ListX, RefreshCw, Save, Undo2 } from "lucide-react";
import { Suspense, lazy, useEffect, useState } from "react";
import { commands, errorMessage } from "../api";
import { SequenceAudioSync, sequenceAudioKey } from "../sequenceAudioSync";
import type { PersistedEditorViewState, WorkspaceLayoutState } from "../types";
import { runCommand } from "../commandRegistry";
import { effectiveEditorViewMode, isGuiShell } from "../editorViewMode";
import { runSnapshotCommand, useAppStore, type AppStaticSnapshot } from "../store";
import { GuiEditor } from "./gui/GuiEditor";
import { ProjectRecoveryView } from "./gui/ProjectRecoveryView";
import { ProjectHubRail } from "./gui/project/ProjectEditor";
import { categoryForKind, isHubResidentKind, useGuiHub } from "./gui/guiHub";
import { SequenceTransportControls } from "./gui/sequence/SequenceTransportControls";
import { THEME_METRICS } from "../theme";
import { scheduleViewStateSave } from "../viewStatePersistence";
import { sameGuiDocument } from "../snapshotState";
import { guiRequestKind } from "../workspace/guiIdentity";
import { resolveDocumentSyncFailure } from "../store";
import { navigateToText, openProjectHub, takePendingPlayback, type TextNavigation } from "../workspace/navigation";
import { listenUiEvent } from "./uiEvents";
import { displayedProjectHealth, sameWorkspacePath } from "../workspace/helpers";
import { Button, Tip } from "./kit";
import { EditorTabStrip } from "./EditorTabStrip";
import { GuiBreadcrumb } from "./GuiBreadcrumb";

const TextEditor = lazy(() => import("./TextEditor").then((module) => ({ default: module.TextEditor })));

const sequenceAudioSync = new SequenceAudioSync(async (request) => {
  const snapshot = await runSnapshotCommand(() => request === null ? commands.unloadAudio() : commands.loadSequenceAudio(request));
  return request === null || snapshot.projectRevision === request.projectRevision;
});

export function EditorPane({
  snapshot,
  workspaceLayout,
  onWorkspaceLayoutChange
}: {
  snapshot: AppStaticSnapshot;
  workspaceLayout: WorkspaceLayoutState;
  onWorkspaceLayoutChange: (layout: WorkspaceLayoutState) => void;
}) {
  const guiDocument = useAppStore((store) => store.guiDocument);
  const guiResetRevision = useAppStore((store) => store.guiResetRevision);
  const failedDocumentSync = useAppStore((store) => store.failedDocumentSync);
  const settledHealth = useAppStore((store) => store.settledProjectHealth);
  const activeBuffer = snapshot.activeBuffer;
  const activePath = activeBuffer?.path ?? null;
  const setGuiDocument = useAppStore((store) => store.setGuiDocument);
  const activeGuiRequest = useAppStore((store) => store.guiRequest);
  const guiDocumentRevision = useAppStore((store) => store.guiDocumentRevision);
  const guiEditPending = useAppStore((store) => store.guiEditPending);
  const projectionPending = activeGuiRequest !== null && guiDocumentRevision !== activeGuiRequest.projectRevision;
  const interactionPending = projectionPending || guiEditPending;
  const [pendingTextNavigation, setPendingTextNavigation] = useState<TextNavigation | null>(null);
  const activeSyntax = activeBuffer?.syntax ?? "plain";
  const activeTabPath = activeBuffer?.path ?? snapshot.activeFile;
  const viewMode = effectiveEditorViewMode(snapshot);
  const guiShell = isGuiShell(snapshot);
  const cachedProject = useGuiHub((state) => state.projectDoc);
  const projectDoc = cachedProject !== null && cachedProject.epoch === snapshot.projectEpoch
    ? cachedProject.document
    : null;
  const activeExternalState = activeBuffer?.externalState ?? "current";
  const activeConflicted = activeExternalState !== "current";
  const nextGuiPath = activeGuiRequest?.path ?? null;
  const nextGuiView = guiRequestKind(activeGuiRequest, snapshot.activeDocumentDescriptor);
  const nextGuiObjectKey = activeGuiRequest?.objectKey ?? null;
  const activeSequenceDocument =
    viewMode === "gui" && guiDocument?.type === "sequence" ? guiDocument.document : null;
  const activeSequenceAudio = activeSequenceDocument?.audio ?? null;
  const activeSequenceAudioKey =
    nextGuiPath !== null && nextGuiView === "sequence" && activeSequenceDocument !== null
      ? sequenceAudioKey(snapshot.projectEpoch, activeSequenceDocument.sourceRef, activeSequenceAudio, activeSequenceDocument.durationSeconds)
      : null;

  useEffect(() => listenUiEvent("navigateToText", setPendingTextNavigation), []);

  useEffect(() => {
    if (activeGuiRequest === null) {
      setGuiDocument(null);
      return;
    }
    if (useAppStore.getState().guiDocumentRevision === activeGuiRequest.projectRevision) return;
    let cancelled = false;
    const isCurrent = () => !cancelled
      && useAppStore.getState().guiRequest === activeGuiRequest
      && useAppStore.getState().snapshot?.projectRevision === snapshot.projectRevision;
    commands
      .getGuiDocument(activeGuiRequest)
      .then((result) => {
        if (isCurrent() && result.projectRevision === activeGuiRequest.projectRevision
          && result.request.projectRevision === activeGuiRequest.projectRevision
          && sameGuiDocument(result.request, activeGuiRequest)) setGuiDocument(result.document);
      })
      .catch((error: unknown) => {
        if (isCurrent() && useAppStore.getState().guiDocumentRevision !== activeGuiRequest.projectRevision) {
          setGuiDocument({ type: "blocked", reason: errorMessage(error), diagnostics: [] });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [
    activeGuiRequest,
    setGuiDocument,
    snapshot.projectRevision
  ]);

  const projectDiagnosticsKey = nextGuiView === "project"
    ? snapshot.diagnostics.map((item) => `${item.path}\0${item.message}`).join("\n")
    : null;

  useEffect(() => {
    if (activeGuiRequest === null || nextGuiView !== "project" || projectDiagnosticsKey === null) return;
    if (useAppStore.getState().guiDocumentRevision !== activeGuiRequest.projectRevision) return;
    let cancelled = false;
    const isCurrent = () => !cancelled
      && useAppStore.getState().guiRequest === activeGuiRequest
      && useAppStore.getState().snapshot?.projectRevision === snapshot.projectRevision;
    commands
      .getGuiDocument(activeGuiRequest)
      .then((result) => {
        if (isCurrent() && result.projectRevision === activeGuiRequest.projectRevision
          && result.request.projectRevision === activeGuiRequest.projectRevision
          && sameGuiDocument(result.request, activeGuiRequest)) setGuiDocument(result.document);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [activeGuiRequest, nextGuiView, projectDiagnosticsKey, setGuiDocument, snapshot.projectRevision]);

  useEffect(() => {
    if (viewMode === "gui" && nextGuiView === "sequence" && projectionPending) return;
    if (activeGuiRequest === null || activeSequenceAudioKey === null || nextGuiPath === null || nextGuiView !== "sequence") {
      void sequenceAudioSync.synchronize(null).catch(() => {});
      return;
    }
    void sequenceAudioSync.synchronize({ key: activeSequenceAudioKey, request: activeGuiRequest }).then(() => {
      if (takePendingPlayback(activeGuiRequest)) void runSnapshotCommand(commands.audioPlay);
    }).catch(() => {});
  }, [activeGuiRequest, activeSequenceAudioKey, nextGuiObjectKey, nextGuiPath, nextGuiView, projectionPending, viewMode]);

  useEffect(() => {
    return () => {
      void sequenceAudioSync.synchronize(null).catch(() => {});
    };
  }, []);

  useEffect(() => {
    if (guiDocument?.type === "project") {
      useGuiHub.getState().setProjectDoc(snapshot.projectEpoch, snapshot.projectRevision, guiDocument.document);
    }
  }, [guiDocument, snapshot.projectEpoch, snapshot.projectRevision]);

  useEffect(() => {
    if (guiShell && snapshot.projectRoot !== null && snapshot.activeFile === null) {
      void openProjectHub();
    }
  }, [guiShell, snapshot.activeFile, snapshot.projectRoot]);

  if (snapshot.tabs.length === 0 && !guiShell) {
    return (
      <section className="editor-shell empty-editor">
        {snapshot.projectRoot === null
          && <Button variant="ghost" icon={FolderOpen} tip="Open Project" command="file.openProject" onClick={() => { runCommand("file.openProject"); }}>Open project</Button>}
      </section>
    );
  }

  if (snapshot.projectRoot === null) {
    return <section className="editor-shell empty-editor" />;
  }

  const projectInvalid = displayedProjectHealth(snapshot, settledHealth) === "invalid";
  if (guiShell && projectInvalid && activeSyntax !== "script") {
    return (
      <section className="editor-shell">
        <ProjectRecoveryView snapshot={snapshot} />
      </section>
    );
  }

  const awaitingGui = guiShell
    && activeSyntax !== "script"
    && (snapshot.projectHealth === "checking" || (viewMode !== "gui" && activeSyntax === "data"));
  const showGui = viewMode === "gui"
    || (awaitingGui && guiDocument !== null && displayedProjectHealth(snapshot, settledHealth) === "ready");
  const onProjectHub = guiShell && showGui && nextGuiView === "project";
  const hubResidentEditor = guiShell
    && showGui
    && nextGuiView !== "project"
    && isHubResidentKind(nextGuiView)
    && projectDoc !== null;
  const showTopBreadcrumb = guiShell
    ? !onProjectHub && !hubResidentEditor && (showGui || activeBuffer?.syntax === "script")
    : showGui;

  const guiProjection = (
    <div className="gui-projection" inert={interactionPending} aria-busy={interactionPending}>
      <GuiEditor
        guiDocument={guiDocument}
        loading={projectionPending}
        snapshot={snapshot}
        workspaceLayout={workspaceLayout}
        onWorkspaceLayoutChange={onWorkspaceLayoutChange}
        resetRevision={guiResetRevision}
      />
    </div>
  );

  return (
    <section className="editor-shell">
      {!guiShell && <EditorTabStrip tabs={snapshot.tabs} activePath={activeTabPath} />}
      {!guiShell && projectInvalid && (
        <div className="project-invalid-banner">
          <Tip label="GUI editing needs a project without errors."><span><AlertTriangle size={THEME_METRICS.iconSizeSmall} aria-hidden /> Project has errors</span></Tip>
          <Button icon={ListX} onClick={() => { runCommand("view.focusProblems"); }}>Problems</Button>
          {activePath !== null && (
            <Button
              icon={FileText}
              onClick={() => {
                const diagnostic = snapshot.diagnostics.find((item) =>
                  sameWorkspacePath(item.path, activePath, snapshot.projectRoot)
                );
                void navigateToText(activePath, diagnostic?.range ?? null);
              }}
            >
              Edit text
            </Button>
          )}
        </div>
      )}
      {showTopBreadcrumb && <GuiBreadcrumb snapshot={snapshot} request={activeGuiRequest} />}
      {activeSequenceDocument !== null && (
        <div className="editor-toolbar" inert={interactionPending}>
          <SequenceTransportControls
            document={activeSequenceDocument}
            previewOpen={snapshot.previewOpen}
          />
        </div>
      )}
      {failedDocumentSync !== null && (
        <div className="conflict-banner">
          <Tip label="Your latest text was not accepted because the document changed."><span>Text not applied</span></Tip>
          <Button icon={Undo2} onClick={() => void resolveDocumentSyncFailure(false)}>Discard</Button>
          <Button icon={Save} onClick={() => void resolveDocumentSyncFailure(true)}>Keep mine</Button>
        </div>
      )}
      {activeConflicted && failedDocumentSync === null && (
        <div className="conflict-banner">
          <span>{activeExternalState === "deletedOnDisk" ? "Deleted on disk" : "Changed on disk"}</span>
          <Button icon={RefreshCw} onClick={() => activeBuffer !== null && void runSnapshotCommand(() => commands.resolveExternalConflict(snapshot.projectEpoch, activeBuffer.path, activeBuffer.documentRevision, "reload"))}>Reload</Button>
          <Button icon={Save} onClick={() => activeBuffer !== null && void runSnapshotCommand(() => commands.resolveExternalConflict(snapshot.projectEpoch, activeBuffer.path, activeBuffer.documentRevision, "keepWorkingCopy"))}>Keep mine</Button>
        </div>
      )}
      {showGui ? (
        hubResidentEditor ? (
          <div className="project-hub">
            <ProjectHubRail
              document={projectDoc}
              activeCategory={categoryForKind(nextGuiView) ?? "controllers"}
              onSelectCategory={(next) => { void openProjectHub(next); }}
            />
            <div className="project-hub-editor-pane">
              <GuiBreadcrumb snapshot={snapshot} request={activeGuiRequest} />
              {guiProjection}
            </div>
          </div>
        ) : guiProjection
      ) : awaitingGui ? (
        <div className="gui-loading-placeholder" aria-busy="true" />
      ) : (
        <div className={`resource-editor-frame ${activeConflicted ? "conflicted" : ""}`}>
          {activePath !== null && (
            <Suspense fallback={null}>
              <TextEditor
                root={snapshot.projectRoot}
                epoch={snapshot.projectEpoch}
                path={activePath}
                revision={activeBuffer?.documentRevision ?? 0}
                openPaths={snapshot.tabs.map((tab) => tab.path)}
                syntax={activeSyntax}
                readOnly={activeConflicted}
                navigation={pendingTextNavigation}
                clearNavigation={setPendingTextNavigation}
                onViewState={scheduleEditorViewStateSave}
              />
            </Suspense>
          )}
        </div>
      )}
    </section>
  );
}

function scheduleEditorViewStateSave(path: string, state: PersistedEditorViewState) {
  const store = useAppStore.getState();
  const restore = store.restoreState ?? {
    editorStates: {},
    sequenceViewports: {},
    spatialViews: {},
    graphViews: {},
    collapsedGroupPaths: [],
    projectSections: {}
  };
  store.setRestoreState({
    ...restore,
    editorStates: { ...restore.editorStates, [path]: state }
  });
  scheduleViewStateSave(JSON.stringify(["editor", path]), () => commands.saveViewState({ type: "editor", state: { path, state } }));
}
