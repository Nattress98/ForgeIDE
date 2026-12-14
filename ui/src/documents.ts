// Document panels: Monaco views over buffers owned by the Rust core.
//
// - User edits are forwarded in order (one queue per document) as LSP-style
//   deltas; a length check detects drift and resyncs the core buffer.
// - External changes arrive as `doc-external` events. Clean buffers apply the
//   core's line-diff edits (cursor/scroll preserved); dirty buffers show a
//   conflict banner and are never modified without the user choosing.
import { listen } from "@tauri-apps/api/event";
import { ask } from "@tauri-apps/plugin-dialog";
import { editorPosition } from "./placement";
import type { DockviewApi, IContentRenderer, ITabRenderer, DockviewPanelApi } from "dockview-core";
import { monaco } from "./monaco";
import { ipc, type EditDto, type ExternalChange } from "./ipc";
import { createSignal } from "solid-js";
import { editorOptions } from "./theme";
import { iconEl } from "./icons";
import { iconElement } from "./icon";

/** What the status bar shows for the focused editor. */
export interface ActiveInfo {
  path: string;
  line: number;
  column: number;
  languageId: string;
  encoding: string;
  lineEnding: string;
  indent: string;
}
export const [activeInfo, setActiveInfo] = createSignal<ActiveInfo | null>(null);

interface OpenDoc {
  id: number;
  path: string;
  /** LSP `file:` URI as formatted by the core. */
  uri: string;
  name: string;
  model: monaco.editor.ITextModel;
  dirty: boolean;
  deleted: boolean;
  conflict: boolean;
  queue: Promise<unknown>;
  suppress: boolean;
  /** Re-render hooks of the panel (title + banner). */
  refresh: Set<() => void>;
  /** Editors currently showing this document. */
  editors: Set<monaco.editor.IStandaloneCodeEditor>;
  /** Status-bar labels from the core (e.g. "UTF-8 with BOM", "CRLF"). */
  encoding: string;
  lineEnding: string;
}

const docs = new Map<number, OpenDoc>();
const byPath = new Map<string, number>();
let dock: DockviewApi;

const panelId = (id: number) => `doc:${id}`;
const baseName = (p: string) => p.split(/[\\/]/).pop() ?? p;

function toMonaco(e: EditDto): monaco.editor.IIdentifiedSingleEditOperation {
  return {
    range: new monaco.Range(e.startLine + 1, e.startCharacter + 1, e.endLine + 1, e.endCharacter + 1),
    text: e.text,
  };
}

function applyExternal(doc: OpenDoc, edits: EditDto[]) {
  doc.suppress = true;
  try {
    doc.model.applyEdits(edits.map(toMonaco));
  } finally {
    doc.suppress = false;
  }
  changeListeners.forEach((f) => f(doc.model));
}

function update(doc: OpenDoc) {
  doc.refresh.forEach((f) => f());
}

function enqueue<T>(doc: OpenDoc, op: () => Promise<T>): Promise<T> {
  const next = doc.queue.then(op, op);
  doc.queue = next.catch(() => undefined);
  return next;
}

function onUserEdit(doc: OpenDoc, e: monaco.editor.IModelContentChangedEvent) {
  if (doc.suppress) return;
  doc.dirty = true;
  update(doc);
  // Monaco orders changes end-to-start, matching the core's batch semantics.
  const edits: EditDto[] = e.changes.map((c) => ({
    startLine: c.range.startLineNumber - 1,
    startCharacter: c.range.startColumn - 1,
    endLine: c.range.endLineNumber - 1,
    endCharacter: c.range.endColumn - 1,
    text: c.text,
  }));
  const len = doc.model.getValueLength();
  changeListeners.forEach((f) => f(doc.model));
  enqueue(doc, () => ipc.docEdit(doc.id, edits, len)).catch((err) => {
    console.warn(`doc ${doc.id} resync after: ${err}`);
    return enqueue(doc, () => ipc.docSetText(doc.id, doc.model.getValue()));
  });
  // Edits to a file with no tab (a rename or code action touching closed files) are
  // written straight to disk, as Visual Studio does; open files stay unsaved.
  if (!hasTab(doc) && !autoSave.has(doc.id)) {
    autoSave.add(doc.id);
    setTimeout(() => {
      autoSave.delete(doc.id);
      if (doc.dirty && !hasTab(doc) && docs.get(doc.id) === doc) void saveDocument(doc).catch(console.warn);
    }, 0);
  }
}

const autoSave = new Set<number>();
const hasTab = (doc: OpenDoc) => dock.panels.some((p) => p.id === panelId(doc.id) || p.id === `diff:${doc.id}` || p.id === `diff:git:${doc.id}`);

/** Save every document with unsaved changes (Ctrl+Shift+S). */
export async function saveAllDocuments(): Promise<void> {
  await Promise.all([...docs.values()].filter((d) => d.dirty).map((d) => saveDocument(d).catch(console.warn)));
}

export async function saveDocument(doc: OpenDoc): Promise<void> {
  const r = await enqueue(doc, () => ipc.docSave(doc.id));
  if (r.saved) {
    doc.dirty = false;
    doc.deleted = false;
    doc.conflict = false;
  } else if (r.conflict) {
    doc.conflict = true;
  }
  update(doc);
}

async function reloadFromDisk(doc: OpenDoc) {
  const r = await enqueue(doc, () => ipc.docAcceptDisk(doc.id));
  applyExternal(doc, r.edits);
  doc.dirty = false;
  doc.conflict = false;
  update(doc);
}

async function keepLocal(doc: OpenDoc) {
  await enqueue(doc, () => ipc.docKeepLocal(doc.id));
  doc.conflict = false;
  update(doc);
}

async function compare(doc: OpenDoc) {
  const disk = await ipc.docDiskText(doc.id);
  const id = `diff:${doc.id}`;
  dock.getPanel(id)?.api.close();
  dock.addPanel({
    id,
    position: editorPosition(),
    component: "diff",
    tabComponent: "diff",
    title: `${doc.name} (disk ↔ yours)`,
    params: { docId: doc.id, disk },
  });
}

/** Diff of a file's HEAD text against its working copy, as an editor tab (SLICE-11). */
export async function openGitDiff(path: string, head: string) {
  const doc = await ensureDoc(path);
  const id = `diff:git:${doc.id}`;
  dock.getPanel(id)?.api.close();
  dock.addPanel({
    id,
    position: editorPosition(),
    component: "diff",
    tabComponent: "diff",
    title: `${doc.name} (HEAD ↔ working)`,
    params: { docId: doc.id, disk: head },
  });
}

function onExternal(change: ExternalChange) {
  const doc = docs.get(change.id);
  if (!doc) return;
  switch (change.kind) {
    case "reloaded":
      applyExternal(doc, change.edits);
      doc.dirty = false;
      doc.deleted = false;
      break;
    case "conflict":
      doc.conflict = true;
      break;
    case "deleted":
      doc.deleted = true;
      break;
    case "restored":
      doc.deleted = false;
      break;
  }
  update(doc);
}

// ---------------------------------------------------------------- panels

/** Set by projects.tsx: opens the "Copy from project" panel for a user secrets.json. */
export const secretsHooks = { open: (_path: string) => {} };
export const isUserSecretsFile = (p: string) => /[\\/]usersecrets[\\/][^\\/]+[\\/]secrets\.json$/i.test(p);

function documentPanel(): IContentRenderer {
  const element = document.createElement("div");
  element.className = "doc-panel";
  const banner = document.createElement("div");
  banner.className = "banner";
  const host = document.createElement("div");
  host.className = "doc-editor";
  const secretsBar = document.createElement("div");
  secretsBar.className = "secrets-bar";
  secretsBar.hidden = true;
  element.append(banner, secretsBar, host);
  let editor: monaco.editor.IStandaloneCodeEditor | undefined;
  let doc: OpenDoc | undefined;
  let render = () => {};

  return {
    element,
    init(params) {
      doc = docs.get((params.params as { docId: number }).docId);
      if (!doc) return;
      const d = doc;
      editor = monaco.editor.create(host, { ...editorOptions, model: d.model });
      const ed = editor;
      const report = () => {
        const pos = ed.getPosition();
        const o = d.model.getOptions();
        setActiveInfo({
          path: d.path,
          line: pos?.lineNumber ?? 1,
          column: pos?.column ?? 1,
          languageId: d.model.getLanguageId(),
          encoding: d.encoding,
          lineEnding: d.lineEnding,
          indent: o.insertSpaces ? `Spaces: ${o.tabSize}` : `Tab size: ${o.tabSize}`,
        });
      };
      ed.onDidChangeCursorPosition(report);
      ed.onDidFocusEditorText(report);
      params.api.onDidActiveChange((e) => e.isActive && report());
      editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => void saveDocument(d));
      editorCreatedHooks.forEach((f) => f(editor!));
      render = () => {
        params.api.setTitle(d.name + (d.deleted ? " (deleted)" : "") + (d.dirty ? " ●" : ""));
        banner.replaceChildren();
        banner.hidden = !(d.conflict || d.deleted);
        if (d.conflict) {
          banner.append(
            text("This file changed on disk and you have unsaved changes."),
            button("Compare", () => compare(d)),
            button("Reload from disk", () => reloadFromDisk(d)),
            button("Keep my changes", () => keepLocal(d)),
          );
        } else if (d.deleted) {
          banner.append(text("This file was deleted on disk. Save to recreate it."));
        }
      };
      if (isUserSecretsFile(d.path)) {
        secretsBar.hidden = false;
        secretsBar.append(text("User secrets"), button("Copy from project…", () => secretsHooks.open(d.path)));
      }
      d.refresh.add(render);
      d.editors.add(editor);
      render();
    },
    dispose() {
      doc?.refresh.delete(render);
      if (editor) doc?.editors.delete(editor);
      editor?.dispose();
    },
  };
}

function diffPanel(): IContentRenderer {
  const element = document.createElement("div");
  element.className = "doc-editor";
  let diff: monaco.editor.IStandaloneDiffEditor | undefined;
  let original: monaco.editor.ITextModel | undefined;
  return {
    element,
    init(params) {
      const { docId, disk } = params.params as { docId: number; disk: string };
      const doc = docs.get(docId);
      if (!doc) return;
      original = monaco.editor.createModel(disk, doc.model.getLanguageId());
      diff = monaco.editor.createDiffEditor(element, { ...editorOptions, readOnly: false });
      // The right side is the live document model: edits there are real edits.
      diff.setModel({ original, modified: doc.model });
    },
    dispose() {
      diff?.dispose();
      original?.dispose();
    },
  };
}

/** Tab with a close button that asks before discarding unsaved changes. */
function documentTab(checkDirty = true): ITabRenderer {
  const element = document.createElement("div");
  element.className = "doc-tab";
  let icon: HTMLElement = document.createElement("span");
  const label = document.createElement("span");
  label.className = "doc-tab-label";
  const close = iconElement("x", "doc-tab-close");
  close.title = "Close";
  element.append(icon, label, close);
  return {
    element,
    init(params) {
      const api: DockviewPanelApi = params.api;
      const docId = (params.params as { docId: number }).docId;
      // Titles end with " ●" when dirty: show a dot in place of the close icon.
      const setTitle = (title: string) => {
        const dirty = title.endsWith(" ●");
        const name = dirty ? title.slice(0, -2) : title;
        label.textContent = name;
        element.classList.toggle("dirty", dirty);
        const next = iconEl(name.replace(/ \(deleted\)$/, ""));
        icon.replaceWith(next);
        icon = next;
      };
      setTitle(api.title ?? "");
      api.onDidTitleChange((e) => setTitle(e.title));
      const tryClose = async () => {
        const doc = checkDirty ? docs.get(docId) : undefined;
        if (doc?.dirty) {
          const discard = await ask(`${doc.name} has unsaved changes. Close and discard them?`, {
            title: "Forge",
            kind: "warning",
          });
          if (!discard) return;
        }
        api.close();
      };
      close.onclick = (ev) => {
        ev.stopPropagation();
        void tryClose();
      };
      // Middle-click closes the tab (same unsaved-changes check).
      element.addEventListener("mousedown", (ev) => ev.button === 1 && ev.preventDefault()); // no autoscroll
      element.addEventListener("auxclick", (ev) => {
        if (ev.button !== 1) return;
        ev.preventDefault();
        ev.stopPropagation();
        void tryClose();
      });
    },
  };
}

function text(s: string) {
  const span = document.createElement("span");
  span.textContent = s;
  return span;
}
function button(label: string, onClick: () => unknown) {
  const b = document.createElement("button");
  b.textContent = label;
  b.onclick = () => void onClick();
  return b;
}

// ---------------------------------------------------------------- public

const editorCreatedHooks = new Set<(e: monaco.editor.IStandaloneCodeEditor) => void>();
/** Register per-editor commands/keybindings (see commands.ts). */
export const onEditorCreated = (f: (e: monaco.editor.IStandaloneCodeEditor) => void) => editorCreatedHooks.add(f);

/** The editor that last had focus (for toolbar/global commands). */
export function activeEditor(): monaco.editor.IStandaloneCodeEditor | undefined {
  const p = activeInfo()?.path;
  const d = p ? documentsTestApi.find(p) : undefined;
  return d ? [...d.editors][0] : undefined;
}

/** Selected text in the active editor (single line), to prefill searches. */
export function activeSelectionText(): string {
  const ed = activeEditor();
  const sel = ed?.getSelection();
  const text = sel && !sel.isEmpty() ? ed!.getModel()!.getValueInRange(sel) : "";
  return text.includes("\n") ? "" : text;
}

/** The document (path + model) a Monaco model belongs to, if any. */
export const docOfModel = (m: monaco.editor.ITextModel) => {
  const d = byModel(m);
  return d && { path: d.path, model: d.model };
};

/** The model of an open document, looked up by any spelling of its path. */
export const modelOfPath = (path: string) => {
  const id = byPath.get(path) ?? byPath.get(normPath(path));
  return id === undefined ? undefined : docs.get(id)?.model;
};

/** Paths of all open documents. */
export const openPaths = () => [...docs.values()].map((d) => d.path);

/** Replace a document's whole text as one undoable edit (Replace in Files). */
export async function replaceDocumentText(path: string, text: string) {
  const d = await ensureDoc(path);
  d.model.pushEditOperations([], [{ range: d.model.getFullModelRange(), text }], () => null);
  d.model.pushStackElement();
}

/** Close every document and diff tab (workspace switch). Asks once if any
 * buffer is dirty; returns false if the user keeps them. */
export async function closeAllDocuments(): Promise<boolean> {
  const dirty = [...docs.values()].filter((d) => d.dirty);
  if (dirty.length) {
    const names = dirty.map((d) => d.name).join(", ");
    const discard = await ask(`Unsaved changes in ${names}. Close and discard them?`, { title: "Forge", kind: "warning" });
    if (!discard) return false;
  }
  for (const p of [...dock.panels]) if (/^(doc|diff):/.test(p.id)) p.api.close();
  return true;
}

export const documentComponents = { document: documentPanel, diff: diffPanel };
export const documentTabs = { document: () => documentTab(), diff: () => documentTab(false) };

export function initDocuments(api: DockviewApi) {
  dock = api;
  void listen<ExternalChange>("doc-external", (e) => onExternal(e.payload));
  api.onDidRemovePanel((panel) => {
    const m = /^doc:(\d+)$/.exec(panel.id);
    if (!m) return;
    const doc = docs.get(Number(m[1]));
    if (!doc) return;
    // A move between groups may surface as remove + add of the same panel id:
    // only close the document if the panel is still gone after the operation.
    setTimeout(() => {
      if (dock.getPanel(panel.id) || docs.get(doc.id) !== doc) return;
      docs.delete(doc.id);
      for (const [k, v] of byPath) if (v === doc.id) byPath.delete(k);
      void ipc.docClose(doc.id);
      doc.model.dispose();
    }, 0);
  });
}

/** Hooks for the end-to-end smoke test (ui/tests/smoke.mjs). Same powers as the page. */
export const documentsTestApi = {
  find(path: string) {
    const id = byPath.get(path);
    return id === undefined ? undefined : docs.get(id);
  },
  state(path: string) {
    const d = this.find(path);
    return d && { text: d.model.getValue(), dirty: d.dirty, conflict: d.conflict, deleted: d.deleted };
  },
  /** Simulates typing: goes through the normal user-edit path. */
  type(path: string, text: string) {
    const d = this.find(path)!;
    const end = d.model.getFullModelRange().getEndPosition();
    d.model.pushEditOperations([], [{ range: monaco.Range.fromPositions(end), text }], () => null);
  },
  save: (path: string) => saveDocument(documentsTestApi.find(path)!),
  keepLocal: (path: string) => keepLocal(documentsTestApi.find(path)!),
  reload: (path: string) => reloadFromDisk(documentsTestApi.find(path)!),
  /** Put the cursor somewhere and optionally run an editor action. */
  at: (path: string, line: number, column: number, action?: string) => {
    const d = documentsTestApi.find(path);
    const ed = d && [...d.editors][0];
    if (!ed) return false;
    ed.setPosition({ lineNumber: line, column });
    ed.revealPositionInCenter({ lineNumber: line, column });
    ed.focus();
    if (action) ed.trigger("test", action, {});
    return true;
  },
  uri: (path: string) => documentsTestApi.find(path)?.uri,
  markers: (path: string) =>
    monaco.editor.getModelMarkers({ owner: "msbuild", resource: documentsTestApi.find(path)!.model.uri }).length,
};

/** 1-based line/column, as MSBuild reports them. */
export interface Reveal {
  line: number;
  column: number;
}

function reveal(doc: OpenDoc, at?: Reveal) {
  if (!at) return;
  // The panel's editor may be created on the next tick.
  setTimeout(() => {
    const ed = [...doc.editors][0];
    if (!ed) return;
    const pos = { lineNumber: Math.max(1, at.line), column: Math.max(1, at.column) };
    ed.setPosition(pos);
    ed.revealPositionInCenter(pos);
    ed.focus();
  }, 0);
}

const normPath = (p: string) => p.replace(/\\/g, "/").toLowerCase();

export interface MarkerItem {
  line: number;
  column: number;
  endLine: number;
  endColumn: number;
  message: string;
  severity: "error" | "warning" | "info";
  code: string | null;
}
let lastMarkers = new Map<string, MarkerItem[]>();

/** Show build diagnostics as editor markers (squiggles) in open documents;
 * documents opened later pick up the same markers. */
export function setBuildMarkers(byFile: Map<string, MarkerItem[]>) {
  lastMarkers = new Map([...byFile].map(([k, v]) => [normPath(k), v]));
  for (const doc of docs.values()) applyMarkers(doc);
}

function applyMarkers(doc: OpenDoc) {
  {
    const items = lastMarkers.get(normPath(doc.path)) ?? [];
    monaco.editor.setModelMarkers(
      doc.model,
      "msbuild",
      items.map((d) => ({
        startLineNumber: Math.max(1, d.line),
        startColumn: Math.max(1, d.column),
        endLineNumber: Math.max(1, d.endLine || d.line),
        endColumn: Math.max(1, d.endColumn > d.column ? d.endColumn : d.column + 1),
        message: d.code ? `${d.code}: ${d.message}` : d.message,
        severity:
          d.severity === "error"
            ? monaco.MarkerSeverity.Error
            : d.severity === "warning"
              ? monaco.MarkerSeverity.Warning
              : monaco.MarkerSeverity.Info,
      })),
    );
  }
}

/** Open a document in the core and create its Monaco model (keyed by the
 * file URI, so cross-file navigation and rename can resolve it) without
 * necessarily showing a panel. */
export async function ensureDoc(path: string): Promise<OpenDoc> {
  const known = byPath.get(path) ?? byPath.get(normPath(path));
  if (known !== undefined && docs.has(known)) return docs.get(known)!;
  const d = await ipc.docOpen(path);
  const existing = docs.get(d.id);
  if (existing) return existing;
  const uri = monaco.Uri.file(d.path);
  const model = monaco.editor.getModel(uri) ?? monaco.editor.createModel(d.text, d.languageId, uri);
  model.setEOL(monaco.editor.EndOfLineSequence.LF);
  const doc: OpenDoc = {
    id: d.id,
    path: d.path,
    uri: d.uri,
    name: baseName(d.path),
    model,
    dirty: d.dirty,
    deleted: d.deleted,
    conflict: false,
    queue: Promise.resolve(),
    suppress: false,
    refresh: new Set(),
    editors: new Set(),
    encoding: d.encoding,
    lineEnding: d.lineEnding,
  };
  model.onDidChangeContent((e) => onUserEdit(doc, e));
  docs.set(d.id, doc);
  byPath.set(path, d.id);
  byPath.set(d.path, d.id);
  byPath.set(normPath(d.path), d.id);
  applyMarkers(doc);
  changeListeners.forEach((f) => f(doc.model));
  return doc;
}

// ----------------------------------------------- hooks for language features

const changeListeners = new Set<(model: monaco.editor.ITextModel) => void>();
/** Called after any document's content changes (user or disk) or opens. */
export const onDocumentChanged = (f: (model: monaco.editor.ITextModel) => void) => changeListeners.add(f);

const byModel = (m: monaco.editor.ITextModel) => [...docs.values()].find((d) => d.model === m);
/** LSP `file:` URI for a model (as the core reported it), if it's a document. */
export const lspUriOf = (m: monaco.editor.ITextModel) => byModel(m)?.uri;
/** Resolves once all of the model's pending edits have reached the core (and
 * therefore the language server), so requests see the current text. */
export const flushModel = (m: monaco.editor.ITextModel) => byModel(m)?.queue ?? Promise.resolve();

export async function openDocument(path: string, at?: Reveal): Promise<void> {
  const existing = byPath.get(path) ?? byPath.get(path.replace(/\//g, "\\")) ?? byPath.get(normPath(path));
  if (existing !== undefined && dock.getPanel(panelId(existing))) {
    dock.getPanel(panelId(existing))!.api.setActive();
    reveal(docs.get(existing)!, at);
    return;
  }
  const doc = await ensureDoc(path);
  // Open in the editor area: next to other documents or the start page, or to
  // the right of the Solution Explorer if the editor area is empty.
  dock.addPanel({
    id: panelId(doc.id),
    component: "document",
    tabComponent: "document",
    title: doc.name,
    params: { docId: doc.id },
    position: editorPosition(),
  });
  reveal(doc, at);
}
