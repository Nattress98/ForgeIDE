// Debugger UI (SLICE-07): breakpoints, stepping, current-line highlight, and
// the Locals / Call Stack / Watch panels, over the Rust `debug_*` commands.
import { Channel, invoke } from "@tauri-apps/api/core";
import { For, Show, createResource, createSignal } from "solid-js";
import { monaco } from "./monaco";
import { docOfModel, modelOfPath, onDocumentChanged, onEditorCreated, openDocument } from "./documents";
import { activateOutput, appendOutput, clearOutput, configuration, parseNodeTarget, running } from "./buildui";
import { ask } from "@tauri-apps/plugin-dialog";
import { Icon } from "./icon";

// ------------------------------------------------------------------ types

interface Frame {
  id: number;
  name: string;
  path: string | null;
  line: number;
  column: number;
}
interface Scope {
  name: string;
  reference: number;
  expensive: boolean;
}
interface Variable {
  name: string;
  value: string;
  typeName: string | null;
  reference: number;
}
interface StopInfo {
  reason: string;
  threadId: number | null;
  description: string | null;
}
type DebugEvent =
  | { type: "status"; state: string; message: string }
  | { type: "output"; category: string; text: string }
  | { type: "started" }
  | { type: "stopped"; reason: string; threadId: number | null; description: string | null; text: string | null }
  | { type: "continued" }
  | { type: "exited"; exitCode: number }
  | { type: "terminated" }
  | { type: "error"; message: string };

export type DebugState = "idle" | "starting" | "running" | "paused";

// ------------------------------------------------------------------ state

export const [debugState, setDebugState] = createSignal<DebugState>("idle");
export const debugActive = () => debugState() !== "idle";
const [frames, setFrames] = createSignal<Frame[]>([]);
const [selected, setSelected] = createSignal(0);
const [scopes, setScopes] = createSignal<Scope[]>([]);
const [stopInfo, setStopInfo] = createSignal<StopInfo | null>(null);
const [exitCode, setExitCode] = createSignal<number | null>(null);
const [curLoc, setCurLoc] = createSignal<{ path: string; line: number; top: boolean } | null>(null);
const [watches, setWatches] = createSignal<string[]>([]);
const [watchResults, setWatchResults] = createSignal<Record<string, string>>({});

/** Bumped whenever the debuggee resumes or stops; stale async results are dropped. */
let epoch = 0;
let showPanels: (() => void) | undefined;
let panelsShown = false;

const norm = (p: string) => p.replace(/\\/g, "/").toLowerCase();
const base = (p: string) => p.split(/[\\/]/).pop() ?? p;

/** Status-bar text, or null when not debugging. */
export function debugLabel(): string | null {
  switch (debugState()) {
    case "idle":
      return null;
    case "starting":
      return "Starting debugger…";
    case "running":
      return "Debugging";
    case "paused": {
      const f = frames()[selected()] ?? frames()[0];
      return f?.path ? `Paused at ${base(f.path)}:${f.line}` : "Paused";
    }
  }
}

// ------------------------------------------------------------- breakpoints

interface BpEntry {
  path: string;
  lines: number[];
}
const bps = new Map<string, BpEntry>();
const bpDecos = new Map<monaco.editor.ITextModel, string[]>();
const hooked = new WeakSet<monaco.editor.ITextModel>();

function sendBreakpoints(e: BpEntry) {
  return invoke("debug_set_breakpoints", { path: e.path, lines: e.lines }).catch((err) => appendOutput(`Breakpoints: ${err}`));
}

function refreshModel(model: monaco.editor.ITextModel) {
  const doc = docOfModel(model);
  if (!doc) return;
  const lines = bps.get(norm(doc.path))?.lines ?? [];
  const ids = model.deltaDecorations(
    bpDecos.get(model) ?? [],
    lines
      .filter((l) => l <= model.getLineCount())
      .map((l) => ({
        range: new monaco.Range(l, 1, l, 1),
        options: {
          glyphMarginClassName: "debug-bp-glyph",
          glyphMarginHoverMessage: { value: "Breakpoint" },
          stickiness: monaco.editor.TrackedRangeStickiness.NeverGrowsWhenTypingAtEdges,
        },
      })),
  );
  bpDecos.set(model, ids);
}

/** Lines move with edits: read them back from the decorations and resend. */
function resyncFromModel(model: monaco.editor.ITextModel) {
  const doc = docOfModel(model);
  const entry = doc && bps.get(norm(doc.path));
  const ids = bpDecos.get(model);
  if (!doc || !entry || !ids) return;
  const lines = [...new Set(ids.map((id) => model.getDecorationRange(id)?.startLineNumber).filter((l): l is number => !!l))].sort(
    (a, b) => a - b,
  );
  if (lines.length === entry.lines.length && lines.every((l, i) => l === entry.lines[i])) return;
  entry.lines = lines;
  void sendBreakpoints(entry);
  refreshModel(model);
}

function setBreakpointLines(path: string, lines: number[]) {
  const entry = bps.get(norm(path)) ?? { path, lines: [] };
  entry.lines = [...new Set(lines)].sort((a, b) => a - b);
  if (entry.lines.length) bps.set(norm(path), entry);
  else bps.delete(norm(path));
  const model = modelOfPath(path);
  if (model) refreshModel(model);
  return sendBreakpoints(entry);
}

export function toggleBreakpoint(path: string, line: number) {
  const cur = bps.get(norm(path))?.lines ?? [];
  return setBreakpointLines(path, cur.includes(line) ? cur.filter((l) => l !== line) : [...cur, line]);
}

// ----------------------------------------------------------- current line

let curDeco: { model: monaco.editor.ITextModel; ids: string[] } | null = null;

function setCurrent(loc: { path: string; line: number; top: boolean } | null) {
  if (curDeco) curDeco.model.deltaDecorations(curDeco.ids, []);
  curDeco = null;
  setCurLoc(loc);
  const model = loc && modelOfPath(loc.path);
  if (!loc || !model) return;
  const ids = model.deltaDecorations(
    [],
    [
      {
        range: new monaco.Range(loc.line, 1, loc.line, 1),
        options: {
          isWholeLine: true,
          className: loc.top ? "debug-current-line" : "debug-frame-line",
          glyphMarginClassName: loc.top ? "debug-current-glyph" : "debug-frame-glyph",
        },
      },
    ],
  );
  curDeco = { model, ids };
}

// ---------------------------------------------------------------- session

function out(text: string, category?: string) {
  const lines = text.replace(/\r?\n$/, "").split(/\r?\n/);
  for (const l of lines) appendOutput(category === "stderr" ? l : l);
}

function onEvent(ev: DebugEvent) {
  switch (ev.type) {
    case "status":
      if (ev.state !== "building") appendOutput(`== ${ev.message} ==`);
      break;
    case "output":
      out(ev.text, ev.category);
      break;
    case "started":
      setDebugState("running");
      break;
    case "stopped":
      void handleStopped(ev);
      break;
    case "continued":
      if (debugState() !== "idle" && debugState() !== "starting") setDebugState("running");
      break;
    case "exited":
      setExitCode(ev.exitCode);
      appendOutput(`== Program exited with code ${ev.exitCode} ==`);
      break;
    case "error":
      appendOutput(`Debugger: ${ev.message}`);
      break;
    case "terminated":
      epoch++;
      setDebugState("idle");
      setFrames([]);
      setScopes([]);
      setStopInfo(null);
      setCurrent(null);
      appendOutput("== Debugging ended ==");
      break;
  }
}

/** What the Rust `debug_start_node` command accepts. */
export type NodeDebugTarget =
  | { kind: "npm"; dir: string; script: string; manager: string }
  | { kind: "file"; file: string; cwd: string }
  | { kind: "attach"; host?: string; port: number }
  | { kind: "browser"; browser: "edge" | "chrome"; url: string; webRoot: string };

/** Debug a Node / web target with vscode-js-debug, downloading it (with consent) on first use. */
export async function startNodeDebug(target: NodeDebugTarget, label?: string) {
  if (debugState() !== "idle" || running()) return;
  setDebugState("starting");
  try {
    const st = await invoke<{ installed: boolean; nodeFound: boolean; version: string; sizeBytes: number; url: string }>("jsdebug_status");
    if (!st.nodeFound) {
      appendOutput("Node.js was not found on PATH. Install Node.js to debug JavaScript.");
      setDebugState("idle");
      return;
    }
    let consent = st.installed;
    if (!consent) {
      consent = await ask(
        `Debugging JavaScript needs Microsoft's vscode-js-debug ${st.version} (MIT licence).\n\n` +
          `Forge will download it once (about ${(st.sizeBytes / 1e6).toFixed(1)} MB) from:\n${st.url}\n\n` +
          `The file is verified against a pinned SHA-256 before it is used. Download it now?`,
        { title: "Download JavaScript debugger", kind: "info", okLabel: "Download", cancelLabel: "Cancel" },
      );
      if (!consent) {
        setDebugState("idle");
        return;
      }
    }
    clearOutput();
    activateOutput();
    setExitCode(null);
    panelsShown = false;
    appendOutput(`== Debug ${label ?? target.kind} ==`);
    const ch = new Channel<DebugEvent>();
    ch.onmessage = onEvent;
    await invoke("debug_start_node", { target, consent, onEvent: ch });
  } catch (e) {
    appendOutput(`Could not start debugging: ${e}`);
    setDebugState("idle");
  }
}

export async function startDebug(project: string) {
  const node = parseNodeTarget(project);
  if (node) return startNodeDebug({ kind: "npm", dir: node.dir, script: node.script, manager: node.manager }, `${node.manager} run ${node.script}`);
  if (debugState() !== "idle" || running()) return;
  clearOutput();
  activateOutput();
  setExitCode(null);
  panelsShown = false;
  setDebugState("starting");
  appendOutput(`== Debug ${project} (${configuration()}) ==`);
  const ch = new Channel<DebugEvent>();
  ch.onmessage = onEvent;
  try {
    await invoke("debug_start", { project, configuration: configuration(), onEvent: ch });
  } catch (e) {
    appendOutput(`Could not start debugging: ${e}`);
    setDebugState("idle");
  }
}

async function handleStopped(ev: { reason: string; threadId: number | null; description: string | null; text: string | null }) {
  const my = ++epoch;
  setDebugState("paused");
  setStopInfo({ reason: ev.reason, threadId: ev.threadId, description: ev.description });
  if (ev.reason === "exception") appendOutput(`Exception: ${ev.description ?? ""} ${ev.text ?? ""}`);
  if (!panelsShown) {
    panelsShown = true;
    showPanels?.();
  }
  await loadStack(my, ev.threadId);
}

async function loadStack(my: number, thread: number | null) {
  try {
    const fs = await invoke<Frame[]>("debug_stack", { thread });
    if (my !== epoch) return;
    setFrames(fs);
    await selectFrame(0, my);
  } catch (e) {
    if (my === epoch) appendOutput(`Call stack: ${e}`);
  }
}

export async function selectFrame(i: number, my = epoch) {
  const f = frames()[i];
  if (!f) return;
  setSelected(i);
  if (f.path && f.line > 0) {
    try {
      await openDocument(f.path, { line: f.line, column: f.column || 1 });
    } catch (e) {
      appendOutput(`Could not open ${f.path}: ${e}`);
    }
    if (my !== epoch) return;
    setCurrent({ path: f.path, line: f.line, top: i === 0 });
  } else {
    setCurrent(null);
  }
  try {
    const sc = await invoke<Scope[]>("debug_scopes", { frame: f.id });
    if (my !== epoch) return;
    setScopes(sc);
  } catch (e) {
    appendOutput(`Variables: ${e}`);
  }
  void evalWatches(f.id, my);
}

async function evalOne(expr: string, frame: number): Promise<string> {
  try {
    const r = await invoke<{ result: string }>("debug_evaluate", { expr, frame });
    return r.result;
  } catch (e) {
    return `error: ${e}`;
  }
}

async function evalWatches(frame: number, my: number) {
  const results: Record<string, string> = {};
  for (const w of watches()) results[w] = await evalOne(w, frame);
  if (my === epoch) setWatchResults(results);
}

async function resume(command: string) {
  if (debugState() !== "paused") return;
  epoch++;
  setDebugState("running");
  setCurrent(null);
  setFrames([]);
  setScopes([]);
  try {
    await invoke(command);
  } catch (e) {
    appendOutput(`Debugger: ${e}`);
    if (debugState() === "running") {
      setDebugState("paused");
      await loadStack(epoch, null);
    }
  }
}

export const debugContinue = () => resume("debug_continue");
export const debugNext = () => resume("debug_next");
export const debugStepIn = () => resume("debug_step_in");
export const debugStepOut = () => resume("debug_step_out");
export async function debugPause() {
  if (debugState() === "running") await invoke("debug_pause").catch((e) => appendOutput(`Debugger: ${e}`));
}
export async function debugStop() {
  if (debugActive()) await invoke("debug_stop").catch((e) => appendOutput(`Debugger: ${e}`));
}

/** F5 / Shift+F5 / F10 / F11 / Shift+F11. Returns true when the key was used. */
export function handleDebugKey(e: KeyboardEvent, startup: string | null): boolean {
  if (e.ctrlKey || e.metaKey || e.altKey) return false;
  const state = debugState();
  if (e.key === "F5" && !e.shiftKey) {
    if (state === "idle") {
      if (!startup || running()) return false;
      void startDebug(startup);
    } else if (state === "paused") void debugContinue();
    return true;
  }
  if (e.key === "F5" && e.shiftKey) {
    if (state === "idle") return false;
    void debugStop();
    return true;
  }
  if (state === "idle") return false;
  if (e.key === "F10" && !e.shiftKey) {
    void debugNext();
    return true;
  }
  if (e.key === "F11") {
    void (e.shiftKey ? debugStepOut() : debugStepIn());
    return true;
  }
  return false;
}

// -------------------------------------------------------------- wiring

/** Called once from main: editor hooks and the way to reveal the panels. */
export function initDebug(opts: { showPanels: () => void }) {
  showPanels = opts.showPanels;
  onDocumentChanged((model) => {
    if (hooked.has(model)) return;
    hooked.add(model);
    model.onDidChangeContent(() => setTimeout(() => resyncFromModel(model), 0));
    refreshModel(model);
    const c = curLoc();
    if (c && modelOfPath(c.path) === model) setCurrent(c);
  });
  onEditorCreated((ed) => {
    ed.onMouseDown((e) => {
      const m = ed.getModel();
      const doc = m && docOfModel(m);
      if (doc && e.target.type === monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN && e.target.position) {
        void toggleBreakpoint(doc.path, e.target.position.lineNumber);
      }
    });
    ed.addCommand(monaco.KeyCode.F9, () => {
      const m = ed.getModel();
      const doc = m && docOfModel(m);
      const pos = ed.getPosition();
      if (doc && pos) void toggleBreakpoint(doc.path, pos.lineNumber);
    });
  });
}

// ------------------------------------------------------------------ panels

function VarList(props: { reference: number; depth: number }) {
  const [vars] = createResource(
    () => props.reference,
    (reference) => invoke<Variable[]>("debug_variables", { reference }).catch(() => [] as Variable[]),
  );
  return (
    <For each={vars() ?? []}>{(v) => <VarRow v={v} depth={props.depth} />}</For>
  );
}

function VarRow(props: { v: Variable; depth: number }) {
  const [open, setOpen] = createSignal(false);
  const expandable = () => props.v.reference > 0;
  return (
    <>
      <div class="var-row" style={{ "padding-left": `${props.depth * 14 + 6}px` }} title={props.v.typeName ?? ""}>
        <span class={`var-twisty ${open() ? "open" : ""}`} onClick={() => expandable() && setOpen(!open())}>
          <Show when={expandable()}>
            <Icon name="chevron-right" />
          </Show>
        </span>
        <span class="var-name">{props.v.name}</span>
        <span class="var-value">{props.v.value}</span>
        <span class="var-type">{props.v.typeName ?? ""}</span>
      </div>
      <Show when={open()}>
        <VarList reference={props.v.reference} depth={props.depth + 1} />
      </Show>
    </>
  );
}

function ScopeNode(props: { scope: Scope }) {
  const [open, setOpen] = createSignal(!props.scope.expensive);
  return (
    <>
      <div class="var-row scope-row" onClick={() => setOpen(!open())}>
        <span class={`var-twisty ${open() ? "open" : ""}`}>
          <Icon name="chevron-right" />
        </span>
        <span class="var-name">{props.scope.name}</span>
      </div>
      <Show when={open()}>
        <VarList reference={props.scope.reference} depth={1} />
      </Show>
    </>
  );
}

export function LocalsPanel() {
  return (
    <div class="dbg-panel">
      <Show when={debugState() === "paused"} fallback={<div class="placeholder">Variables are available while the debugger is paused.</div>}>
        <For each={scopes()}>{(s) => <ScopeNode scope={s} />}</For>
      </Show>
    </div>
  );
}

export function CallStackPanel() {
  return (
    <div class="dbg-panel">
      <Show when={debugState() === "paused"} fallback={<div class="placeholder">The call stack is available while the debugger is paused.</div>}>
        <For each={frames()}>
          {(f, i) => (
            <div class={`frame-row ${selected() === i() ? "on" : ""}`} onClick={() => void selectFrame(i())} title={f.path ?? ""}>
              <span class="frame-name">{f.name}</span>
              <span class="frame-loc">{f.path ? `${base(f.path)}:${f.line}` : "[external code]"}</span>
            </div>
          )}
        </For>
      </Show>
    </div>
  );
}

export function WatchPanel() {
  const add = async (input: HTMLInputElement) => {
    const expr = input.value.trim();
    if (!expr) return;
    input.value = "";
    if (watches().includes(expr)) return;
    setWatches([...watches(), expr]);
    const f = frames()[selected()];
    if (debugState() === "paused" && f) {
      const r = await evalOne(expr, f.id);
      setWatchResults({ ...watchResults(), [expr]: r });
    }
  };
  return (
    <div class="dbg-panel">
      <input
        class="watch-input"
        placeholder="Add watch expression, press Enter"
        spellcheck={false}
        onKeyDown={(e) => e.key === "Enter" && void add(e.currentTarget)}
      />
      <For each={watches()}>
        {(w) => (
          <div class="var-row">
            <span class="var-twisty" />
            <span class="var-name">{w}</span>
            <span class="var-value">{debugState() === "paused" ? (watchResults()[w] ?? "…") : ""}</span>
            <span class="var-type watch-remove" title="Remove" onClick={() => setWatches(watches().filter((x) => x !== w))}>
              <Icon name="x" />
            </span>
          </div>
        )}
      </For>
    </div>
  );
}

// ------------------------------------------------------------ test hooks

/** Hooks for the end-to-end test (ui/tests/debug.mjs). */
export const debugTestApi = {
  setBreakpoints: (path: string, lines: number[]) => setBreakpointLines(path, lines),
  breakpoints: () => Object.fromEntries([...bps.values()].map((e) => [e.path, e.lines])),
  start: (project: string) => startDebug(project),
  stop: () => debugStop(),
  state: () => ({
    state: debugState(),
    exitCode: exitCode(),
    stop: stopInfo(),
    frame: frames()[selected()] ?? null,
    current: curLoc(),
    highlighted: !!document.querySelector(".debug-current-line"),
    glyph: !!document.querySelector(".debug-current-glyph"),
    breakpointGlyphs: document.querySelectorAll(".debug-bp-glyph").length,
    label: debugLabel(),
  }),
  locals: () =>
    [...document.querySelectorAll(".dbg-panel .var-row:not(.scope-row)")].map((r) => ({
      name: r.querySelector(".var-name")?.textContent ?? "",
      value: r.querySelector(".var-value")?.textContent ?? "",
    })),
  stack: () => frames(),
  addWatch: async (expr: string) => {
    setWatches([...watches(), expr]);
    const f = frames()[selected()];
    if (f) setWatchResults({ ...watchResults(), [expr]: await evalOne(expr, f.id) });
  },
  watchResults: () => watchResults(),
  next: debugNext,
  stepIn: debugStepIn,
  stepOut: debugStepOut,
  continue: debugContinue,
};
