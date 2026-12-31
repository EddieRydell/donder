import { desktop } from "#host";
import { AlignLeft, Code2, Grid2x2, Keyboard, Monitor, SlidersHorizontal } from "lucide-react";
import { useEffect, useState } from "react";
import { commands, errorMessage } from "../api";
import { boundShortcuts, commandRegistry } from "../commandRegistry";
import { formatShortcut } from "../platform";
import { previewAppearance } from "../previewAppearance";
import { runSnapshotCommand, useAppStore } from "../store";
import type {
  AppSettings,
  CodeEditorSettings,
  CodeEditorWhitespace,
  CommandId,
  ComputeBackend,
  EditorViewMode,
  KeyBinding,
  PreviewSettings,
  SequenceFollowMode,
  SequenceInitialZoomMode,
  SpatialSnapSettings,
  SpatialUnit
} from "../types";
import { ColorPicker } from "./ColorPicker";
import { spatialUnits } from "./gui/composition/spatialSnapping";
import { KeybindingsSettings } from "./KeybindingsSettings";
import { Dialog, Field, NumberField, Select, Tabs, Tip, Toggle, type SelectOption, type TabOption } from "./kit";
import { OverlayPortal } from "./OverlayPortal";
import { listenUiEvent } from "./uiEvents";

type SettingsTab = "general" | "preview" | "sequence" | "spatial" | "code" | "shortcuts";

const SETTINGS_TABS: readonly TabOption<SettingsTab>[] = [
  { value: "general", label: "General", icon: SlidersHorizontal },
  { value: "preview", label: "Preview", icon: Monitor },
  { value: "sequence", label: "Sequence", icon: AlignLeft },
  { value: "spatial", label: "Spatial", icon: Grid2x2 },
  { value: "code", label: "Code", icon: Code2 },
  { value: "shortcuts", label: "Shortcuts", icon: Keyboard }
];

const EDITOR_MODE_OPTIONS: SelectOption<EditorViewMode>[] = [
  { value: "gui", label: "Visual (GUI)" },
  { value: "text", label: "Source text" }
];
const COMPUTE_OPTIONS: SelectOption<ComputeBackend>[] = [
  { value: "cpu", label: "CPU" },
  { value: "gpu", label: "GPU (WGSL)" }
];
const ZOOM_OPTIONS: SelectOption<SequenceInitialZoomMode>[] = [
  { value: "fitToWidth", label: "Fit width" },
  { value: "fixedPxPerSecond", label: "Fixed scale" }
];
const FOLLOW_OPTIONS: SelectOption<SequenceFollowMode>[] = [
  { value: "off", label: "Off" },
  { value: "page", label: "Page" },
  { value: "continuous", label: "Continuous" }
];
const SPATIAL_UNIT_OPTIONS: SelectOption<SpatialUnit>[] = Object.entries(spatialUnits).map(([key, unit]) => ({
  value: key as SpatialUnit,
  label: unit.label
}));
const WHITESPACE_OPTIONS: SelectOption<CodeEditorWhitespace>[] = [
  { value: "none", label: "None" },
  { value: "selection", label: "Selection" },
  { value: "all", label: "All" }
];

const DEFAULT_PREVIEW: PreviewSettings = {
  backgroundColor: "#000000",
  unlitColor: "#000000",
  minimumRadiusPixels: 2
};
const DEFAULT_SPATIAL_SNAP: SpatialSnapSettings = {
  enabled: true,
  spacingMeters: 0.1,
  unit: "meters"
};
const DEFAULT_CODE_EDITOR: CodeEditorSettings = {
  fontSize: 13,
  wordWrap: false,
  minimap: false,
  renderWhitespace: "selection"
};

function samePreview(left: PreviewSettings, right: PreviewSettings): boolean {
  return left.backgroundColor === right.backgroundColor
    && left.unlitColor === right.unlitColor
    && left.minimumRadiusPixels === right.minimumRadiusPixels;
}

export function SettingsDialog() {
  const liveSettings = useAppStore((store) => store.snapshot?.settings ?? null);
  const [open, setOpen] = useState(false);
  const [tab, setTab] = useState<SettingsTab>("general");
  const [shortcutQuery, setShortcutQuery] = useState("");
  const [pending, setPending] = useState<{ base: AppSettings; next: AppSettings } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [recordingKey, setRecordingKey] = useState(false);
  const [dialogPanel, setDialogPanel] = useState<HTMLDivElement | null>(null);

  useEffect(() => {
    const unlistenSettings = listenUiEvent("settings", () => {
      setError(null);
      setPending(null);
      setOpen(true);
    });
    const unlistenKeybindings = listenUiEvent("keybindings", () => {
      setTab("shortcuts");
      setShortcutQuery("");
      setError(null);
      setPending(null);
      setOpen(true);
    });
    return () => {
      unlistenSettings();
      unlistenKeybindings();
    };
  }, []);

  const editShortcut = (command: CommandId) => {
    setShortcutQuery(commandRegistry[command].label);
    setTab("shortcuts");
  };

  useEffect(() => {
    if (!open || recordingKey) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (!event.ctrlKey || event.altKey || event.metaKey || event.key !== "Tab") return;
      event.preventDefault();
      const index = SETTINGS_TABS.findIndex((entry) => entry.value === tab);
      const next = SETTINGS_TABS[(index + (event.shiftKey ? -1 : 1) + SETTINGS_TABS.length) % SETTINGS_TABS.length];
      if (next === undefined) return;
      if (next.value === "shortcuts" && tab !== "shortcuts") setShortcutQuery("");
      setTab(next.value);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => { window.removeEventListener("keydown", onKeyDown); };
  }, [open, recordingKey, tab]);

  const current = pending !== null && pending.base === liveSettings ? pending.next : liveSettings;

  async function update(next: AppSettings) {
    if (liveSettings === null) return;
    const previewChanged = !samePreview(liveSettings.preview ?? DEFAULT_PREVIEW, next.preview ?? DEFAULT_PREVIEW);
    setPending({ base: liveSettings, next });
    setError(null);
    try {
      const snapshot = await runSnapshotCommand(() => commands.updateAppSettings(next));
      if (previewChanged) {
        await runSnapshotCommand(() => commands.setPreviewAppearance(previewAppearance(snapshot.settings)));
      }
      setPending(null);
    } catch (caught) {
      setPending(null);
      setError(errorMessage(caught));
    }
  }

  if (current === null) return null;
  const preview = current.preview ?? DEFAULT_PREVIEW;
  const raster = current.clipRaster;
  const spatial = current.spatialSnap;
  const spatialUnit = spatialUnits[spatial.unit];
  const code = current.codeEditor ?? DEFAULT_CODE_EDITOR;

  return <Dialog
    ref={setDialogPanel}
    open={open}
    onOpenChange={(nextOpen) => {
      setOpen(nextOpen);
      if (!nextOpen) setRecordingKey(false);
    }}
    title="Settings"
    header={<Tabs name="Settings categories" value={tab} options={SETTINGS_TABS} onChange={(nextTab) => {
      if (nextTab === "shortcuts" && tab !== "shortcuts") setShortcutQuery("");
      setTab(nextTab);
    }} />}
    className="settings-dialog"
    {...(recordingKey ? { focus: { onEscapeKeyDown: (event) => { event.preventDefault(); } } } : {})}
  >
    <OverlayPortal.Provider value={dialogPanel}>
      <div className={tab === "shortcuts" ? "settings-panel settings-panel-shortcuts" : "settings-panel"}>
        {tab === "general" && <div className="settings-fields">
          {desktop && <Field label="Reopen project" tip="Reopen the last project on launch">
            <Toggle name="Reopen last project" checked={current.reopenLastProject} onChange={(reopenLastProject) => void update({ ...current, reopenLastProject })} />
          </Field>}
          <Field label="Autosave" tip="Save project edits automatically">
            <Toggle name="Autosave project edits" checked={current.autosaveProjectEdits} onChange={(autosaveProjectEdits) => void update({ ...current, autosaveProjectEdits })} />
          </Field>
          <Field label="Editor mode" tip="Open project files in the visual editor or as source text">
            <Select<EditorViewMode> name="Editor mode" value={current.editorViewMode} options={EDITOR_MODE_OPTIONS} onChange={(editorViewMode) => void update({ ...current, editorViewMode })} />
            <SettingShortcut command="view.toggleGuiMode" keybindings={current.keybindings} onEdit={editShortcut} />
          </Field>
          {desktop && <Field label="Compute" tip="Where Preview, live network output, and sequence exports evaluate show frames">
            <Select<ComputeBackend> name="Compute backend" value={current.computeBackend ?? "cpu"} options={COMPUTE_OPTIONS} onChange={(computeBackend) => void update({ ...current, computeBackend })} />
          </Field>}
        </div>}

        {tab === "preview" && <div className="settings-fields">
          {desktop && <Field label="Reopen window" tip="Reopen the Preview window on launch if it was open">
            <Toggle name="Reopen preview window" checked={current.reopenPreviewWindow} onChange={(reopenPreviewWindow) => void update({ ...current, reopenPreviewWindow })} />
          </Field>}
          {desktop && <Field label="3D preview" tip="Show the layout in 3D; drag to orbit, scroll to zoom">
            <Toggle name="3D preview" checked={current.previewThreeD} onChange={(previewThreeD) => void update({ ...current, previewThreeD })} />
            <SettingShortcut command="view.togglePreviewThreeD" keybindings={current.keybindings} onEdit={editShortcut} />
          </Field>}
          {desktop && <Field label="Focus on play" tip="Bring Preview forward on play and return to the editor on pause or stop">
            <Toggle name="Focus preview on play" checked={current.sequenceFocusPreview === true} onChange={(sequenceFocusPreview) => void update({ ...current, sequenceFocusPreview })} />
          </Field>}
          <Field label="Background" tip="Background color behind fixtures in Preview and exports">
            <ColorPicker label="Preview background color" value={preview.backgroundColor} commit={(backgroundColor) => update({ ...current, preview: { ...preview, backgroundColor } })} />
            <span className="settings-color-value">{preview.backgroundColor}</span>
          </Field>
          <Field label="Unlit pixels" tip="Color of pixels with zero brightness in Preview and exports">
            <ColorPicker label="Preview unlit pixel color" value={preview.unlitColor} commit={(unlitColor) => update({ ...current, preview: { ...preview, unlitColor } })} />
            <span className="settings-color-value">{preview.unlitColor}</span>
          </Field>
          <Field label="Min pixel radius" tip="Smallest drawn pixel radius in Preview and exports">
            <NumberField name="Minimum pixel radius" min={1} max={12} step={0.5} defaultValue={DEFAULT_PREVIEW.minimumRadiusPixels} unit="px" value={preview.minimumRadiusPixels} onCommit={(minimumRadiusPixels) => void update({ ...current, preview: { ...preview, minimumRadiusPixels } })} />
          </Field>
        </div>}

        {tab === "sequence" && <div className="settings-fields">
          <Field label="Initial zoom" tip="How a sequence fits the timeline when first opened">
            <Select<SequenceInitialZoomMode> name="Initial zoom" value={current.sequenceInitialZoomMode} options={ZOOM_OPTIONS} onChange={(sequenceInitialZoomMode) => void update({ ...current, sequenceInitialZoomMode })} />
          </Field>
          {current.sequenceInitialZoomMode === "fixedPxPerSecond" && <Field label="Initial scale" tip="Initial timeline scale in pixels per second">
            <NumberField name="Initial pixels per second" min={20} max={12000} step={5} defaultValue={80} unit="px/s" value={current.sequenceInitialPxPerSecond} onCommit={(sequenceInitialPxPerSecond) => void update({ ...current, sequenceInitialPxPerSecond })} />
          </Field>}
          <Field label="Lane height" tip="Initial height of each fixture lane">
            <NumberField name="Initial lane height" min={24} max={120} step={1} defaultValue={42} unit="px" value={current.sequenceInitialLaneHeightPx} onCommit={(sequenceInitialLaneHeightPx) => void update({ ...current, sequenceInitialLaneHeightPx })} />
          </Field>
          <Field label="Follow playhead" tip="How the timeline scrolls while playing">
            <Select<SequenceFollowMode> name="Follow playhead" value={current.sequenceFollowMode} options={FOLLOW_OPTIONS} onChange={(sequenceFollowMode) => void update({ ...current, sequenceFollowMode })} />
            <SettingShortcut command="transport.cycleFollowMode" keybindings={current.keybindings} onEdit={editShortcut} />
          </Field>
          <Field label="Snap" tip="Snap timeline drags to marks and clip edges; Alt inverts">
            <Toggle name="Snap timeline drags" checked={current.sequenceSnap} onChange={(sequenceSnap) => void update({ ...current, sequenceSnap })} />
            <SettingShortcut command="view.toggleSequenceSnap" keybindings={current.keybindings} onEdit={editShortcut} />
          </Field>
          <Field label="Spectrogram" tip="Show audio frequency spectrogram behind the waveform">
            <Toggle name="Show spectrogram" checked={current.sequenceSpectrogramEnabled} onChange={(sequenceSpectrogramEnabled) => void update({ ...current, sequenceSpectrogramEnabled })} />
            <SettingShortcut command="view.toggleSpectrogram" keybindings={current.keybindings} onEdit={editShortcut} />
          </Field>
          <Field label="Marks lane only" tip="Draw marks only in the Marks lane instead of across all lanes">
            <Toggle name="Show marks only in marks lane" checked={current.sequenceMarksLaneOnly} onChange={(sequenceMarksLaneOnly) => void update({ ...current, sequenceMarksLaneOnly })} />
            <SettingShortcut command="view.toggleMarksLaneOnly" keybindings={current.keybindings} onEdit={editShortcut} />
          </Field>
          <Field label="Clip raster rows" tip="Maximum pixel rows sampled per clip thumbnail">
            <NumberField name="Maximum clip raster rows" integer min={1} max={200} step={1} defaultValue={50} value={raster.maxRows} onCommit={(maxRows) => void update({ ...current, clipRaster: { ...raster, maxRows } })} />
          </Field>
        </div>}

        {tab === "spatial" && <div className="settings-fields">
          <Field label="Snap to grid" tip="Snap fixture and layout edits to the spatial grid; Alt bypasses">
            <Toggle name="Spatial snap to grid" checked={spatial.enabled} onChange={(enabled) => void update({ ...current, spatialSnap: { ...spatial, enabled } })} />
            <SettingShortcut command="view.toggleSpatialSnap" keybindings={current.keybindings} onEdit={editShortcut} />
          </Field>
          <Field label="Grid spacing" tip="Distance between spatial snap grid lines">
            <NumberField
              name="Spatial grid spacing"
              step={0.1}
              defaultValue={Number((DEFAULT_SPATIAL_SNAP.spacingMeters / spatialUnit.meters).toPrecision(10))}
              unit={spatialUnit.label}
              value={Number((spatial.spacingMeters / spatialUnit.meters).toPrecision(10))}
              min={0.000001 / spatialUnit.meters}
              max={2000 / spatialUnit.meters}
              onCommit={(value) => void update({ ...current, spatialSnap: { ...spatial, spacingMeters: value * spatialUnit.meters } })}
            />
          </Field>
          <Field label="Unit" tip="Measurement unit used in the Fixture and Layout editors">
            <Select<SpatialUnit> name="Spatial unit" value={spatial.unit} options={SPATIAL_UNIT_OPTIONS} onChange={(unit) => void update({ ...current, spatialSnap: { ...spatial, unit } })} />
          </Field>
        </div>}

        {tab === "code" && <div className="settings-fields">
          <Field label="Font size" tip="Code editor font size">
            <NumberField name="Code editor font size" integer min={10} max={24} step={1} defaultValue={DEFAULT_CODE_EDITOR.fontSize} unit="px" value={code.fontSize} onCommit={(fontSize) => void update({ ...current, codeEditor: { ...code, fontSize } })} />
          </Field>
          <Field label="Word wrap" tip="Wrap long lines in the code editor">
            <Toggle name="Code editor word wrap" checked={code.wordWrap} onChange={(wordWrap) => void update({ ...current, codeEditor: { ...code, wordWrap } })} />
          </Field>
          <Field label="Minimap" tip="Show code overview minimap on the right edge">
            <Toggle name="Code editor minimap" checked={code.minimap} onChange={(minimap) => void update({ ...current, codeEditor: { ...code, minimap } })} />
          </Field>
          <Field label="Whitespace" tip="When to render whitespace indicators">
            <Select<CodeEditorWhitespace> name="Render whitespace" value={code.renderWhitespace} options={WHITESPACE_OPTIONS} onChange={(renderWhitespace) => void update({ ...current, codeEditor: { ...code, renderWhitespace } })} />
          </Field>
        </div>}

        {tab === "shortcuts" && <KeybindingsSettings
          keybindings={current.keybindings}
          query={shortcutQuery}
          onQueryChange={setShortcutQuery}
          onChange={(keybindings) => void update({ ...current, keybindings })}
          onRecordingChange={setRecordingKey}
        />}
      </div>
    </OverlayPortal.Provider>
    {error !== null && <div className="kit-status-error settings-error" role="alert">{error}</div>}
  </Dialog>;
}

/** Displays a setting's active keyboard shortcut and jumps to it in the Shortcuts tab when clicked. */
function SettingShortcut({
  command,
  keybindings,
  onEdit
}: {
  command: CommandId;
  keybindings: KeyBinding[];
  onEdit: (command: CommandId) => void;
}) {
  const shortcuts = boundShortcuts(keybindings, command);
  if (shortcuts.length === 0) return null;
  return <Tip label="Edit in Shortcuts tab">
    <button type="button" className="settings-shortcut" onClick={() => { onEdit(command); }}>
      {shortcuts.map(formatShortcut).join(" / ")}
    </button>
  </Tip>;
}
