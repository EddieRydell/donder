export { commands, events, ACCESS_POINT_PASSWORD } from "./generated/bindings";

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
