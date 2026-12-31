import { useEffect, useRef } from "react";
import { commands, errorMessage } from "../api";
import { runCommand } from "../commandRegistry";
import { desktopLanguageClient } from "../editor/desktopLanguage";
import { documentSync, useAppStore } from "../store";
import type { PersistedEditorViewState, TextDocumentSyntax } from "../types";
import type { TextNavigation } from "../workspace/navigation";
import { contentEdits } from "./source/languageClient";
import { codeEditorOptions, editorOptions, languageForSyntax, monaco } from "./source/monaco";

/** In-memory Monaco view states (scroll, cursor, folds) kept across tab switches and remounts within a project epoch. */
const sessionViewStates = new Map<string, monaco.editor.ICodeEditorViewState>();

/**
 * A project document's text in Monaco, with the language server attached.
 * The model is the editor's text: edits go to the backend as they happen, and
 * the backend's text is read again only when it changed some other way.
 */
export function TextEditor({
  root,
  epoch,
  path,
  revision,
  openPaths,
  syntax,
  readOnly,
  navigation,
  clearNavigation,
  onViewState
}: {
  root: string;
  epoch: number;
  path: string;
  /** The backend revision of the document. */
  revision: number;
  /** Documents with tabs; models of closed ones are released. */
  openPaths: string[];
  syntax: TextDocumentSyntax;
  readOnly: boolean;
  navigation: TextNavigation | null;
  clearNavigation: (value: null) => void;
  onViewState: (path: string, state: PersistedEditorViewState) => void;
}) {
  const host = useRef<HTMLDivElement | null>(null);
  const editor = useRef<monaco.editor.IStandaloneCodeEditor | null>(null);
  const lightbulbs = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const applying = useRef(false);
  const restoring = useRef(false);
  const latest = useRef({ onViewState });
  useEffect(() => { latest.current = { onViewState }; });
  const textReload = useAppStore((store) => store.textReload);
  const codeEditor = useAppStore((store) => store.snapshot?.settings.codeEditor);

  useEffect(() => {
    if (host.current === null) return;
    const initialCode = useAppStore.getState().snapshot?.settings.codeEditor;
    const created = monaco.editor.create(host.current, { ...editorOptions(), ...codeEditorOptions(initialCode), model: null });
    created.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => { runCommand("file.save"); });
    editor.current = created;
    lightbulbs.current = created.createDecorationsCollection();
    return () => {
      lightbulbs.current?.clear();
      lightbulbs.current = null;
      created.dispose();
      editor.current = null;
    };
  }, []);

  // One model per document, kept while its tab is open.
  useEffect(() => {
    const current = editor.current;
    if (current === null) return;
    const uri = monaco.Uri.file(`${root}/${path}`);
    const uriString = uri.toString();
    const stateKey = `${epoch}:${path}`;
    const language = languageForSyntax(syntax);
    const subscriptions: monaco.IDisposable[] = [];
    let cancelled = false;
    let activeModel: monaco.editor.ITextModel | null = null;
    let fixableByLine = new Map<number, { lineNumber: number; column: number }>();

    const captureViewState = () => {
      if (restoring.current || activeModel === null || current.getModel() !== activeModel) return;
      const viewState = current.saveViewState();
      if (viewState !== null) sessionViewStates.set(stateKey, viewState);
      const selection = current.getSelection();
      if (selection === null) return;
      latest.current.onViewState(path, {
        cursorAnchor: activeModel.getOffsetAt(selection.getSelectionStart()),
        cursorHead: activeModel.getOffsetAt(selection.getPosition()),
        scrollTop: current.getScrollTop()
      });
    };

    const refreshLightbulbs = () => {
      const items = desktopLanguageClient(root)?.fixableDiagnostics(uriString) ?? [];
      fixableByLine = new Map(items.map((item) => [item.lineNumber, item]));
      lightbulbs.current?.set(items.map((item) => ({
        range: new monaco.Range(item.lineNumber, 1, item.lineNumber, 1),
        options: {
          isWholeLine: false,
          glyphMarginClassName: "codicon codicon-lightbulb donder-gutter-lightbulb",
          glyphMarginHoverMessage: { value: "Quick Fix (Ctrl+.)" },
          stickiness: monaco.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges
        }
      })));
    };

    const show = (model: monaco.editor.ITextModel) => {
      activeModel = model;
      if (model.getLanguageId() !== language) monaco.editor.setModelLanguage(model, language);
      restoring.current = true;
      try {
        current.setModel(model);
        const savedView = sessionViewStates.get(stateKey);
        if (savedView !== undefined) {
          current.restoreViewState(savedView);
        } else {
          const persisted = useAppStore.getState().restoreState?.editorStates[path];
          if (persisted !== undefined) {
            const anchor = model.getPositionAt(persisted.cursorAnchor);
            const head = model.getPositionAt(persisted.cursorHead);
            current.setSelection(new monaco.Selection(anchor.lineNumber, anchor.column, head.lineNumber, head.column));
            current.setScrollTop(persisted.scrollTop);
          }
        }
      } finally {
        restoring.current = false;
      }
      const client = desktopLanguageClient(root);
      client?.attach(model);
      refreshLightbulbs();
      if (client !== null) {
        subscriptions.push(
          client.onDiagnostics((changedUri) => {
            if (changedUri === uriString) refreshLightbulbs();
          })
        );
      }
      subscriptions.push(
        model.onDidChangeContent((event) => {
          if (!applying.current) documentSync.queue(epoch, path, contentEdits(event), () => model.getValue());
        }),
        current.onDidChangeCursorSelection(captureViewState),
        current.onDidScrollChange(captureViewState),
        current.onMouseDown((event) => {
          if (event.target.type !== monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN) return;
          const line = event.target.position.lineNumber;
          const fix = fixableByLine.get(line);
          if (fix === undefined) return;
          event.event.preventDefault();
          current.focus();
          current.setPosition({ lineNumber: fix.lineNumber, column: fix.column });
          current.trigger("gutter", "editor.action.quickFix", null);
        })
      );
    };
    const existing = monaco.editor.getModel(uri);
    if (existing !== null && documentSync.revision(epoch, path) !== null) {
      show(existing);
    } else {
      restoring.current = true;
      current.setModel(null);
      restoring.current = false;
      lightbulbs.current?.clear();
      void commands.documentText(epoch, path).then((document) => {
        if (cancelled) return;
        const model = monaco.editor.getModel(uri) ?? monaco.editor.createModel(document.text, language, uri);
        replaceText(model, document.text, applying);
        documentSync.loaded(epoch, path, document.documentRevision);
        show(model);
      }).catch((error: unknown) => { useAppStore.getState().reportFailure("command", errorMessage(error)); });
    }
    return () => {
      captureViewState();
      cancelled = true;
      lightbulbs.current?.clear();
      for (const subscription of subscriptions) subscription.dispose();
    };
  }, [epoch, path, root, syntax]);

  useEffect(() => {
    const open = new Set(openPaths.map((open) => monaco.Uri.file(`${root}/${open}`).toString()));
    for (const model of monaco.editor.getModels()) {
      if (model.uri.scheme === "file" && !open.has(model.uri.toString())) model.dispose();
    }
    const prefix = `${epoch}:`;
    for (const key of [...sessionViewStates.keys()]) {
      if (!key.startsWith(prefix)) sessionViewStates.delete(key);
    }
  }, [epoch, openPaths, root]);

  // The backend's text changed some other way: a reload, a GUI edit, a rename.
  useEffect(() => {
    const known = documentSync.revision(epoch, path);
    if (known === null || known === revision || documentSync.pending(epoch, path)) return;
    const uri = monaco.Uri.file(`${root}/${path}`);
    void commands.documentText(epoch, path).then((document) => {
      const model = monaco.editor.getModel(uri);
      if (model === null || documentSync.pending(epoch, path) || documentSync.revision(epoch, path) !== known) return;
      replaceText(model, document.text, applying);
      documentSync.loaded(epoch, path, document.documentRevision);
    }).catch((error: unknown) => { useAppStore.getState().reportFailure("command", errorMessage(error)); });
  }, [epoch, path, revision, root, textReload]);

  useEffect(() => { editor.current?.updateOptions({ readOnly }); }, [readOnly]);

  useEffect(() => {
    if (codeEditor !== undefined) editor.current?.updateOptions(codeEditorOptions(codeEditor));
  }, [codeEditor]);

  useEffect(() => {
    const current = editor.current;
    if (current === null || navigation === null || navigation.path !== path) return;
    let cancelled = false;
    const reveal = async (model: monaco.editor.ITextModel) => {
      let range = navigation.target;
      if (typeof range === "string") {
        const symbols = await desktopLanguageClient(root)?.documentSymbols(model);
        if (cancelled || current.getModel() !== model) return;
        const symbol = symbols?.find((entry) => entry.name === range);
        if (symbol === undefined) throw new Error(`Could not find the definition of ${range} in ${path}.`);
        range = symbol.selectionRange;
      }
      if (range !== null) {
        const selection = new monaco.Range(range.start.line + 1, range.start.character + 1, range.end.line + 1, range.end.character + 1);
        current.setSelection(selection);
        current.revealRangeInCenter(selection);
      }
      current.focus();
    };
    // Opening a new tab can deliver the navigation before documentText resolves.
    const apply = () => {
      const model = current.getModel();
      if (model === null) return;
      void reveal(model).catch((error: unknown) => {
        if (!cancelled) useAppStore.getState().reportFailure("languageServer", errorMessage(error));
      }).finally(() => {
        if (!cancelled) clearNavigation(null);
      });
    };
    // setModel fires before show finishes attaching the server and restoring the cursor.
    const subscription = current.onDidChangeModel(() => {
      queueMicrotask(() => { if (!cancelled) apply(); });
    });
    apply();
    return () => {
      cancelled = true;
      subscription.dispose();
    };
  }, [navigation, path, root, clearNavigation]);

  return <div ref={host} className="editor-host" />;
}

/** Show the backend's text without sending it back as an edit. */
function replaceText(model: monaco.editor.ITextModel, text: string, applying: { current: boolean }) {
  if (model.getValue() === text) return;
  applying.current = true;
  model.pushEditOperations([], [{ range: model.getFullModelRange(), text }], () => null);
  applying.current = false;
}
