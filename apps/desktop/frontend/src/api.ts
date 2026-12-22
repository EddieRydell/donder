export { commands, events, ACCESS_POINT_PASSWORD } from "#host";

/** What a person reads about a thrown error: its message, without the "Error:" a string conversion adds. */
export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

