import { AlertTriangle, Link2, Save, Undo2 } from "lucide-react";
import { useState, type ReactNode } from "react";
import { useAppStore } from "../../../store";
import { THEME_METRICS } from "../../../theme";
import type {
  GuiDocument,
  SequenceCurvePoint,
  SequenceGradient,
  SequenceGradientSpace
} from "../../../types";
import { countOf } from "../../count";
import { Badge, Button, Select, TextField, Tip } from "../../kit";
import { put } from "../edits";
import { OBJECT, useFieldProblem } from "../problems";
import {
  CurveParam,
  GRADIENT_SPACES,
  GradientParam,
  ParamProblem
} from "../sequence/params/TypedParamInput";

export type LibraryDraft = {
  baseKey: string;
  points?: SequenceCurvePoint[];
  gradient?: SequenceGradient;
  description?: string;
};

export function curvePersistedKey(points: SequenceCurvePoint[], description: string | null): string {
  return JSON.stringify([points, description ?? ""]);
}

export function gradientPersistedKey(gradient: SequenceGradient, description: string | null): string {
  return JSON.stringify([gradient, description ?? ""]);
}

export function isCurveDraftDirty(
  persistedPoints: SequenceCurvePoint[],
  persistedDescription: string | null,
  draft: LibraryDraft | undefined
): boolean {
  if (draft === undefined || draft.baseKey !== curvePersistedKey(persistedPoints, persistedDescription)) {
    return false;
  }
  const valueDirty = draft.points !== undefined && JSON.stringify(draft.points) !== JSON.stringify(persistedPoints);
  const descDirty = draft.description !== undefined && draft.description.trim() !== (persistedDescription ?? "").trim();
  return valueDirty || descDirty;
}

export function isGradientDraftDirty(
  persistedGradient: SequenceGradient,
  persistedDescription: string | null,
  draft: LibraryDraft | undefined
): boolean {
  if (draft === undefined || draft.baseKey !== gradientPersistedKey(persistedGradient, persistedDescription)) {
    return false;
  }
  const valueDirty = draft.gradient !== undefined && JSON.stringify(draft.gradient) !== JSON.stringify(persistedGradient);
  const descDirty = draft.description !== undefined && draft.description.trim() !== (persistedDescription ?? "").trim();
  return valueDirty || descDirty;
}

/**
 * Always-visible inline library tile for a curve or gradient in the Project Hub. Uses the exact
 * `CurveParam` / `GradientParam` controls from shows, with a subtle amber dot when modified and a
 * muted click-to-edit description subtitle.
 */
export function LibraryTile(props: (
  | {
      kind: "curve";
      points: SequenceCurvePoint[];
      onChangePoints: (points: SequenceCurvePoint[]) => void;
    }
  | {
      kind: "gradient";
      gradient: SequenceGradient;
      onChangeGradient: (gradient: SequenceGradient) => void;
    }
) & {
  name: string;
  description: string;
  dirty: boolean;
  disabled: boolean;
  actions: ReactNode;
  onChangeDescription: (description: string) => void;
}) {
  return (
    <div className={props.dirty ? "library-tile is-dirty" : "library-tile"}>
      <div className="library-tile-header">
        <div className="library-tile-title">
          <strong className="library-tile-name">{props.name}</strong>
          {props.dirty && (
            <Tip label="Unsaved changes">
              <span className="library-tile-dirty-dot" aria-label="Unsaved changes" />
            </Tip>
          )}
          {props.kind === "gradient" && (
            <Select<SequenceGradientSpace>
              name={`${props.name} interpolation`}
              className="library-tile-space"
              value={props.gradient.space}
              options={GRADIENT_SPACES}
              disabled={props.disabled}
              onChange={(space) => { props.onChangeGradient({ ...props.gradient, space }); }}
            />
          )}
        </div>
        <div className="library-tile-actions">{props.actions}</div>
      </div>
      <TextField
        live
        className="library-tile-description"
        name={`${props.name} description`}
        placeholder="Add description…"
        value={props.description}
        disabled={props.disabled}
        onCommit={props.onChangeDescription}
      />
      <div className="library-tile-control">
        {props.kind === "curve" ? (
          <CurveParam
            name={props.name}
            showName={false}
            points={props.points}
            commit={(points) => {
              props.onChangePoints(points);
              return Promise.resolve();
            }}
          />
        ) : (
          <GradientParam
            name={props.name}
            showName={false}
            showSpace={false}
            space={props.gradient.space}
            points={props.gradient.stops}
            commit={(stops) => {
              props.onChangeGradient({ ...props.gradient, stops });
              return Promise.resolve();
            }}
            commitSpace={(space) => {
              props.onChangeGradient({ ...props.gradient, space });
              return Promise.resolve();
            }}
          />
        )}
      </div>
    </div>
  );
}

/** Single sticky bottom bar shown whenever one or more curves/gradients have unsaved edits. */
export function LibraryStickySaveBar({
  kindLabel,
  dirtyCount,
  saving,
  onDiscardAll,
  onSaveAll
}: {
  kindLabel: "curve" | "gradient";
  dirtyCount: number;
  saving: boolean;
  onDiscardAll: () => void;
  onSaveAll: () => void;
}) {
  if (dirtyCount === 0) return null;
  const pronoun = dirtyCount === 1 ? "it" : "them";
  const verb = dirtyCount === 1 ? "it is" : "they are";
  return (
    <div className="library-sticky-save-bar" role="region" aria-label={`Save modified ${kindLabel}s`}>
      <div className="library-save-warning">
        <AlertTriangle size={THEME_METRICS.iconSizeExtraSmall} aria-hidden />
        <span>
          {countOf(dirtyCount, `modified ${kindLabel}`)} — saving updates {pronoun} globally everywhere {verb} used in the project.
        </span>
      </div>
      <div className="library-save-actions">
        <Button variant="ghost" icon={Undo2} disabled={saving} onClick={onDiscardAll}>
          Discard all
        </Button>
        <Button variant="primary" icon={Save} disabled={saving} onClick={onSaveAll}>
          {saving ? "Saving…" : `Save ${countOf(dirtyCount, "change")}`}
        </Button>
      </div>
    </div>
  );
}

/** Standalone curve/gradient document editor (Text mode or jumped to from a sequence parameter). */
export function LibraryEditor({ gui }: { gui: Extract<GuiDocument, { type: "curve" | "gradient" }> }) {
  const persistedKey = gui.type === "curve"
    ? curvePersistedKey(gui.document.points, gui.document.description)
    : gradientPersistedKey(gui.document.gradient, gui.document.description);
  return <StandaloneLibraryEditorInner key={persistedKey} gui={gui} />;
}

function StandaloneLibraryEditorInner({ gui }: { gui: Extract<GuiDocument, { type: "curve" | "gradient" }> }) {
  const pending = useAppStore((state) => state.guiEditPending);
  const problem = useFieldProblem(OBJECT, { type: "points" });
  const [draftPoints, setDraftPoints] = useState<SequenceCurvePoint[]>(() =>
    gui.type === "curve" ? gui.document.points : []
  );
  const [draftGradient, setDraftGradient] = useState<SequenceGradient>(() =>
    gui.type === "gradient" ? gui.document.gradient : { space: "oklab", stops: [] }
  );
  const dirty = gui.type === "curve"
    ? JSON.stringify(draftPoints) !== JSON.stringify(gui.document.points)
    : JSON.stringify(draftGradient) !== JSON.stringify(gui.document.gradient);

  const discard = () => {
    if (gui.type === "curve") setDraftPoints(gui.document.points);
    else setDraftGradient(gui.document.gradient);
  };

  const save = async () => {
    if (!dirty || pending) return;
    const value = gui.type === "curve"
      ? { type: "curve" as const, points: draftPoints }
      : { type: "gradient" as const, gradient: draftGradient };
    await put({ object: null, member: null, field: { type: "points" } }, value);
  };

  return (
    <main className="object-editor">
      <header className="object-overview-header">
        <h2>{gui.document.objectKey}</h2>
        <Badge icon={Link2} tip={`Shared ${gui.type}: saving updates every parameter linked to it. Unlink a parameter to customize it alone.`} />
      </header>
      <section className="object-section">
        <div className="library-draft-editor">
          <ParamProblem problem={problem}>
            {gui.type === "curve" ? (
              <CurveParam
                name={gui.document.objectKey}
                showName={false}
                points={draftPoints}
                commit={(next) => {
                  setDraftPoints(next);
                  return Promise.resolve();
                }}
              />
            ) : (
              <GradientParam
                name={gui.document.objectKey}
                showName={false}
                space={draftGradient.space}
                points={draftGradient.stops}
                commit={(stops) => {
                  setDraftGradient((current) => ({ ...current, stops }));
                  return Promise.resolve();
                }}
                commitSpace={(space) => {
                  setDraftGradient((current) => ({ ...current, space }));
                  return Promise.resolve();
                }}
              />
            )}
          </ParamProblem>
          {dirty && (
            <LibraryStickySaveBar
              kindLabel={gui.type}
              dirtyCount={1}
              saving={pending}
              onDiscardAll={discard}
              onSaveAll={() => { void save(); }}
            />
          )}
        </div>
      </section>
    </main>
  );
}
