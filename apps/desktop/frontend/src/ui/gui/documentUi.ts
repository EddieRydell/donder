import { useLayoutEffect } from "react";
import { create } from "zustand";
import type { GuiMember, SequenceAutomationTarget, SequenceSelection } from "../../types";

export type GuiFocus =
  | { type: "member"; member: GuiMember }
  | { type: "mark"; collectionId: number; index: number }
  | { type: "graphEdge"; edgeId: string }
  | { type: "consoleAction"; on: number; index: number }
  | null;
export const clipFocus = (id: number): GuiFocus => ({ type: "member", member: { type: "clip", id } });
export const focusedClipId = (focus: GuiFocus) => focus?.type === "member" && focus.member.type === "clip" ? focus.member.id : null;

type DocumentUi = {
  key: string | null;
  focus: GuiFocus;
  selection: SequenceSelection | null;
  visible: [number, number] | null;
  graphOpen: boolean;
  bindingChooser: { target: SequenceAutomationTarget } | null;
  activeMarks: string | null;
  visibleMarks: ReadonlySet<string>;
  exportRequests: number;
};
const initial = (): DocumentUi => ({
  key: null, focus: null, selection: null, visible: null, graphOpen: false,
  bindingChooser: null, activeMarks: null, visibleMarks: new Set(), exportRequests: 0
});
export const useDocumentUi = create<DocumentUi>(initial);
export const setDocumentUi = useDocumentUi.setState;
export function useOpenDocumentUi(key: string, restore: () => Partial<DocumentUi>) {
  const open = useDocumentUi((state) => state.key === key);
  useLayoutEffect(() => {
    if (useDocumentUi.getState().key !== key) setDocumentUi({ ...initial(), ...restore(), key });
  }, [key, restore]);
  return open;
}
export function showMarks(names: string[], activate: boolean) {
  setDocumentUi((state) => ({
    visibleMarks: new Set([...state.visibleMarks, ...names]),
    activeMarks: activate ? names[0] ?? state.activeMarks : state.activeMarks
  }));
}
export function requestExport() {
  setDocumentUi((state) => ({ exportRequests: state.exportRequests + 1 }));
}
export function openLayerGraph() {
  setDocumentUi({ graphOpen: true, focus: null, bindingChooser: null });
}
