import { commands } from "./api";
import { exportChannel } from "#host";
import { flushDocumentSync, useAppStore } from "./store";
import type { AppSnapshot, GuiDocumentRequest, GuiEditUpdate } from "./types";

type Shape =
  | string
  | { ref: string }
  | { literal: unknown }
  | { channel: true }
  | { any: Shape[] }
  | { items: Shape }
  | { tuple: Shape[] }
  | { values: Shape }
  | { fields: Record<string, Shape>; optional: string[] };
type Binding = { args: Record<string, { type: string; shape: Shape }>; description: string };
declare const __DONDER_BINDINGS__: {
  bindings: Record<string, Binding>;
  types: Record<string, Shape>;
  declarations: Record<string, string>;
};
const { bindings, types, declarations } = __DONDER_BINDINGS__;
const owns = (object: object, key: string) => Object.prototype.hasOwnProperty.call(object, key);
function record(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

// Browser commands are ordinary typed functions. Check JSON at this boundary before
// calling any of them, including settings and other operations that never enter Rust.
function matches(shape: Shape, value: unknown): boolean {
  if (typeof shape === "string") return typeof value === shape && (shape !== "number" || Number.isFinite(value));
  if ("ref" in shape) {
    const type = types[shape.ref];
    return type !== undefined && matches(type, value);
  }
  if ("literal" in shape) return value === shape.literal;
  if ("any" in shape) return shape.any.some((item) => matches(item, value));
  if ("items" in shape) return Array.isArray(value) && value.every((item: unknown) => matches(shape.items, item));
  if ("tuple" in shape) return Array.isArray(value) && value.length === shape.tuple.length &&
    shape.tuple.every((item, index) => matches(item, value[index]));
  if ("channel" in shape || !record(value)) return false;
  if ("values" in shape) return Object.values(value).every((item) => matches(shape.values, item));
  return Object.keys(value).every((key) => owns(shape.fields, key)) &&
    Object.entries(shape.fields).every(([key, field]) =>
      owns(value, key) ? matches(field, value[key]) : shape.optional.includes(key));
}

function channel(shape: Shape) {
  return typeof shape !== "string" && "channel" in shape;
}

function signature(binding: Binding) {
  return Object.fromEntries(Object.entries(binding.args)
    .filter(([, param]) => !channel(param.shape)).map(([key, param]) => [key, param.type]));
}

export function describeEditor(name?: string | null) {
  if (name === null || name === undefined) return {
    commands: Object.fromEntries(Object.entries(bindings)
      .filter(([key]) => owns(commands, key)).map(([key, binding]) => [key, signature(binding)]))
  };
  if (owns(declarations, name)) return { name, type: declarations[name] };
  const binding = bindings[name];
  if (!binding || !owns(bindings, name) || !owns(commands, name)) throw Error("Unknown or unavailable editor binding: " + name);
  return { name, args: signature(binding), description: binding.description };
}

function snapshot(value: unknown): value is AppSnapshot {
  return record(value) && "stateRevision" in value && "projectEpoch" in value && "tabs" in value;
}

export async function callEditor(name: string, args: unknown): Promise<unknown> {
  const binding = bindings[name];
  if (!binding || !owns(bindings, name) || !owns(commands, name)) throw Error("Unknown or unavailable editor binding: " + name);
  if (!record(args) || Object.keys(args).some((key) => !owns(signature(binding), key)))
    throw Error("Expected named arguments: " + JSON.stringify(signature(binding)));
  const values = Object.entries(binding.args).map(([key, param]) => {
    if (channel(param.shape)) return exportChannel(() => {});
    if (!owns(args, key) || !matches(param.shape, args[key]))
      throw Error("Expected " + key + " of type " + param.type + ". Inspect this type with describe_editor.");
    return args[key];
  });
  await flushDocumentSync();
  const store = useAppStore.getState();
  if (store.guiEditPending || store.editConfirmation !== null) throw Error("Finish the pending edit first.");
  const invoke = commands[name as keyof typeof commands] as (...values: unknown[]) => Promise<unknown>;
  const result = await invoke(...values);
  // Follow the GUI's normal reconciliation path even for an edit to a background document.
  if (snapshot(result)) store.setSnapshot(result);
  else if (record(result) && snapshot(result["snapshot"])) {
    const request = args["request"];
    if (!("change" in result && record(request) && "path" in request &&
        store.applyGuiEditResult(request as GuiDocumentRequest, result as GuiEditUpdate))) {
      store.setSnapshot(result["snapshot"]);
    }
  }
  return result ?? null;
}
