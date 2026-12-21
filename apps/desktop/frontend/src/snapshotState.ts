import type { GuiDocumentRequest } from "./types";
import { sameGuiObject } from "./workspace/guiIdentity";

export function sameGuiDocument(a: GuiDocumentRequest | null, b: GuiDocumentRequest | null) {
  return a === b || (a !== null && b !== null && sameGuiObject(a, b));
}
