import { commands, errorMessage } from "../api";
import { documentSync, useAppStore } from "../store";
import { LanguageClient } from "../ui/source/languageClient";
import { applyTextEdits } from "./textEdits";
import { monaco } from "../ui/source/monaco";

let active: { epoch: string; client: LanguageClient; dispose: () => void } | null = null;

export function desktopLanguageClient(root: string) {
  const epoch = useAppStore.getState().snapshot?.projectEpoch;
  if (epoch === undefined) return null;
  if (active?.epoch === epoch) return active.client;
  active?.dispose();
  const folder = monaco.Uri.file(root);
  const prefix = folder.path.replace(/\/$/, "") + "/";
  let receive: ((message: string) => void) | null = null;
  const recipient = () => receive;
  let pending = Promise.resolve();
  const client = new LanguageClient({
    send(message) {
      pending = pending.then(async () => {
        if (receive === null) return;
        const results = await commands.languageMessage(epoch, message);
        const listener = recipient();
        if (listener === null) return;
        for (const result of results) listener(result);
        useAppStore.getState().reportFailure("language", null);
      }).catch((error: unknown) => {
        if (receive === null) return;
        const { id } = JSON.parse(message) as { id?: number };
        if (id !== undefined) receive(JSON.stringify({ jsonrpc: "2.0", id, error: { code: -32603, message: errorMessage(error) } }));
        useAppStore.getState().reportFailure("language", errorMessage(error));
      });
    },
    listen(listener) { receive = listener; return () => { receive = null; }; }
  }, {
    rootUri: folder.toString(), diagnostics: true, batchWorkspaceEdits: true,
    onError(error) { useAppStore.getState().reportFailure("language", errorMessage(error)); },
    async applyExternalEdits(files) {
      await documentSync.flush();
      const batch = await Promise.all(files.map(async ({ uri, edits, version }) => {
        const resource = monaco.Uri.parse(uri);
        if (resource.scheme !== "file" || !resource.path.startsWith(prefix)) throw new Error("This edit is outside the project.");
        const path = resource.path.slice(prefix.length);
        const { documentRevision, text } = await commands.documentText(epoch, path);
        const model = monaco.editor.getModel(resource);
        if (version !== undefined && model?.getVersionId() !== version) throw new Error("The document has changed.");
        return { path, documentRevision, text: applyTextEdits(text, edits) };
      }));
      useAppStore.getState().setSnapshot(await commands.applyDocumentEdits(epoch, batch));
    }
  });
  const stop = useAppStore.subscribe((state, previous) => {
    if (state.snapshot?.projectEpoch !== epoch) active?.dispose();
    else if (state.snapshot.projectRevision !== previous.snapshot?.projectRevision && !state.documentEditsPending) client.filesChanged();
  });
  active = { epoch, client, dispose() { stop(); client.dispose(); active = null; } };
  return client;
}
