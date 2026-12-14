// CodeLens for C# (VS-style): "N references" above types and members, and
// "Run" above tests / "Run All" above test classes that the Tests panel knows.
//
// Reference counts are computed client-side from documentSymbol + references:
// the standalone Roslyn server does not provide `textDocument/codeLens`. Counts
// are resolved lazily (Monaco only resolves lenses that are on screen), one at a
// time, and cached per document version, so typing does not flood the server.
import { createEffect, createRoot } from "solid-js";
import { monaco } from "./monaco";
import { flushModel, lspUriOf, activeEditor, onEditorCreated } from "./documents";
import { lspRequest, lspStatus } from "./lsp";
import { registerShortcut, toast } from "./commands";
import { lensOutcome, lensOutcomeOf, runClass, runClasses, runSingle, testStateVersion, testsBusy, testsInFile } from "./testui";
import { codeLensSymbols, enclosingSymbols, type Sym } from "./codelensutil";

type Json = any;

const symbolCache = new Map<string, { version: number; symbols: Sym[] }>();

async function symbolsOf(model: monaco.editor.ITextModel): Promise<Sym[]> {
  const key = model.uri.toString();
  const hit = symbolCache.get(key);
  if (hit && hit.version === model.getVersionId()) return hit.symbols;
  const uri = lspUriOf(model);
  if (!uri) return [];
  await flushModel(model);
  const version = model.getVersionId();
  const raw: Json[] | null = await lspRequest("textDocument/documentSymbol", { textDocument: { uri } }, 8000);
  if (!raw) return [];
  const symbols = raw.map(toSym);
  symbolCache.set(key, { version, symbols });
  return symbols;
}

function toSym(s: Json): Sym {
  const r = s.range ?? s.location?.range;
  const sel = s.selectionRange ?? r;
  return {
    name: String(s.name),
    kind: s.kind,
    startLine: r.start.line + 1,
    endLine: r.end.line + 1,
    selLine: sel.start.line + 1,
    selColumn: sel.start.character + 1,
    children: (s.children ?? []).map(toSym),
  };
}

// ----------------------------------------------------------------- commands

const CMD_REFS = "forge.codelens.references";
const CMD_RUN = "forge.codelens.runTest";
const CMD_RUN_CLASS = "forge.codelens.runClass";

monaco.editor.registerCommand(CMD_REFS, (_acc, uri: string, line: number, column: number) => {
  const ed = monaco.editor.getEditors().find((e) => e.getModel()?.uri.toString() === uri);
  if (!ed) return;
  ed.focus();
  ed.setPosition({ lineNumber: line, column });
  void ed.getAction("editor.action.referenceSearch.trigger")?.run();
});
monaco.editor.registerCommand(CMD_RUN, (_acc, path: string, fqn: string) => {
  const t = testsInFile(path);
  if (t && !testsBusy()) void runSingle(t.project, fqn);
});
monaco.editor.registerCommand(CMD_RUN_CLASS, (_acc, path: string, cls: string) => {
  const t = testsInFile(path);
  if (t && !testsBusy()) void runClass(t.project, cls);
});

// -------------------------------------------------------------- the provider

const GLYPH = { passed: "✔ ", failed: "✖ ", skipped: "○ ", queued: "◌ ", none: "" } as const;

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** Serialises reference lookups so a screenful of lenses does not hit the server at once. */
let chain: Promise<unknown> = Promise.resolve();
const queued = <T>(f: () => Promise<T>): Promise<T> => {
  const next = chain.then(f, f);
  chain = next.catch(() => {});
  return next;
};
const refCounts = new Map<string, { version: number; count: number }>();

interface Lens extends monaco.languages.CodeLens {
  ref?: { key: string; uri: string; version: number; line: number; column: number };
}

const changed = new monaco.Emitter<any>();

function register() {
  const provider: monaco.languages.CodeLensProvider = {
    onDidChange: changed.event,
    async provideCodeLenses(model, token) {
      // Monaco asks again after every edit and cancels the previous request:
      // wait out typing bursts before touching the server.
      await sleep(500);
      if (token.isCancellationRequested || model.isDisposed()) return { lenses: [], dispose() {} };
      const syms = await symbolsOf(model);
      if (token.isCancellationRequested || !syms.length) return { lenses: [], dispose() {} };
      const uri = model.uri.toString();
      const version = model.getVersionId();
      const tests = testsInFile(model.uri.fsPath);
      const lenses: Lens[] = [];
      const at = (line: number) => ({ startLineNumber: line, startColumn: 1, endLineNumber: line, endColumn: 1 });
      for (const s of codeLensSymbols(syms)) {
        const key = `${uri}|${s.path}`;
        lenses.push({ range: at(s.sym.selLine), ref: { key, uri, version, line: s.sym.selLine, column: s.sym.selColumn } });
      }
      if (tests) {
        for (const l of testLensTargets(syms, tests.cases)) {
          const o = l.class ? lensOutcomeOf(l.fqns) : lensOutcome(l.fqns[0]);
          lenses.push({
            range: at(l.line),
            command: {
              id: l.class ? CMD_RUN_CLASS : CMD_RUN,
              title: `${GLYPH[o]}${l.class ? "Run All" : "Run"}`,
              tooltip: o === "queued" ? "Running" : l.class ? "Run all tests in this class" : "Run this test",
              arguments: [model.uri.fsPath, l.class ?? l.fqns[0]],
            },
          });
        }
      }
      return { lenses, dispose() {} };
    },
    async resolveCodeLens(model, lens: Lens, token) {
      const r = lens.ref;
      if (!r) return lens;
      const cached = refCounts.get(r.key);
      let count = cached && cached.version === r.version ? cached.count : undefined;
      if (count === undefined) {
        const found = await queued(async () => {
          if (token.isCancellationRequested) return null;
          const res: Json[] | null = await lspRequest(
            "textDocument/references",
            {
              textDocument: { uri: lspUriOf(model) },
              position: { line: r.line - 1, character: r.column - 1 },
              context: { includeDeclaration: false },
            },
            15000,
          );
          return res ? res.length : null;
        });
        if (found === null) return lens;
        count = found;
        refCounts.set(r.key, { version: r.version, count });
      }
      lens.command = {
        id: CMD_REFS,
        title: count === 1 ? "1 reference" : `${count} references`,
        arguments: [r.uri, r.line, r.column],
      };
      return lens;
    },
  };
  monaco.languages.registerCodeLensProvider("csharp", provider);
}

interface TestTarget {
  line: number;
  /** Fully qualified names covered by this lens. */
  fqns: string[];
  /** Set for class lenses: the class name used for the run filter. */
  class?: string;
}

/** Where to put test lenses: one per test method, one per class that contains tests. */
function testLensTargets(syms: Sym[], cases: { fullyQualifiedName: string; className: string; method: string; line: number }[]): TestTarget[] {
  const out: TestTarget[] = [];
  const walk = (list: Sym[]) => {
    for (const s of list) {
      if (s.kind === 5 || s.kind === 23) {
        const mine = cases.filter((c) => c.line >= s.startLine && c.line <= s.endLine && lastSegment(c.className) === s.name);
        if (mine.length) out.push({ line: s.selLine, fqns: mine.map((c) => c.fullyQualifiedName), class: mine[0].className });
      } else if (s.kind === 6) {
        const c = cases.find((c) => c.line === s.selLine);
        if (c) out.push({ line: s.selLine, fqns: [c.fullyQualifiedName] });
      }
      walk(s.children);
    }
  };
  walk(syms);
  return out;
}
const lastSegment = (cls: string) => cls.split(/[.+]/).pop() ?? cls;

// ------------------------------------------------------------- run at caret

/** Ctrl+R, T: run the test the caret is in, else its class, else every test in the file. */
export async function runTestsAtCaret() {
  const ed = activeEditor();
  const model = ed?.getModel();
  if (!ed || !model) return toast("Open a test file to run tests");
  const tests = testsInFile(model.uri.fsPath);
  if (!tests) return toast("No tests found in this file");
  if (testsBusy()) return toast("Tests are already running");
  const caret = ed.getPosition()?.lineNumber ?? 1;
  const syms = await symbolsOf(model);
  const chain = enclosingSymbols(syms, caret);
  const method = chain.find((s) => s.kind === 6);
  const mc = method && tests.cases.find((c) => c.line === method.selLine);
  if (mc) return void runSingle(tests.project, mc.fullyQualifiedName);
  const cls = [...chain].reverse().find((s) => (s.kind === 5 || s.kind === 23) && tests.cases.some((c) => lastSegment(c.className) === s.name));
  const cc = cls && tests.cases.find((c) => lastSegment(c.className) === cls.name && c.line >= cls.startLine && c.line <= cls.endLine);
  if (cc) return void runClass(tests.project, cc.className);
  void runClasses(tests.project, [...new Set(tests.cases.map((c) => c.className))]);
}

// ---------------------------------------------------------------------- init

export function initCodeLens() {
  register();
  registerShortcut({ keys: "Ctrl+R, T", title: "Run Tests (at caret)", category: "Forge" });
  // Context menu entry for C# files.
  const hook = (ed: monaco.editor.IStandaloneCodeEditor) => {
    ed.addAction({
      id: "forge.runTestsAtCaret",
      label: "Run Tests",
      contextMenuGroupId: "navigation",
      contextMenuOrder: 5,
      precondition: "editorLangId == csharp",
      run: () => void runTestsAtCaret(),
    });
  };
  onEditorCreated(hook);
  // Refresh lenses when test results or the language server state change (debounced).
  let t: number | undefined;
  createRoot(() => {
    createEffect(() => {
      testStateVersion();
      lspStatus();
      window.clearTimeout(t);
      t = window.setTimeout(() => changed.fire(null), 300);
    });
  });
}
