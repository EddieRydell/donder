import { commands, errorMessage } from "./api";
import { sameGuiDocument } from "./snapshotState";
import { acceptSelection, orderAuthoring, useAppStore } from "./store";
import { setDocumentUi, useDocumentUi } from "./ui/gui/documentUi";

const equal = (a: number[], b: number[]) => a.length === b.length && a.every((v, i) => b[i] === v);

export function listenForAuthoring() {
  let timer: number | undefined;
  let publishing = false;
  const stopUi = useDocumentUi.subscribe((ui, previous) => {
    if (publishing || ui.key !== previous.key) return;
    const changed = ui.selection !== previous.selection;
    if (!changed && ui.visible === previous.visible) return;
    const { guiRequest, guiDocument, snapshot } = useAppStore.getState();
    if (guiDocument?.type !== "sequence" || guiRequest === null) return;
    const ids = ui.selection?.type === "clips" ? ui.selection.ids : [];
    const sync = () => {
      void orderAuthoring(async () => {
        const current = useAppStore.getState();
        const request = current.guiRequest;
        if (request === null || !sameGuiDocument(guiRequest, request) || current.snapshot?.projectEpoch !== snapshot?.projectEpoch) return;
        const result = await commands.syncAuthoring(request, ids, ui.visible);
        publishing = true;
        try {
          acceptSelection(result, request);
        } finally { publishing = false; }
      }).catch((error: unknown) => { useAppStore.getState().reportFailure("command", errorMessage(error)); });
    };
    window.clearTimeout(timer);
    if (changed && !equal(ids, snapshot?.selectedClips ?? [])) sync();
    else timer = window.setTimeout(sync, 150);
  });
  const stopHost = useAppStore.subscribe((state, previous) => {
    if (state.guiRequest !== previous.guiRequest) window.clearTimeout(timer);
    if (publishing || state.snapshot === null || state.guiDocument?.type !== "sequence") return;
    const ids = state.snapshot.selectedClips;
    if (equal(ids, previous.snapshot?.selectedClips ?? [])) return;
    publishing = true;
    try { setDocumentUi({ selection: ids.length === 0 ? null : { type: "clips", ids } }); }
    finally { publishing = false; }
  });
  return () => { window.clearTimeout(timer); stopUi(); stopHost(); };
}
