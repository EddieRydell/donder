import { ACCESS_POINT_PASSWORD, commands as generatedCommands, events } from "../generated/bindings";

export { ACCESS_POINT_PASSWORD, events };

import type { Commands, WebsiteAction } from "./contract";
import { cloudCommands } from "./cloud";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Channel } from "@tauri-apps/api/core";
import type { ExportProgress } from "../types";
export function exportChannel(onmessage: (progress: ExportProgress) => void) {
  const channel = new Channel<ExportProgress>();
  channel.onmessage = onmessage;
  return channel;
}
export { convertFileSrc } from "@tauri-apps/api/core";
export const appWindow: ReturnType<typeof getCurrentWindow> | null =
  typeof window === "undefined" || !("__TAURI_INTERNALS__" in window) ? null : getCurrentWindow();
export const previewHost: import("../ui/BrowserPreview").PreviewHost | null = null;
export function projectLabel(name: string) {
  return name;
}
export const desktop: boolean = true;
export function cloudSaved() { return false; }
export const websiteAction: ((action: WebsiteAction) => Promise<void>) | undefined = undefined;
/** The generated commands, with every tauri-specta `Result` resolved to its data or rejected as an `Error`. */
export const commands = { ...cloudCommands, ...Object.fromEntries(
  Object.entries(generatedCommands).map(([name, command]) => [
    name,
    async (...args: unknown[]) => unwrapResult(await (command as (...args: unknown[]) => Promise<unknown>)(...args))
  ])
) } as Commands;

type CommandResult<T> = { status: "ok"; data: T } | { status: "error"; error: unknown };
function unwrapResult(value: unknown): unknown {
  if (!isCommandResult(value)) return value;
  if (value.status === "error") throw new Error(String(value.error));
  return value.data;
}

function isCommandResult(value: unknown): value is CommandResult<unknown> {
  if (typeof value !== "object" || value === null || Object.keys(value).length !== 2 || !("status" in value))
    return false;
  return (value.status === "ok" && "data" in value) || (value.status === "error" && "error" in value);
}
