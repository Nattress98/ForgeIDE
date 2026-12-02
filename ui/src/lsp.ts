// Monaco language features over LSP (SLICE-05). Providers are thin: they turn
// Monaco positions into standard LSP requests (sent via the Rust core, which
// owns the documents and the server process) and convert the replies back.
// Nothing here is C#-specific except the language ids registered at the end.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { createSignal } from "solid-js";
import { monaco } from "./monaco";
import { setEditorDiagnostics, type Diagnostic } from "./buildui";
import { ensureDoc, flushModel, lspUriOf, onDocumentChanged, openDocument } from "./documents";

type Json = any; // LSP payloads (see the LSP 3.17 spec)

export interface LspStatus {
  state: "off" | "needsConsent" | "installing" | "restoring" | "starting" | "loading" | "ready" | "error";
  message: string;
  legend: { tokenTypes: string[]; tokenModifiers: string[] } | null;
  server: string;
  version: string;
}
export const [lspStatus, setLspStatus] = createSignal<LspStatus>({
  state: "off",
  message: "",
  legend: null,
  server: "",
  version: "",
});

/** Roslyn languages. */
const LANGS = ["csharp", "vb"];
/** Languages served by the TypeScript language server (SLICE-15). */
export const TS_LANGS = ["typescript", "javascript", "typescriptreact", "javascriptreact"];
const isTsLang = (id: string) => TS_LANGS.includes(id);
const isTsUri = (uri?: string) => !!uri && /\.(?:[cm]?[jt]s|[jt]sx)$/i.test(uri);
const ready = () => lspStatus().state === "ready";

// Status of the TypeScript language server (separate from Roslyn's).
export const [tsStatus, setTsStatus] = createSignal<LspStatus>({ state: "off", message: "", legend: null, server: "", version: "" });
const tsReady = () => tsStatus().state === "ready";
export const tsConsent = (accept: boolean) => invoke("ts_consent", { accept });

async function request<T = Json>(method: string, params: Json, timeoutMs = 5000, fileUri?: string): Promise<T | null> {
  const uri: string | undefined = fileUri ?? params?.textDocument?.uri;
  if (!(isTsUri(uri) ? tsReady() : ready())) return null;
  try {
    return await invoke<T>("lsp_request", { method, params, timeoutMs, file: uri ?? null });
  } catch (e) {
    console.warn(`${method} failed: ${e}`);
    return null;
  }
}

// --------------------------------------------------------------- conversions

const pos = (p: monaco.IPosition) => ({ line: p.lineNumber - 1, character: p.column - 1 });
const range = (r: Json): monaco.IRange => ({
  startLineNumber: r.start.line + 1,
  startColumn: r.start.character + 1,
  endLineNumber: r.end.line + 1,
  endColumn: r.end.character + 1,
});
const toLspRange = (r: monaco.IRange) => ({
  start: { line: r.startLineNumber - 1, character: r.startColumn - 1 },
  end: { line: r.endLineNumber - 1, character: r.endColumn - 1 },
});

/** `file:` URI from the server -> local path. */
function uriToPath(uri: string): string | null {
  if (!uri.startsWith("file:")) return null;
  let p = decodeURIComponent(uri.replace(/^file:\/\//, ""));
  if (/^\/[A-Za-z]:/.test(p)) p = p.slice(1).replace(/\//g, "\\"); // Windows drive
  return p;
}

/** Monaco URI of the model for a server URI, creating the model (but no
 * panel) when the file isn't open yet so Monaco can resolve it. */
async function modelUri(uri: string): Promise<monaco.Uri | null> {
  const path = uriToPath(uri);
  if (!path) return null;
  const doc = await ensureDoc(path).catch(() => null);
  return doc?.model.uri ?? null;
}

async function textDocument(model: monaco.editor.ITextModel) {
  await flushModel(model);
  const uri = lspUriOf(model);
  return uri ? { uri } : null;
}

async function locations(result: Json): Promise<monaco.languages.Location[]> {
  if (!result) return [];
  const list: Json[] = Array.isArray(result) ? result : [result];
  const out: monaco.languages.Location[] = [];
  for (const l of list) {
    const uri = l.targetUri ?? l.uri;
    const r = l.targetSelectionRange ?? l.range;
    const mu = await modelUri(uri);
    if (mu && r) out.push({ uri: mu, range: range(r) });
  }
  return out;
}

async function workspaceEdit(edit: Json): Promise<monaco.languages.WorkspaceEdit> {
  const edits: monaco.languages.IWorkspaceTextEdit[] = [];
  const add = async (uri: string, textEdits: Json[]) => {
    const mu = await modelUri(uri);
    if (!mu) return;
    for (const e of textEdits) {
      edits.push({ resource: mu, textEdit: { range: range(e.range), text: e.newText }, versionId: undefined });
    }
  };
  if (edit?.changes) for (const [uri, list] of Object.entries(edit.changes)) await add(uri, list as Json[]);
  if (edit?.documentChanges) for (const dc of edit.documentChanges) if (dc.textDocument) await add(dc.textDocument.uri, dc.edits);
  return { edits };
}

function markdown(contents: Json): monaco.IMarkdownString[] {
  const one = (c: Json): monaco.IMarkdownString =>
    typeof c === "string"
      ? { value: c }
      : c.kind !== undefined
        ? { value: c.kind === "plaintext" ? escapeMd(c.value) : c.value }
        : { value: "```" + (c.language ?? "") + "\n" + c.value + "\n```" };
  return (Array.isArray(contents) ? contents : [contents]).map(one);
}
const escapeMd = (s: string) => s.replace(/[\\`*_{}[\]()#+\-.!|<>]/g, "\\$&");

const K = monaco.languages.CompletionItemKind;
// LSP CompletionItemKind (1-based) -> Monaco.
const COMPLETION_KIND = [
  K.Text, K.Text, K.Method, K.Function, K.Constructor, K.Field, K.Variable, K.Class, K.Interface, K.Module,
  K.Property, K.Unit, K.Value, K.Enum, K.Keyword, K.Snippet, K.Color, K.File, K.Reference, K.Folder,
  K.EnumMember, K.Constant, K.Struct, K.Event, K.Operator, K.TypeParameter,
];

interface ForgeItem extends monaco.languages.CompletionItem {
  lspItem: Json;
  fileUri?: string;
}

function completionItem(it: Json, fallback: monaco.IRange): ForgeItem {
  const te = it.textEdit;
  const r = te ? (te.range ? range(te.range) : { insert: range(te.insert), replace: range(te.replace) }) : fallback;
  return {
    label: it.labelDetails ? { label: it.label, detail: it.labelDetails.detail, description: it.labelDetails.description } : it.label,
    kind: COMPLETION_KIND[it.kind ?? 1] ?? K.Text,
    detail: it.detail,
    documentation: it.documentation ? markdown(it.documentation)[0] : undefined,
    sortText: it.sortText,
    filterText: it.filterText,
    preselect: it.preselect,
    insertText: te?.newText ?? it.insertText ?? it.label,
    insertTextRules: it.insertTextFormat === 2 ? monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet : undefined,
    range: r as monaco.IRange,
    commitCharacters: it.commitCharacters,
    additionalTextEdits: it.additionalTextEdits?.map((e: Json) => ({ range: range(e.range), text: e.newText })),
    tags: it.deprecated || it.tags?.includes(1) ? [monaco.languages.CompletionItemTag.Deprecated] : undefined,
    lspItem: it,
  };
}

// ---------------------------------------------------------------- providers

function register(langs: string[]) {
  for (const lang of langs) {
    monaco.languages.registerCompletionItemProvider(lang, {
      triggerCharacters: [".", "<", "(", "[", '"', "/", "#", " ", ":", "@"],
      async provideCompletionItems(model, position, context) {
        const td = await textDocument(model);
        if (!td) return null;
        const res = await request("textDocument/completion", {
          textDocument: td,
          position: pos(position),
          context: { triggerKind: context.triggerKind + 1, triggerCharacter: context.triggerCharacter },
        });
        if (!res) return null;
        const word = model.getWordUntilPosition(position);
        const fallback = new monaco.Range(position.lineNumber, word.startColumn, position.lineNumber, position.column);
        const items: Json[] = Array.isArray(res) ? res : res.items ?? [];
        // LSP 3.17 itemDefaults: shared fields sent once on the list. They must
        // be merged into each item, notably `data`, which completionItem/resolve
        // needs (Roslyn crashes resolving an item without it).
        const defs: Json = Array.isArray(res) ? null : res.itemDefaults;
        const merged = defs
          ? items.map((i) => {
              const m = { ...i };
              if (m.data === undefined && defs.data !== undefined) m.data = defs.data;
              if (m.commitCharacters === undefined && defs.commitCharacters) m.commitCharacters = defs.commitCharacters;
              if (m.insertTextFormat === undefined && defs.insertTextFormat !== undefined) m.insertTextFormat = defs.insertTextFormat;
              if (m.insertTextMode === undefined && defs.insertTextMode !== undefined) m.insertTextMode = defs.insertTextMode;
              if (!m.textEdit && defs.editRange) {
                const text = m.textEditText ?? m.insertText ?? m.label;
                m.textEdit = defs.editRange.insert
                  ? { newText: text, insert: defs.editRange.insert, replace: defs.editRange.replace }
                  : { newText: text, range: defs.editRange };
              }
              return m;
            })
          : items;
        return {
          suggestions: merged.map((i) => ({ ...completionItem(i, fallback), fileUri: td.uri })),
          incomplete: !!res.isIncomplete,
        };
      },
      async resolveCompletionItem(item) {
        const it = item as ForgeItem;
        // Servers need the item's `data` to resolve it; never send one without.
        if (it.lspItem?.data === undefined) return item;
        const r = await request("completionItem/resolve", it.lspItem, 3000, it.fileUri);
        if (!r) return item;
        // Roslyn adds `using` directives (tsserver: import statements) through
        // additionalTextEdits here.
        return { ...completionItem(r, it.range as monaco.IRange), range: it.range, fileUri: it.fileUri };
      },
    });

    monaco.languages.registerHoverProvider(lang, {
      async provideHover(model, position) {
        const td = await textDocument(model);
        if (!td) return null;
        const h = await request("textDocument/hover", { textDocument: td, position: pos(position) });
        if (!h?.contents) return null;
        return { contents: markdown(h.contents), range: h.range ? range(h.range) : undefined };
      },
    });

    monaco.languages.registerSignatureHelpProvider(lang, {
      signatureHelpTriggerCharacters: ["(", ","],
      signatureHelpRetriggerCharacters: [")"],
      async provideSignatureHelp(model, position) {
        const td = await textDocument(model);
        if (!td) return null;
        const s = await request("textDocument/signatureHelp", { textDocument: td, position: pos(position) });
        if (!s?.signatures?.length) return null;
        return {
          value: {
            activeSignature: s.activeSignature ?? 0,
            activeParameter: s.activeParameter ?? 0,
            signatures: s.signatures.map((sig: Json) => ({
              label: sig.label,
              documentation: sig.documentation ? markdown(sig.documentation)[0] : undefined,
              parameters: (sig.parameters ?? []).map((p: Json) => ({
                label: p.label,
                documentation: p.documentation ? markdown(p.documentation)[0] : undefined,
              })),
            })),
          },
          dispose() {},
        };
      },
    });

    const navigation = (method: string) => async (model: monaco.editor.ITextModel, position: monaco.Position) => {
      const td = await textDocument(model);
      if (!td) return null;
      return locations(await request(method, { textDocument: td, position: pos(position) }));
    };
    monaco.languages.registerDefinitionProvider(lang, { provideDefinition: navigation("textDocument/definition") });
    monaco.languages.registerTypeDefinitionProvider(lang, { provideTypeDefinition: navigation("textDocument/typeDefinition") });
    monaco.languages.registerImplementationProvider(lang, { provideImplementation: navigation("textDocument/implementation") });
    monaco.languages.registerReferenceProvider(lang, {
      async provideReferences(model, position) {
        const td = await textDocument(model);
        if (!td) return null;
        return locations(
          await request("textDocument/references", { textDocument: td, position: pos(position), context: { includeDeclaration: true } }, 15000),
        );
      },
    });

    monaco.languages.registerDocumentHighlightProvider(lang, {
      async provideDocumentHighlights(model, position) {
        const td = await textDocument(model);
        if (!td) return null;
        const hs: Json[] | null = await request("textDocument/documentHighlight", { textDocument: td, position: pos(position) }, 2000);
        return hs?.map((h) => ({ range: range(h.range), kind: (h.kind ?? 1) - 1 })) ?? null;
      },
    });

    monaco.languages.registerRenameProvider(lang, {
      async provideRenameEdits(model, position, newName) {
        const td = await textDocument(model);
        if (!td) return null;
        const e = await request("textDocument/rename", { textDocument: td, position: pos(position), newName }, 20000);
        return e ? workspaceEdit(e) : null;
      },
      async resolveRenameLocation(model, position) {
        const td = await textDocument(model);
        const word = model.getWordAtPosition(position);
        if (!td || !word) return { rejectReason: "Nothing to rename here.", range: new monaco.Range(1, 1, 1, 1), text: "" };
        const r = await request("textDocument/prepareRename", { textDocument: td, position: pos(position) }, 3000);
        if (r === null || r === undefined) return { rejectReason: "This element can't be renamed.", range: new monaco.Range(1, 1, 1, 1), text: "" };
        const rr = r.range ?? (r.start ? r : null);
        const at = rr ? range(rr) : new monaco.Range(position.lineNumber, word.startColumn, position.lineNumber, word.endColumn);
        return { range: at, text: r.placeholder ?? model.getValueInRange(at) };
      },
    });

    monaco.languages.registerCodeActionProvider(lang, {
      async provideCodeActions(model, r, context) {
        const td = await textDocument(model);
        if (!td) return { actions: [], dispose() {} };
        // Markers in range (Roslyn's and build ones; the server ignores codes it
        // doesn't recognise).
        const diagnostics = context.markers.map((m) => ({
            range: toLspRange(m),
            message: m.message,
            severity: m.severity === monaco.MarkerSeverity.Error ? 1 : m.severity === monaco.MarkerSeverity.Warning ? 2 : 3,
            code: typeof m.code === "string" ? m.code : m.code?.value,
            source: m.source,
          }));
        const res: Json[] | null = await request("textDocument/codeAction", { textDocument: td, range: toLspRange(r), context: { diagnostics } }, 5000);
        const actions: (monaco.languages.CodeAction & { lsp?: Json; fileUri?: string })[] = [];
        for (const a of res ?? []) {
          if (!a.title || (a.command && !a.edit && !a.data)) continue; // client-side commands unsupported
          actions.push({
            title: a.title,
            kind: a.kind,
            isPreferred: a.isPreferred,
            diagnostics: [],
            edit: a.edit ? await workspaceEdit(a.edit) : undefined,
            lsp: a,
            fileUri: td.uri,
          });
        }
        return { actions, dispose() {} };
      },
      async resolveCodeAction(action) {
        const a = action as monaco.languages.CodeAction & { lsp?: Json; fileUri?: string };
        if (a.edit || !a.lsp) return action;
        const r = await request("codeAction/resolve", a.lsp, 15000, a.fileUri);
        if (r?.edit) a.edit = await workspaceEdit(r.edit);
        return a;
      },
    });

    monaco.languages.registerDocumentFormattingEditProvider(lang, {
      async provideDocumentFormattingEdits(model, options) {
        const td = await textDocument(model);
        if (!td) return null;
        const es: Json[] | null = await request("textDocument/formatting", { textDocument: td, options: { tabSize: options.tabSize, insertSpaces: options.insertSpaces } });
        return es?.map((e) => ({ range: range(e.range), text: e.newText })) ?? null;
      },
    });
    monaco.languages.registerDocumentRangeFormattingEditProvider(lang, {
      async provideDocumentRangeFormattingEdits(model, r, options) {
        const td = await textDocument(model);
        if (!td) return null;
        const es: Json[] | null = await request("textDocument/rangeFormatting", { textDocument: td, range: toLspRange(r), options: { tabSize: options.tabSize, insertSpaces: options.insertSpaces } });
        return es?.map((e) => ({ range: range(e.range), text: e.newText })) ?? null;
      },
    });
    monaco.languages.registerOnTypeFormattingEditProvider(lang, {
      autoFormatTriggerCharacters: [";", "}", "\n"],
      async provideOnTypeFormattingEdits(model, position, ch, options) {
        const td = await textDocument(model);
        if (!td) return null;
        const es: Json[] | null = await request("textDocument/onTypeFormatting", { textDocument: td, position: pos(position), ch, options: { tabSize: options.tabSize, insertSpaces: options.insertSpaces } }, 2000);
        return es?.map((e) => ({ range: range(e.range), text: e.newText })) ?? null;
      },
    });

    monaco.languages.registerDocumentSymbolProvider(lang, {
      async provideDocumentSymbols(model) {
        const td = await textDocument(model);
        if (!td) return null;
        const syms: Json[] | null = await request("textDocument/documentSymbol", { textDocument: td });
        const conv = (s: Json): monaco.languages.DocumentSymbol => ({
          name: s.name,
          detail: s.detail ?? "",
          kind: (s.kind ?? 1) - 1,
          tags: [],
          range: range(s.range ?? s.location.range),
          selectionRange: range(s.selectionRange ?? s.location.range),
          children: (s.children ?? []).map(conv),
        });
        return syms?.map(conv) ?? null;
      },
    });
  }
}

// ------------------------------------------------- semantic tokens (VS-like)

// Applied as model decorations with `sem-<type>` CSS classes (colours in
// theme.ts). Monaco 0.58's own semantic-token rendering resolved every token
// to the same style in our build (see TICKETS SLICE-05 notes), so Forge
// renders Roslyn's classification itself: identical data, full control, and
// testable in the DOM.

/** Counters for the e2e test (ui/tests/intellisense.mjs). */
export const lspDebug = { semanticRuns: 0, semanticTokens: -1, decorated: 0 };

let legend: { tokenTypes: string[]; tokenModifiers: string[] } | null = null;
/** Token types left to syntax colouring (it already handles them well). */
const SYNTAX_HANDLED = new Set(["keyword", "comment", "string", "number", "operator", "punctuation", "whitespace", "text", "modifier"]);
const semTimers = new Map<monaco.editor.ITextModel, number>();
const semDecorations = new Map<monaco.editor.ITextModel, string[]>();

function scheduleSemantic(model: monaco.editor.ITextModel, delay = 250) {
  if (!LANGS.includes(model.getLanguageId()) || !ready() || !legend) return;
  window.clearTimeout(semTimers.get(model));
  semTimers.set(model, window.setTimeout(() => void refreshSemantic(model), delay));
}

async function refreshSemantic(model: monaco.editor.ITextModel) {
  if (!legend || model.isDisposed()) return;
  const td = await textDocument(model);
  if (!td) return;
  const version = model.getVersionId();
  const r = await request("textDocument/semanticTokens/full", { textDocument: td }, 8000);
  // Stale if the text changed meanwhile; that change scheduled a new refresh.
  if (!r?.data || model.isDisposed() || model.getVersionId() !== version) return;
  lspDebug.semanticRuns++;
  const data: number[] = r.data;
  lspDebug.semanticTokens = data.length / 5;
  const staticBit = 1 << Math.max(0, legend.tokenModifiers.indexOf("static"));
  const deprecatedIdx = legend.tokenModifiers.indexOf("deprecated");
  const decos: monaco.editor.IModelDeltaDecoration[] = [];
  let line = 0;
  let ch = 0;
  for (let i = 0; i + 4 < data.length; i += 5) {
    const dl = data[i];
    line += dl;
    ch = dl ? data[i + 1] : ch + data[i + 1];
    const type = legend.tokenTypes[data[i + 3]];
    if (!type || SYNTAX_HANDLED.has(type)) continue;
    const mods = data[i + 4];
    let cls = `sem sem-${type}`;
    if (legend.tokenModifiers.includes("static") && mods & staticBit) cls += " sem-static";
    if (deprecatedIdx >= 0 && mods & (1 << deprecatedIdx)) cls += " sem-deprecated";
    decos.push({
      range: new monaco.Range(line + 1, ch + 1, line + 1, ch + 1 + data[i + 2]),
      options: { inlineClassName: cls, stickiness: monaco.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges },
    });
  }
  semDecorations.set(model, model.deltaDecorations(semDecorations.get(model) ?? [], decos));
  lspDebug.decorated = decos.length;
}

// ---------------------------------------------------- diagnostics (pull model)

const timers = new Map<monaco.editor.ITextModel, number>();
function schedulePull(model: monaco.editor.ITextModel, delay = 400) {
  if (!LANGS.includes(model.getLanguageId()) || !ready()) return;
  window.clearTimeout(timers.get(model));
  timers.set(model, window.setTimeout(() => void pull(model), delay));
}

async function pull(model: monaco.editor.ITextModel) {
  if (model.isDisposed()) return;
  const td = await textDocument(model);
  if (!td) return;
  const r = await request("textDocument/diagnostic", { textDocument: td }, 15000);
  if (!r || r.kind !== "full" || model.isDisposed()) return;
  setMarkers(model, r.items ?? []);
}

function setMarkers(model: monaco.editor.ITextModel, items: Json[]) {
  const owner = isTsLang(model.getLanguageId()) ? "tsserver" : "roslyn";
  if (owner === "tsserver") reportTsProblems(model, items);
  monaco.editor.setModelMarkers(
    model,
    owner,
    items.map((d) => ({
      ...range(d.range),
      message: d.message,
      severity:
        d.severity === 1
          ? monaco.MarkerSeverity.Error
          : d.severity === 2
            ? monaco.MarkerSeverity.Warning
            : d.severity === 4
              ? monaco.MarkerSeverity.Hint
              : monaco.MarkerSeverity.Info,
      code: typeof d.code === "object" ? d.code?.value : d.code?.toString(),
      source: d.source,
      tags: d.tags?.map((t: number) => (t === 1 ? monaco.MarkerTag.Unnecessary : monaco.MarkerTag.Deprecated)),
    })),
  );
}

/** Mirror a TS file's diagnostics into the Problems panel. */
function reportTsProblems(model: monaco.editor.ITextModel, items: Json[]) {
  const file = model.uri.fsPath;
  const diags: Diagnostic[] = items.map((d) => ({
    file,
    range: [d.range.start.line + 1, d.range.start.character + 1, d.range.end.line + 1, d.range.end.character + 1],
    severity: d.severity === 1 ? "Error" : d.severity === 2 ? "Warning" : "Info",
    code: d.code === undefined ? null : String(typeof d.code === "object" ? d.code?.value : d.code),
    message: d.message,
    project: null,
  }));
  setEditorDiagnostics(file, diags);
}

// ----------------------------------------------------------------- startup

let registered = false;
export function initLsp() {
  // Ctrl+click / F12 into another file opens it in a tab.
  monaco.editor.registerEditorOpener({
    openCodeEditor(_source, resource, selectionOrPosition) {
      if (resource.scheme !== "file") return false;
      const sel = selectionOrPosition as Json;
      const line = sel?.startLineNumber ?? sel?.lineNumber ?? 1;
      const column = sel?.startColumn ?? sel?.column ?? 1;
      void openDocument(resource.fsPath, { line, column });
      return true;
    },
  });

  const apply = (s: LspStatus) => {
    const wasReady = ready();
    setLspStatus(s);
    if (s.state === "ready" && !wasReady) {
      if (!registered) {
        registered = true;
        register(LANGS);
      }
      legend = s.legend;
      for (const m of monaco.editor.getModels()) {
        schedulePull(m, 0);
        scheduleSemantic(m, 0);
      }
    }
  };
  // TypeScript / JavaScript server: providers are registered up front (they
  // answer null until the server for the file's root is ready).
  register(TS_LANGS);
  void listen<LspStatus>("ts-status", (e) => setTsStatus(e.payload));
  void invoke<LspStatus>("ts_status").then(setTsStatus);
  void listen<LspStatus>("lsp-status", (e) => apply(e.payload));
  void invoke<LspStatus>("lsp_status").then(apply);
  void listen<{ uri: string; diagnostics: Json[] }>("lsp-diagnostics", async (e) => {
    const mu = monaco.Uri.file(uriToPath(e.payload.uri) ?? "");
    const model = monaco.editor.getModel(mu);
    if (model) setMarkers(model, e.payload.diagnostics);
  });
  void listen<string>("lsp-refresh", (e) => {
    for (const m of monaco.editor.getModels()) {
      if (e.payload === "diagnostics") schedulePull(m, 0);
      else scheduleSemantic(m, 0);
    }
  });
  onDocumentChanged((m) => {
    schedulePull(m);
    scheduleSemantic(m);
  });
}

export const lspConsent = (accept: boolean) => invoke("lsp_consent", { accept });

// ------------------------------------------------- commands used by the shell

/** LSP request for other UI modules (null while the server isn't ready). */
export const lspRequest = request;

/** Visual Studio "Code Cleanup" (Ctrl+K, Ctrl+E): remove unnecessary usings
 * (Roslyn's organize-imports source action), then format the document.
 * Returns what was done, for the status line. */
export async function cleanupDocument(editor: monaco.editor.ICodeEditor): Promise<string> {
  const model = editor.getModel();
  if (!model) return "";
  const done: string[] = [];
  const lang = model.getLanguageId();
  if ((LANGS.includes(lang) && ready()) || (isTsLang(lang) && tsReady())) {
    const td = await textDocument(model);
    const full = model.getFullModelRange();
    const res: Json[] | null = td
      ? await request(
          "textDocument/codeAction",
          { textDocument: td, range: toLspRange(full), context: { diagnostics: [], only: ["source.organizeImports"], triggerKind: 1 } },
          10000,
        )
      : null;
    // tsserver's organizeImports also removes unused imports.
    let action = (res ?? []).find((a) => (a.kind ?? "").startsWith("source.organizeImports")) ?? (res ?? [])[0];
    if (action && !action.edit && action.data) action = (await request("codeAction/resolve", action, 10000)) ?? action;
    if (action?.edit) {
      const ws = await workspaceEdit(action.edit);
      const mine = ws.edits.filter(
        (e): e is monaco.languages.IWorkspaceTextEdit => "textEdit" in e && e.resource.toString() === model.uri.toString(),
      );
      if (mine.length) {
        editor.pushUndoStop();
        editor.executeEdits("forge.cleanup", mine.map((e) => ({ range: e.textEdit.range, text: e.textEdit.text })));
        done.push(isTsLang(lang) ? "imports organized" : "usings tidied");
      }
    }
  }
  const fmt = editor.getAction("editor.action.formatDocument");
  if (fmt) {
    await fmt.run();
    done.push("formatted");
  }
  editor.pushUndoStop();
  return done.join(", ");
}
