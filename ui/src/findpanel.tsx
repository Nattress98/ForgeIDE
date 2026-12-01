// Find and Replace in Files (Ctrl+Shift+F / Ctrl+Shift+H), Visual Studio style:
// scope (entire solution / current project / current document / all open
// documents), match case, whole word, regular expressions, file types.
import { invoke } from "@tauri-apps/api/core";
import { ask } from "@tauri-apps/plugin-dialog";
import { For, Show, createMemo, createSignal } from "solid-js";
import { activeInfo, activeSelectionText, openDocument, openPaths, replaceDocumentText } from "./documents";
import { iconFor } from "./icons";
import { Icon } from "./icon";
import { toast } from "./commands";

interface Match {
  path: string;
  line: number;
  start: number;
  end: number;
  preview: string;
  previewStart: number;
  previewEnd: number;
}
interface Result {
  matches: Match[];
  filesSearched: number;
  truncated: boolean;
}

const [query, setQuery] = createSignal("");
const [replacement, setReplacement] = createSignal("");
const [showReplace, setShowReplace] = createSignal(false);
const [matchCase, setMatchCase] = createSignal(false);
const [wholeWord, setWholeWord] = createSignal(false);
const [useRegex, setUseRegex] = createSignal(false);
const [scope, setScope] = createSignal("solution");
const [patterns, setPatterns] = createSignal("");
const [result, setResult] = createSignal<Result | null>(null);
const [error, setError] = createSignal("");
const [busy, setBusy] = createSignal(false);
const [collapsed, setCollapsed] = createSignal(new Set<string>());

let root: () => string | undefined = () => undefined;
let show: () => void = () => {};
let findInput: HTMLInputElement | undefined;

export function initFind(workspaceRoot: () => string | undefined, showPanel: () => void) {
  root = workspaceRoot;
  show = showPanel;
}

/** Open the panel (Ctrl+Shift+F, or Ctrl+Shift+H with replace), prefilled
 * with the editor selection like Visual Studio. */
export function openFind(withReplace: boolean) {
  const sel = activeSelectionText();
  if (sel) setQuery(sel);
  setShowReplace(withReplace || showReplace());
  show();
  setTimeout(() => (findInput?.focus(), findInput?.select()), 30);
}

function request() {
  return {
    query: query(),
    matchCase: matchCase(),
    wholeWord: wholeWord(),
    regex: useRegex(),
    filePatterns: patterns(),
    scope: scope(),
    root: root() ?? "",
    activePath: activeInfo()?.path ?? null,
    openPaths: openPaths(),
  };
}

async function findAll() {
  if (!query() || !root()) return;
  setBusy(true);
  setError("");
  try {
    setResult(await invoke<Result>("find_in_files", { request: request() }));
    setCollapsed(new Set<string>());
  } catch (e) {
    setError(String(e));
    setResult(null);
  } finally {
    setBusy(false);
  }
}

async function replaceAll() {
  if (!query() || !root()) return;
  const r = result() ?? (await invoke<Result>("find_in_files", { request: request() }).catch(() => null));
  const files = new Set(r?.matches.map((m) => m.path)).size;
  const count = r?.matches.length ?? 0;
  if (!count) return toast("Nothing to replace");
  const ok = await ask(
    `Replace ${count}${r?.truncated ? "+" : ""} occurrence(s) of “${query()}” with “${replacement()}” in ${files} file(s)?\n\nOpen documents are changed in the editor (unsaved, undoable); other files are saved.`,
    { title: "Replace in Files", kind: "warning" },
  );
  if (!ok) return;
  setBusy(true);
  try {
    const res = await invoke<{ openDocs: { path: string; text: string }[]; filesChanged: number; replacements: number; errors: string[] }>(
      "replace_in_files",
      { request: request(), replacement: replacement() },
    );
    for (const d of res.openDocs) await replaceDocumentText(d.path, d.text);
    toast(`Replaced ${res.replacements} in ${res.filesChanged + res.openDocs.length} file(s)` + (res.errors.length ? ` · ${res.errors.length} error(s)` : ""));
    if (res.errors.length) setError(res.errors.join("\n"));
  } catch (e) {
    setError(String(e));
  } finally {
    setBusy(false);
  }
  await findAll();
}

function Toggle(props: { on: boolean; set: (v: boolean) => void; label: string; title: string }) {
  return (
    <button class={`toggle ${props.on ? "on" : ""}`} title={props.title} onClick={() => props.set(!props.on)}>
      {props.label}
    </button>
  );
}

export function FindPanel() {
  const groups = createMemo(() => {
    const g = new Map<string, Match[]>();
    for (const m of result()?.matches ?? []) g.set(m.path, [...(g.get(m.path) ?? []), m]);
    return [...g.entries()];
  });
  const rel = (p: string) => {
    const r = root();
    return r && p.toLowerCase().startsWith(r.toLowerCase()) ? p.slice(r.length).replace(/^[\\/]/, "") : p;
  };
  const keys = (e: KeyboardEvent) => e.key === "Enter" && void findAll();
  return (
    <div class="find-panel">
      <div class="find-form">
        <div class="find-row">
          <button class="ghost chev-btn" title="Toggle replace" onClick={() => setShowReplace(!showReplace())}>
            <Icon name={showReplace() ? "chevron-down" : "chevron-right"} />
          </button>
          <input ref={findInput} id="find-input" class="grow" placeholder="Find" value={query()} onInput={(e) => setQuery(e.currentTarget.value)} onKeyDown={keys} />
          <Toggle on={matchCase()} set={setMatchCase} label="Aa" title="Match case" />
          <Toggle on={wholeWord()} set={setWholeWord} label="ab" title="Match whole word" />
          <Toggle on={useRegex()} set={setUseRegex} label=".*" title="Use regular expressions" />
          <button class="primary" disabled={busy() || !query()} onClick={() => void findAll()}>
            Find All
          </button>
        </div>
        <Show when={showReplace()}>
          <div class="find-row">
            <span class="chev-btn" />
            <input class="grow" placeholder={useRegex() ? "Replace ($1 = group 1)" : "Replace"} value={replacement()} onInput={(e) => setReplacement(e.currentTarget.value)} />
            <button disabled={busy() || !query()} onClick={() => void replaceAll()}>
              Replace All
            </button>
          </div>
        </Show>
        <div class="find-row small">
          <span class="chev-btn" />
          <label>Look in</label>
          <select value={scope()} onChange={(e) => setScope(e.currentTarget.value)}>
            <option value="solution">Entire solution</option>
            <option value="project">Current project</option>
            <option value="document">Current document</option>
            <option value="open">All open documents</option>
          </select>
          <label>File types</label>
          <input class="patterns" placeholder="*.cs;*.json (all files)" value={patterns()} onInput={(e) => setPatterns(e.currentTarget.value)} onKeyDown={keys} />
        </div>
      </div>
      <Show when={error()}>
        <div class="find-error">{error()}</div>
      </Show>
      <Show when={result()}>
        {(r) => (
          <div class="find-summary">
            {busy() ? "Searching…" : `${r().matches.length}${r().truncated ? "+" : ""} match(es) in ${groups().length} file(s) · ${r().filesSearched} file(s) searched`}
          </div>
        )}
      </Show>
      <div class="find-results">
        <For each={groups()}>
          {([path, ms]) => {
            const name = path.split(/[\\/]/).pop() ?? path;
            const icon = iconFor(name);
            const isCollapsed = () => collapsed().has(path);
            return (
              <>
                <div
                  class="find-file"
                  onClick={() => {
                    const s = new Set(collapsed());
                    s.has(path) ? s.delete(path) : s.add(path);
                    setCollapsed(s);
                  }}
                  title={path}
                >
                  <Icon name={isCollapsed() ? "chevron-right" : "chevron-down"} class="chev" />
                  {"badge" in icon ? <span class={`fi fi-badge ${icon.cls}`}>{icon.badge}</span> : <Icon name={icon.icon} class={`fi ${icon.cls ?? ""}`} />}
                  <span class="find-name">{name}</span>
                  <span class="find-dir">{rel(path)}</span>
                  <span class="find-count">{ms.length}</span>
                </div>
                <Show when={!isCollapsed()}>
                  <For each={ms}>
                    {(m) => (
                      <div class="find-line" onClick={() => void openDocument(m.path, { line: m.line + 1, column: m.start + 1 })}>
                        <span class="find-lno">{m.line + 1}</span>
                        <span class="find-preview">
                          {m.preview.slice(0, m.previewStart)}
                          <mark>{m.preview.slice(m.previewStart, m.previewEnd)}</mark>
                          {m.preview.slice(m.previewEnd)}
                        </span>
                      </div>
                    )}
                  </For>
                </Show>
              </>
            );
          }}
        </For>
      </div>
    </div>
  );
}

/** Hooks for the e2e test. */
export const findTestApi = {
  set: (o: { query?: string; replacement?: string; scope?: string; matchCase?: boolean; wholeWord?: boolean; regex?: boolean; patterns?: string }) => {
    if (o.query !== undefined) setQuery(o.query);
    if (o.replacement !== undefined) setReplacement(o.replacement);
    if (o.scope !== undefined) setScope(o.scope);
    if (o.matchCase !== undefined) setMatchCase(o.matchCase);
    if (o.wholeWord !== undefined) setWholeWord(o.wholeWord);
    if (o.regex !== undefined) setUseRegex(o.regex);
    if (o.patterns !== undefined) setPatterns(o.patterns);
  },
  findAll: async () => (await findAll(), result()),
  /** Replace without the confirmation dialog (tests only). */
  replaceAllNoConfirm: async () => {
    const res = await invoke<{ openDocs: { path: string; text: string }[]; filesChanged: number; replacements: number }>("replace_in_files", {
      request: request(),
      replacement: replacement(),
    });
    for (const d of res.openDocs) await replaceDocumentText(d.path, d.text);
    return { filesChanged: res.filesChanged, openDocs: res.openDocs.length, replacements: res.replacements };
  },
};
