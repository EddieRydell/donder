import type { commands as generatedCommands, events as generatedEvents } from "../generated/bindings";
import type { CloudCommands } from "./website";
type CommandResult<T> = { status: "ok"; data: T } | { status: "error"; error: unknown };
type GeneratedCommands = typeof generatedCommands;
type Unwrapped<R> = R extends Promise<CommandResult<infer T>> ? Promise<T> : R;
export type Commands = Partial<CloudCommands> & {
  [K in keyof GeneratedCommands]: (
    ...args: Parameters<GeneratedCommands[K]>
  ) => Unwrapped<ReturnType<GeneratedCommands[K]>>;
};

export type Events = { [K in keyof typeof generatedEvents]: Pick<(typeof generatedEvents)[K], "listen"> };
export type { WebsiteAction } from "./website";
