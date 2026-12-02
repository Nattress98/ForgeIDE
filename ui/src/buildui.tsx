// Build & run UI: toolbar actions, Output panel, Problems panel (brief §7).
import { Channel, invoke } from "@tauri-apps/api/core";
import { For, Show, createSignal, onMount } from "solid-js";
import { openDocument, setBuildMarkers, type MarkerItem } from "./documents";

export interface Diagnostic {
  file: string | null;
  /** 1-based (line, col, endLine, endCol); 0 = unknown. */
  range: [number, number, number, number] | null;
  severity: "Error" | "Warning" | "Info";
  code: string | null;
  message: string;
  project: string | null;
}

type ProcEvent =
  | { type: "output"; line: string }
  | { type: "diagnostic"; diagnostic: Diagnostic }
  | { type: "buildFinished"; success: boolean; exitCode: number | null; diagnostics: Diagnostic[]; durationMs: number; cancelled: boolean }
  | { type: "exited"; exitCode: number | null; stopped: boolean };

const MAX_LINES = 5000;
const [lines, setLines] = createSignal<string[]>([]);
const [problems, setProblems] = createSignal<Diagnostic[]>([]);
/** Editor diagnostics pushed by language servers (TypeScript), per file. */
const [editorProblems, setEditorProblems] = createSignal<Map<string, Diagnostic[]>>(new Map());
export function setEditorDiagnostics(file: string, diags: Diagnostic[]) {
  setEditorProblems((m) => {
    const next = new Map(m);
    if (diags.length) next.set(file, diags);
    else next.delete(file);
    return next;
  });
}
const allProblems = () => [...problems(), ...[...editorProblems().values()].flat()];
const [running, setRunning] = createSignal<{ id: number; kind: "build" | "run" | "test" } | null>(null);
export { setRunning };
export const [configuration, setConfiguration] = createSignal("Debug");
export const [startupProject, setStartupProject] = createSignal<string | null>(null);
export { running };

let onActivate: ((panel: "output" | "problems") => void) | undefined;
export function setPanelActivator(f: (panel: "output" | "problems") => void) {
  onActivate = f;
}

type Finished = { success: boolean; exitCode: number | null; diagnostics: Diagnostic[] };
let waiters: ((r: Finished) => void)[] = [];
const finish = (r: Finished) => waiters.splice(0).forEach((w) => w(r));

function append(...l: string[]) {
  setLines((prev) => {
    const next = prev.concat(l);
    return next.length > MAX_LINES ? next.slice(next.length - MAX_LINES) : next;
  });
}

function channel(kind: "build" | "run"): Channel<ProcEvent> {
  const ch = new Channel<ProcEvent>();
  const live: Diagnostic[] = [];
  ch.onmessage = (ev) => {
    switch (ev.type) {
      case "output":
        append(ev.line);
        break;
      case "diagnostic":
        live.push(ev.diagnostic);
        setProblems([...live]);
        break;
      case "buildFinished": {
        setRunning(null);
        setProblems(ev.diagnostics);
        showMarkers(ev.diagnostics);
        const errors = ev.diagnostics.filter((d) => d.severity === "Error").length;
        const warnings = ev.diagnostics.filter((d) => d.severity === "Warning").length;
        append(
          ev.cancelled
            ? "== Build cancelled =="
            : `== Build ${ev.success ? "succeeded" : "FAILED"}: ${errors} error(s), ${warnings} warning(s) in ${(ev.durationMs / 1000).toFixed(1)} s ==`,
        );
        if (errors) onActivate?.("problems");
        finish({ success: ev.success, exitCode: ev.exitCode, diagnostics: ev.diagnostics });
        break;
      }
      case "exited":
        setRunning(null);
        if (kind === "run") showMarkers(live);
        append(ev.stopped ? "== Stopped ==" : `== Process exited with code ${ev.exitCode ?? "?"} ==`);
        finish({ success: ev.exitCode === 0, exitCode: ev.exitCode, diagnostics: live });
        break;
    }
  };
  return ch;
}

function showMarkers(diags: Diagnostic[]) {
  const byFile = new Map<string, MarkerItem[]>();
  for (const d of diags) {
    if (!d.file) continue;
    const [line, column, endLine, endColumn] = d.range ?? [1, 1, 0, 0];
    const list = byFile.get(d.file) ?? [];
    list.push({
      line,
      column,
      endLine,
      endColumn,
      message: d.message,
      code: d.code,
      severity: d.severity === "Error" ? "error" : d.severity === "Warning" ? "warning" : "info",
    });
    byFile.set(d.file, list);
  }
  setBuildMarkers(byFile);
}

export async function startBuild(target: string, verb: "build" | "rebuild" | "clean" = "build") {
  if (running() || parseNodeTarget(target)) return;
  setLines([]);
  setProblems([]);
  onActivate?.("output");
  try {
    const r = await invoke<{ id: number; msbuild: string; reason: string }>("build_start", {
      target,
      verb,
      configuration: configuration(),
      onEvent: channel("build"),
    });
    setRunning({ id: r.id, kind: "build" });
    append(`== ${verb} ${target} (${configuration()}) using ${r.msbuild}${r.reason ? ` — ${r.reason}` : ""} ==`);
  } catch (e) {
    append(`Could not start build: ${e}`);
  }
}

// ---- Node startup targets: an npm script chosen as the Run/Debug target is
// stored in the same `startupProject` signal as a tagged string, so .NET
// startup projects are untouched. `startRun` / `startDebug` dispatch on it.
export interface NodeTarget {
  dir: string;
  manager: string;
  script: string;
  pkg: string;
  title?: string;
}
const NODE_PREFIX = "node-script:";
export const encodeNodeTarget = (t: NodeTarget) => NODE_PREFIX + JSON.stringify(t);
export function parseNodeTarget(p: string | null | undefined): NodeTarget | null {
  if (!p || !p.startsWith(NODE_PREFIX)) return null;
  try {
    return JSON.parse(p.slice(NODE_PREFIX.length)) as NodeTarget;
  } catch {
    return null;
  }
}
/** The startup project as a .NET path, or null (none, or a Node script). */
export const dotnetStartup = () => (parseNodeTarget(startupProject()) ? null : startupProject());
/** Display name of the startup target. */
export function startupName(): string {
  const n = parseNodeTarget(startupProject());
  if (n) return `${n.manager} run ${n.script}`;
  return (startupProject() ?? "").split(/[\\/]/).pop()?.replace(/\.[^.]+$/, "") ?? "";
}
let nodeRunner: ((t: NodeTarget) => void) | undefined;
export function setNodeRunner(f: (t: NodeTarget) => void) {
  nodeRunner = f;
}

export async function startRun(project: string) {
  const node = parseNodeTarget(project);
  if (node) return nodeRunner?.(node);
  if (running()) return;
  setLines([]);
  onActivate?.("output");
  try {
    const id = await invoke<number>("run_start", {
      project,
      configuration: configuration(),
      launchProfile: null,
      onEvent: channel("run"),
    });
    setRunning({ id, kind: "run" });
    append(`== dotnet run --project ${project} (${configuration()}) ==`);
  } catch (e) {
    append(`Could not start: ${e}`);
  }
}

/** Output-panel access for the debugger. */
export const appendOutput = append;
export function clearOutput() {
  setLines([]);
}
export function activateOutput() {
  onActivate?.("output");
}

export function stop() {
  const r = running();
  if (r) void invoke("proc_cancel", { id: r.id });
}

export function OutputPanel() {
  let el!: HTMLDivElement;
  let stick = true;
  onMount(() => {
    el.addEventListener("scroll", () => (stick = el.scrollTop + el.clientHeight >= el.scrollHeight - 4));
  });
  const view = () => {
    const l = lines();
    queueMicrotask(() => stick && (el.scrollTop = el.scrollHeight));
    return l;
  };
  return (
    <div class="output" ref={el}>
      <For each={view()}>{(l) => <div class="output-line">{l}</div>}</For>
    </div>
  );
}

export function ProblemsPanel() {
  const open = (d: Diagnostic) => {
    if (!d.file) return;
    const [line, column] = d.range ?? [1, 1];
    void openDocument(d.file, { line: line || 1, column: column || 1 });
  };
  const name = (p: string | null) => (p ? p.split(/[\\/]/).pop() : "");
  return (
    <div class="problems">
      <Show when={allProblems().length} fallback={<div class="placeholder">No problems.</div>}>
        <For each={allProblems()}>
          {(d) => (
            <div class={`problem ${d.severity.toLowerCase()}`} onClick={() => open(d)} title={d.file ?? ""}>
              <span class="sev">{d.severity === "Error" ? "✖" : d.severity === "Warning" ? "▲" : "ℹ"}</span>
              <span class="code">{d.code}</span>
              <span class="msg">{d.message}</span>
              <span class="loc">
                {name(d.file)}
                {d.range ? `(${d.range[0]},${d.range[1]})` : ""}
              </span>
              <span class="proj">{name(d.project)}</span>
            </div>
          )}
        </For>
      </Show>
    </div>
  );
}

/** Hooks for the end-to-end smoke test (ui/tests/smoke.mjs). */
export const buildTestApi = {
  build: (target: string) => new Promise<Finished>((res) => (waiters.push(res), void startBuild(target))),
  run: (project: string) => new Promise<Finished>((res) => (waiters.push(res), void startRun(project))),
  lines: () => lines(),
  problems: () => problems(),
};