import { AudioCurveEditor, AudioWindow, defaultAudioCurve } from "./AudioCurveEditor";
import { commands, errorMessage } from "../../../../api";
import { runGuiEditCommand } from "../../../../store";
import { put, remove, site } from "../../edits";
import { navigateToGuiObject } from "../../../../workspace/navigation";
import { useContext, useState, type ReactNode } from "react";
import { AudioWaveform, ArrowDown, ArrowUp, Diamond, FlipHorizontal2, FlipVertical2, Image as ImageIcon, Link2, Link2Off, Minus, Plus, Spline, SquareArrowOutUpRight, Trash2, Type, X, type LucideIcon } from "lucide-react";

import type { GuiMember, GuiClip, SequenceAutomationTarget, SequenceParamRange, SequenceCurveLibraryItem, SequenceGradientLibraryItem, SequenceClipParam, SequenceParamValue, SequenceMarkCollection, SequenceCurveValue, SequenceGradientValue, SequenceLibraryLink } from "../../../../types";

import { ColorPicker } from "../../../ColorPicker";
import { AddRow, Button, IconButton, MenuButton, NumberField, Select, TextField, Toggle, type MenuEntry } from "../../../kit";
import { useFieldProblem } from "../../problems";
import { automationTargetsEqual, clamp } from "../../shared";
import { flipCurveHorizontal, flipCurveVertical, linearCurve } from "../../curveMath";
import { CurveEditor, curveAxis, fromCurveAxis, normalizeSequenceCurve, roundCurveValue, toCurveAxis } from "../../CurveEditor";
import { GradientEditor, normalizeSequenceGradientStops, sortGradientStops } from "../../GradientEditor";
import { ParamField, ParamProblem } from "../../ParamProblem";
import { setDocumentUi, useDocumentUi } from "../../documentUi";
import { WindowFields } from "../../WindowFields";

/** The select value for a marks parameter with no collection; collection keys are never empty. */
const NO_MARK_COLLECTION = "";
/** The source select value for a value stored in the parameter itself. */
const CUSTOM_SOURCE = "custom";

/** How a sequence binds a parameter to an automation. */
type AutomationBindingControls = {
  target: SequenceAutomationTarget;
  /** The sequence's automations. */
  automations: GuiClip[];
  /** Whether a new automation has a row to go in. */
  canCreate: boolean;
};

export function TypedParamInput({
  param,
  commitParam,
  curveLibrary,
  gradientLibrary,
  markCollections,
  automation = null,
  automationControl = null,
  linked = false,
  member = null
}: {
  param: SequenceClipParam;
  commitParam: (name: string, value: SequenceParamValue) => Promise<void>;
  curveLibrary: SequenceCurveLibraryItem[];
  gradientLibrary: SequenceGradientLibraryItem[];
  markCollections: Pick<SequenceMarkCollection, "id" | "name">[];
  automation?: AutomationBindingControls | null;
  /** Controls that link the parameter to its automation, in place of a sequence's. */
  automationControl?: ReactNode;
  /** Whether `automationControl` has linked the parameter to what sets it. */
  linked?: boolean;
  /** The clips or graph node whose parameter it is, where a refused edit of it shows. */
  member?: GuiMember | GuiMember[] | null;
}) {
  const problem = useFieldProblem(member ?? [], { type: "param", name: param.name });
  // A clip's or operator's own parameter, not an option's field, can follow a curve over its time.
  const followable = member !== null && param.supportsAutomation && param.kind.type !== "curve";
  const input = <TypedParamValue param={param} commitParam={commitParam} curveLibrary={curveLibrary} gradientLibrary={gradientLibrary}
    markCollections={markCollections} automation={automation} automationControl={automationControl} linked={linked} followable={followable} />;
  return member === null ? input : <ParamProblem problem={problem}>{input}</ParamProblem>;
}

function TypedParamValue({
  param,
  commitParam,
  curveLibrary,
  gradientLibrary,
  markCollections,
  automation,
  automationControl,
  linked,
  followable = false
}: {
  param: SequenceClipParam;
  commitParam: (name: string, value: SequenceParamValue) => Promise<void>;
  curveLibrary: SequenceCurveLibraryItem[];
  gradientLibrary: SequenceGradientLibraryItem[];
  markCollections: Pick<SequenceMarkCollection, "id" | "name">[];
  automation: AutomationBindingControls | null;
  automationControl: ReactNode;
  linked: boolean;
  /** Whether it can follow a curve of its own over its clip's or operator's time. */
  followable?: boolean;
}) {
  const commit = (value: SequenceParamValue) => {
    return commitParam(param.name, value);
  };
  const audio = useContext(AudioWindow);
  const automated = linked || param.automation !== null;
  const tip = paramTip(param);

  if (!param.editable && !automated) {
    return <ParamField label={param.name} tip={tip}><span className="effect-param-unavailable">Unavailable</span></ParamField>;
  }

  const followAudio = () => { void commit({ type: "audioCurve", settings: defaultAudioCurve() }); };
  if (param.value.type === "audioCurve") {
    return <AudioCurveEditor name={param.name} settings={param.value.settings} range={param.range}
      commit={(settings) => commit({ type: "audioCurve", settings })}
      bake={(curve) => commit({ type: "curve", value: { curve, link: { type: "inline" } } })}
      hold={followable ? (level) => commit(heldValue(param, level)) : null}
      declarations={curveLibrary} link={(item) => commit({ type: "curve", value: { curve: item.curve, link: { type: "library", path: item.path, objectKey: item.objectKey, displayName: item.displayName } } })} />;
  }
  // A parameter that follows its own curve edits the curve, and holds one value again from its start.
  if (followable && param.value.type === "curve") {
    const curve = param.value.value;
    return (
      <CurveValueEditor followAudio={audio === undefined ? undefined : followAudio} name={param.name} tip={tip} value={curve} declarations={curveLibrary} range={param.range}
        commit={(value) => commit({ type: "curve", value })}
        actions={<IconButton icon={Minus} label="Hold one value" onClick={() => void commit(heldValue(param, curve.curve.points[0]?.value ?? 0))} />} />
    );
  }
  const automationActions = (
    <ParamModulationControls
      param={param}
      automation={automation}
      automationControl={automationControl}
      automated={automated}
      followable={followable}
      onFollowCurve={() => void commit(followedCurve(param))}
      onFollowAudio={audio === undefined ? null : followAudio}
    />
  );
  // An automated parameter shows no value of its own: automation sets it, so only its controls remain.
  const valueField = (control: ReactNode) => (
    <ParamField label={param.name} tip={tip}>
      {automated ? null : control}
      {automationActions}
    </ParamField>
  );
  switch (param.value.type) {
    case "int":
      return valueField(<NumberParam name={param.name} value={param.value.value} step={1} integer range={param.range} commit={(value) => commit({ type: "int", value })} />);
    case "float":
      return valueField(<NumberParam name={param.name} value={param.value.value} step={0.05} integer={false} range={param.range} commit={(value) => commit({ type: "float", value })} />);
    case "bool":
      return valueField(<Toggle name={param.name} checked={param.value.value} onChange={(value) => void commit({ type: "bool", value })} />);
    case "color":
      return (
        <ParamField label={param.name} tip={tip}>
          <ColorPicker
            value={param.value.value}
            label={param.name}
            commit={(value) => commit({ type: "color", value })}
          />
        </ParamField>
      );
    case "enum": {
      const { value: chosen, fields } = param.value;
      const option = param.options.find((candidate) => candidate.name === chosen);
      const select = valueField(
        <Select
          name={param.name}
          value={chosen}
          options={param.options.map((candidate) => ({ value: candidate.name, label: candidate.name }))}
          onChange={(next) => void commit(optionValue(param, next))}
        />
      );
      if (option === undefined || option.fields.length === 0) return select;
      // The chosen option's fields, each with its own input; another option starts from its fields' defaults.
      return (
        <div className="effect-param-group">
          {select}
          <div className="enum-param-fields">
            {option.fields.map((field) => {
              const value = fields.find((candidate) => candidate.name === field.name)?.value;
              if (value === undefined) throw new Error(`Option \`${chosen}\` has no value for \`${field.name}\`.`);
              return <TypedParamInput key={field.name} param={{ ...field, value }} curveLibrary={curveLibrary} gradientLibrary={gradientLibrary} markCollections={markCollections}
                commitParam={(name, next) => commit({ type: "enum", value: chosen, fields: fields.map((candidate) => candidate.name === name ? { name, value: next } : candidate) })} />;
            })}
          </div>
        </div>
      );
    }
    case "curve":
      return (
        <CurveValueEditor followAudio={audio === undefined ? undefined : followAudio} name={param.name} tip={tip} value={param.value.value} declarations={curveLibrary} range={param.range}
          commit={(value) => commit({ type: "curve", value })}
          disabled={automated} actions={automationActions} />
      );
    case "gradient":
      return (
        <GradientValueEditor name={param.name} tip={tip} value={param.value.value} declarations={gradientLibrary}
          commit={(value) => commit({ type: "gradient", value })} />
      );
    case "array":
      return <ArrayParam param={param} values={param.value.values} tip={tip} curveLibrary={curveLibrary} gradientLibrary={gradientLibrary} markCollections={markCollections}
        commit={(values) => commit({ type: "array", values })} />;
    case "marks":
      return (
        <ParamField label={param.name} tip={tip}>
          <Select
            name={param.name}
            value={param.value.id === null ? NO_MARK_COLLECTION : String(param.value.id)}
            options={[
              { value: NO_MARK_COLLECTION, label: "None" },
              ...markCollections.map((collection) => ({ value: String(collection.id), label: collection.name }))
            ]}
            onChange={(key) => void commit({ type: "marks", id: key === NO_MARK_COLLECTION ? null : Number(key) })}
          />
        </ParamField>
      );
    case "text":
      return valueField(<TextField name={param.name} value={param.value.value} onCommit={(value) => void commit({ type: "text", value })} />);
    case "font": {
      const font = param.value.value;
      return valueField(<AssetFileParam name={param.name} icon={Type} choose={commands.chooseFontFile} chooseTip="Choose a font file" clearLabel="No font"
        file={font?.file ?? null} measure={font?.height ?? null} initialMeasure={INITIAL_FONT_HEIGHT} maxMeasure={MAX_FONT_HEIGHT} measureName="height"
        commit={(value) => commit({ type: "font", value: value === null ? null : { file: value.file, height: value.measure } })} />);
    }
    case "image": {
      const image = param.value.value;
      return valueField(<AssetFileParam name={param.name} icon={ImageIcon} choose={commands.chooseImageFile} chooseTip="Choose an image file" clearLabel="No image"
        file={image?.file ?? null} measure={image?.size ?? null} initialMeasure={INITIAL_IMAGE_SIZE} maxMeasure={MAX_IMAGE_SIZE} measureName="size"
        commit={(value) => commit({ type: "image", value: value === null ? null : { file: value.file, size: value.measure } })} />);
    }
  }
}

/** The line height a chosen font starts at, in pixels. */
const INITIAL_FONT_HEIGHT = 8;
/** The tallest line a font is drawn at, as the model allows. */
const MAX_FONT_HEIGHT = 256;
/** The longest side a chosen image starts at, in pixels. */
const INITIAL_IMAGE_SIZE = 32;
/** The longest side an image is scaled to, as the model allows. */
const MAX_IMAGE_SIZE = 256;

/** An asset file and the pixel measure it is drawn at; choosing a file outside the project copies it in. */
function AssetFileParam({ name, icon, choose, chooseTip, clearLabel, file, measure, initialMeasure, maxMeasure, measureName, commit }: {
  name: string;
  icon: LucideIcon;
  choose: () => Promise<string | null>;
  chooseTip: string;
  clearLabel: string;
  file: string | null;
  measure: number | null;
  initialMeasure: number;
  maxMeasure: number;
  measureName: string;
  commit: (value: { file: string; measure: number } | null) => Promise<void>;
}) {
  const [failure, setFailure] = useState<string | null>(null);
  const pick = async () => {
    try {
      const chosen = await choose();
      setFailure(null);
      if (chosen !== null) await commit({ file: chosen, measure: measure ?? initialMeasure });
    } catch (error: unknown) {
      setFailure(errorMessage(error));
    }
  };
  return (
    <>
      <Button icon={icon} failed={failure !== null} tip={failure ?? file ?? chooseTip} onClick={() => void pick()}>
        {file === null ? "None" : file.split("/").pop()}
      </Button>
      {file !== null && measure !== null && <>
        <NumberField name={`${name} ${measureName}`} value={measure} step={1} integer min={1} max={maxMeasure} unit="px"
          onCommit={(next) => void commit({ file, measure: next })} />
        <IconButton icon={X} label={clearLabel} onClick={() => void commit(null)} />
      </>}
    </>
  );
}

/** A flat curve at the parameter's value, normalized as curves are stored. */
function followedCurve(param: SequenceClipParam): SequenceParamValue {
  const { value } = param;
  const range = param.range ?? { min: 0, max: 1 };
  const span = range.max - range.min;
  const level =
    value.type === "int" || value.type === "float" ? (span === 0 ? 0 : (value.value - range.min) / span)
    : value.type === "bool" ? (value.value ? 1 : 0)
    : value.type === "enum" ? (param.options.findIndex((option) => option.name === value.value) + 0.5) / param.options.length
    : 0;
  const held = clamp(level, 0, 1);
  return { type: "curve", value: { curve: linearCurve([{ time: 0, value: held }, { time: 1, value: held }]), link: { type: "inline" } } };
}

/** The value a parameter holds at `level` of its curve, as playback maps it. */
function heldValue(param: SequenceClipParam, level: number): SequenceParamValue {
  const range = param.range ?? { min: 0, max: 1 };
  const value = range.min + (range.max - range.min) * level;
  switch (param.kind.type) {
    case "int": return { type: "int", value: Math.round(value) };
    case "float": return { type: "float", value };
    case "bool": return { type: "bool", value: level >= 0.5 };
    case "enum": {
      const option = param.options[Math.min(Math.floor(level * param.options.length), param.options.length - 1)];
      if (option === undefined) throw new Error(`Parameter ${param.name} has no options.`);
      return optionValue(param, option.name);
    }
    case "color":
    case "curve":
    case "gradient":
    case "array":
    case "marks":
    case "text":
    case "font":
    case "image":
      throw new Error(`Parameter ${param.name} can't hold a curve's value.`);
  }
}

/** Option `name` of an enum parameter, its fields at their defaults. */
function optionValue(param: SequenceClipParam, name: string): SequenceParamValue {
  const option = param.options.find((candidate) => candidate.name === name);
  return { type: "enum", value: name, fields: (option?.fields ?? []).map((field) => ({ name: field.name, value: field.value })) };
}

function formatRange(range: SequenceParamRange) {
  return `${roundCurveValue(range.min)}..${roundCurveValue(range.max)}`;
}

/** The hover text of a param's name: its description and, unless its field shows it, its declared range. */
function paramTip(param: SequenceClipParam): string | undefined {
  const fieldShowsRange = param.value.type === "int" || param.value.type === "float";
  const parts = [param.description, param.range === null || fieldShowsRange ? null : formatRange(param.range)].filter((part) => part !== null);
  return parts.length === 0 ? undefined : parts.join(" · ");
}

function NumberParam({ name, value, step, integer, range, commit }: {
  name: string;
  value: number;
  step: number;
  integer: boolean;
  range: SequenceParamRange | null;
  commit: (value: number) => Promise<void>;
}) {
  return <NumberField
    name={name}
    value={value}
    step={step}
    integer={integer}
    {...(range === null ? {} : { min: range.min, max: range.max, showRange: true })}
    onCommit={(next) => void commit(next)}
  />;
}

/**
 * Automation and curve/audio modulation controls for a parameter: when bound to an automation, shows
 * its window and unlink button inline; otherwise collapses binding and curve/audio actions into a
 * single menu trigger so the parameter control keeps full width.
 */
function ParamModulationControls({
  param,
  automation,
  automationControl,
  automated,
  followable,
  onFollowCurve,
  onFollowAudio
}: {
  param: SequenceClipParam;
  automation: AutomationBindingControls | null;
  automationControl: ReactNode;
  automated: boolean;
  followable: boolean;
  onFollowCurve: () => void;
  onFollowAudio: (() => void) | null;
}) {
  const target = automation?.target ?? null;
  const choosing = useDocumentUi((ui) => target !== null && ui.bindingChooser !== null && automationTargetsEqual(ui.bindingChooser.target, target));

  if (automationControl !== null) {
    const followEntries: MenuEntry[] = followable && !automated ? [
      { type: "action", label: "Follow a curve", icon: Spline, onSelect: onFollowCurve },
      ...(onFollowAudio === null ? [] : [{ type: "action" as const, label: "Follow audio", icon: AudioWaveform, onSelect: onFollowAudio }])
    ] : [];
    return <>
      {automationControl}
      {followEntries.length > 0 && (
        <MenuButton align="end" entries={followEntries}>
          <IconButton icon={Diamond} label="Modulate parameter" />
        </MenuButton>
      )}
    </>;
  }

  if (automation !== null && param.supportsAutomation && param.automation !== null) {
    const { clipId, window: bounds } = param.automation;
    return (
      <>
        <WindowFields
          value={bounds}
          range={param.range}
          onChange={(next) =>
            void put(site({ type: "clip", id: clipId }, { type: "binding", target: automation.target }), { type: "window", window: next })
          }
        />
        <IconButton
          icon={Link2Off}
          label="Unlink automation"
          onClick={() =>
            void remove(site({ type: "clip", id: clipId }, { type: "binding", target: automation.target }))
          }
        />
      </>
    );
  }

  const entries: MenuEntry[] = [];
  if (automation !== null && param.supportsAutomation) {
    entries.push(
      {
        type: "action",
        label: "Bind to automation",
        icon: Link2,
        disabled: automation.automations.length === 0,
        onSelect: () => {
          setDocumentUi({ bindingChooser: { target: automation.target }, graphOpen: false });
        }
      },
      {
        type: "action",
        label: "New automation",
        icon: Plus,
        disabled: !automation.canCreate,
        onSelect: () => {
          void runGuiEditCommand((request) =>
            commands.applyGuiEdit(request, { type: "sequence", edit: {
              type: "addAutomationFor",
              target: automation.target
            } })
          );
        }
      }
    );
  }
  if (followable && !automated) {
    if (entries.length > 0) entries.push({ type: "separator" });
    entries.push({ type: "action", label: "Follow a curve", icon: Spline, onSelect: onFollowCurve });
    if (onFollowAudio !== null) {
      entries.push({ type: "action", label: "Follow audio", icon: AudioWaveform, onSelect: onFollowAudio });
    }
  }

  if (entries.length === 0) return null;
  return (
    <>
      <MenuButton align="end" entries={entries}>
        <IconButton icon={Diamond} pressed={choosing} label="Modulate parameter" />
      </MenuButton>
      {choosing && <IconButton icon={X} label="Cancel choosing" onClick={() => { setDocumentUi({ bindingChooser: null }); }} />}
    </>
  );
}

/** An array parameter: each item edited as the array's element, added from the item the backend gives every array parameter. */
function ArrayParam({ param, values, tip, curveLibrary, gradientLibrary, markCollections, commit }: {
  param: SequenceClipParam;
  values: SequenceParamValue[];
  tip: string | undefined;
  curveLibrary: SequenceCurveLibraryItem[];
  gradientLibrary: SequenceGradientLibraryItem[];
  markCollections: Pick<SequenceMarkCollection, "id" | "name">[];
  commit: (values: SequenceParamValue[]) => Promise<void>;
}) {
  if (param.kind.type !== "array" || param.newItem === null) throw new Error(`Parameter ${param.name} is not an array.`);
  const { element } = param.kind;
  const initial = param.newItem;
  return <ArrayShell name={param.name} tip={tip} values={values}
    newValue={() => values[values.length - 1] ?? initial}
    commit={commit}
    render={(value, index) => <TypedParamValue
      param={{ ...param, name: `${param.name} ${index + 1}`, description: null, kind: element, value, automation: null, newItem: null, supportsAutomation: false, editable: true }}
      commitParam={(_, next) => commit(replaceAt(values, index, next))}
      curveLibrary={curveLibrary} gradientLibrary={gradientLibrary} markCollections={markCollections}
      automation={null} automationControl={null} linked={false} />} />;
}

function ArrayShell<T>({
  name,
  tip,
  values,
  newValue,
  commit,
  render
}: {
  name: string;
  tip: string | undefined;
  values: T[];
  newValue: () => T;
  commit: (values: T[]) => Promise<void>;
  render: (value: T, index: number) => ReactNode;
}) {
  const add = () => void commit([...values, newValue()]);
  return (
    <div className="effect-param-group array-param-editor">
      <ParamField label={name} tip={tip}>
        {values.length === 0 ? <AddRow label="Add item" onAdd={add} /> : <IconButton icon={Plus} label="Add item" onClick={add} />}
      </ParamField>
      {values.map((value, index) => (
        <div key={index} className="array-param-row">
          <div className="array-param-row-main">{render(value, index)}</div>
          <div className="array-param-actions">
            <IconButton icon={ArrowUp} label="Move up" disabled={index === 0} onClick={() => void commit(moveArrayItem(values, index, index - 1))} />
            <IconButton icon={ArrowDown} label="Move down" disabled={index >= values.length - 1} onClick={() => void commit(moveArrayItem(values, index, index + 1))} />
            <IconButton icon={Trash2} label="Remove item" danger onClick={() => void commit(values.filter((_, itemIndex) => itemIndex !== index))} />
          </div>
        </div>
      ))}
    </div>
  );
}

type LibraryEditorProps<T> = {
  value: T;
  commit: (value: T) => Promise<void>;
  readOnly?: boolean;
  showName?: boolean;
  headerActions?: ReactNode;
};

function CurveValueEditor({ followAudio, name, tip, value, declarations, range, commit, disabled = false, actions = null }: {
  name: string;
  tip: string | undefined;
  followAudio: (() => void) | undefined;
  value: SequenceCurveValue;
  declarations: SequenceCurveLibraryItem[];
  range: SequenceParamRange | null;
  commit: (value: SequenceCurveValue) => Promise<void>;
  disabled?: boolean;
  actions?: ReactNode;
}) {
  // Curves are stored normalized; the editor shows them in the param's range.
  const curve = toCurveAxis(normalizeSequenceCurve(value.curve), range);
  return <LibraryValueShell name={name} tip={tip} label="curve" followAudio={followAudio} libraryLink={value.link} declarations={declarations}
    value={curve} commit={(next) => commit({ curve: fromCurveAxis(next, range), link: { type: "inline" } })}
    disabled={disabled} actions={actions} dockActions
    link={(item) => commit({ curve: item.curve, link: { type: "library", path: item.path, objectKey: item.objectKey, displayName: item.displayName } })}
    unlink={() => commit({ curve: fromCurveAxis(curve, range), link: { type: "inline" } })}
    flipHorizontal={(current) => flipCurveHorizontal(current, roundCurveValue)}
    flipVertical={(current) => {
      const axis = curveAxis(current.points, range);
      return flipCurveVertical(current, axis.min, axis.max, roundCurveValue);
    }}
    render={({ value: edited, ...props }) => <CurveEditor name={name} range={range} curve={edited} {...props} />} />;
}

function GradientValueEditor({ name, tip, value, declarations, commit }: {
  name: string;
  tip: string | undefined;
  value: SequenceGradientValue;
  declarations: SequenceGradientLibraryItem[];
  commit: (value: SequenceGradientValue) => Promise<void>;
}) {
  const { space } = value.gradient;
  const stops = normalizeSequenceGradientStops(value.gradient.stops);
  return <LibraryValueShell name={name} tip={tip} label="gradient" libraryLink={value.link} declarations={declarations}
    value={stops} commit={(next) => commit({ gradient: { space, stops: next }, link: { type: "inline" } })}
    link={(item) => commit({ gradient: item.gradient, link: { type: "library", path: item.path, objectKey: item.objectKey, displayName: item.displayName } })}
    unlink={() => commit({ gradient: { space, stops }, link: { type: "inline" } })}
    flipHorizontal={(current) => sortGradientStops(current.map((point) => ({ ...point, time: roundCurveValue(1 - point.time) })))}
    render={({ value: edited, ...props }) => <GradientEditor name={name} space={space} points={edited} commitSpace={(next) => commit({ gradient: { space: next, stops }, link: { type: "inline" } })} {...props} />} />;
}

type LibraryItem = { path: string; objectKey: string; displayName: string };

/**
 * A curve or gradient that is either stored in the parameter or linked to a library declaration.
 * A linked value is read-only until explicitly unlinked via "Make independent" or "Custom".
 */
function LibraryValueShell<T, S extends LibraryItem>({
  name,
  tip,
  label,
  libraryLink,
  followAudio,
  declarations,
  value,
  commit,
  disabled = false,
  actions = null,
  dockActions = false,
  link,
  unlink,
  flipHorizontal,
  flipVertical,
  render
}: {
  name: string;
  tip: string | undefined;
  label: "curve" | "gradient";
  libraryLink: SequenceLibraryLink;
  followAudio?: (() => void) | undefined;
  declarations: S[];
  value: T;
  commit: (value: T) => Promise<void>;
  disabled?: boolean;
  actions?: ReactNode;
  dockActions?: boolean;
  link: (declaration: S) => Promise<void>;
  unlink: () => Promise<void>;
  flipHorizontal: (value: T) => T;
  flipVertical?: (value: T) => T;
  render: (props: LibraryEditorProps<T>) => ReactNode;
}) {
  const linkedDeclaration = libraryLink.type === "library" ? libraryLink : null;
  const readOnly = disabled || linkedDeclaration !== null;
  const selectedDeclarationIndex = linkedDeclaration === null
    ? -1
    : declarations.findIndex((item) => item.path === linkedDeclaration.path && item.objectKey === linkedDeclaration.objectKey);
  const sourceOptions = [
    { value: CUSTOM_SOURCE, label: "Custom" },
    ...(followAudio === undefined ? [] : [{ value: "audio", label: "Audio", icon: AudioWaveform }]),
    ...(linkedDeclaration !== null && selectedDeclarationIndex === -1 ? [{ value: "library:-1", label: linkedDeclaration.displayName }] : []),
    ...declarations.map((item, index) => ({ value: `library:${index}`, label: item.displayName }))
  ];
  const actionControls = (!readOnly || actions !== null) ? <>
    {!readOnly && <>
      <IconButton
        icon={FlipHorizontal2}
        label="Flip horizontal"
        onClick={() => void commit(flipHorizontal(value))}
      />
      {flipVertical !== undefined && <IconButton icon={FlipVertical2} label="Flip vertical" onClick={() => void commit(flipVertical(value))} />}
    </>}
    {actions}
  </> : null;
  return (
    <div className={`effect-param-group param-source-shell ${linkedDeclaration !== null ? "linked" : ""}`}>
      <ParamField label={name} tip={tip}>
        <Select
          name={`${name} ${label}`}
          disabled={disabled}
          value={linkedDeclaration === null ? CUSTOM_SOURCE : `library:${selectedDeclarationIndex}`}
          options={sourceOptions}
          onChange={(nextValue) => {
            if (nextValue === "audio") { followAudio?.(); return; }
            if (nextValue === CUSTOM_SOURCE) {
              if (linkedDeclaration !== null) void unlink();
              return;
            }
            const declaration = declarations[Number(nextValue.replace("library:", ""))];
            if (declaration !== undefined) void link(declaration);
          }}
        />
        {linkedDeclaration !== null && <>
          <IconButton
            icon={Link2}
            pressed
            disabled={disabled}
            label={`Linked to ${linkedDeclaration.displayName} in ${linkedDeclaration.path}. Make independent`}
            onClick={() => void unlink()}
          />
          <IconButton
            icon={SquareArrowOutUpRight}
            label={`Open ${linkedDeclaration.displayName}`}
            onClick={() => void navigateToGuiObject({ path: linkedDeclaration.path, objectKey: linkedDeclaration.objectKey }, { pushReturn: true })}
          />
        </>}
      </ParamField>
      {!dockActions && actionControls !== null && (
        <div className="param-source-actions">{actionControls}</div>
      )}
      {render({
        value,
        commit,
        readOnly,
        showName: false,
        ...(dockActions ? { headerActions: actionControls } : {})
      })}
    </div>
  );
}

function replaceAt<T>(items: T[], index: number, value: T) {
  return items.map((item, itemIndex) => (itemIndex === index ? value : item));
}

function moveArrayItem<T>(items: T[], from: number, to: number) {
  if (to < 0 || to >= items.length) return items;
  const next = [...items];
  const [item] = next.splice(from, 1);
  if (item === undefined) return items;
  next.splice(to, 0, item);
  return next;
}
