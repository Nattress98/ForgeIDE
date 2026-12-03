// Run profiles: the Run button's dropdown (every runnable project / start script,
// plus user-defined multi-project profiles), the "Configure profiles" dialog and
// the per-run output tabs for concurrently running .NET projects. Profiles are
// stored per workspace in `.forge/run-profiles.json` (see forge-core run_profiles).
import { Channel, invoke } from "@tauri-apps/api/core";
import { For, Show, createEffect, createMemo, createResource, createSignal, on, onCleanup } from "solid-js";
import { render } from "solid-js/web";
import type { IContentRenderer } from "dockview-core";
import type { Workspace } from "./ipc";
import type { NodePackage } from "./npm";
import { configuration, running, startRun, startupProject, stop as stopLegacy } from "./buildui";
import { debugActive } from "./debugui";
import { Icon } from "./icon";
import { isScriptLive, runScript, scriptKey, stopScript, type ScriptRef } from "./npmterm";
import { projectsOf } from "./projects";

export type RunEntry =
  | { kind: "dotnet"; project: string; launchProfile?: string | null }
  | { kind: "node"; dir: string; manager: string; script: string; pkg: string };
export interface RunProfile {
  id: string;
  name: string;
  entries: RunEntry[];
}
interface Stored {
  version: number;
  lastSelected: string | null;
  /** Launch profile for a selected single .NET project. */
  lastLaunchProfile?: string | null;
  profiles: RunProfile[];
}
interface DotnetOption {
  path: string;
  name: string;
  /** Launch profiles `dotnet run` can use (commandName "Project"); the first is the default. */
  launchProfiles: string[];
}
interface Options {
  dotnet: DotnetOption[];
  node: { dir: string; manager: string; script: string; pkg: string }[];
}

const base = (p: string) => p.split(/[\\/]/).pop() ?? p;
const stem = (p: string) => base(p).replace(/\.[^.]+$/, "");
const START_SCRIPT = /^(start|dev|serve|watch)(:.*)?$/i;

// ---------------------------------------------------------------- entry helpers

export const entryKey = (e: RunEntry) => (e.kind === "dotnet" ? `dotnet:${e.project}` : `node:${scriptKey(e)}`);
export const entryName = (e: RunEntry) => (e.kind === "dotnet" ? stem(e.project) : `${e.pkg || base(e.dir)}: ${e.script}`);
const nodeRef = (e: Extract<RunEntry, { kind: "node" }>): ScriptRef => ({ dir: e.dir, manager: e.manager, script: e.script, pkg: e.pkg, title: `${e.script} (${e.pkg || base(e.dir)})` });

// ------------------------------------------------------------- per-run output tabs

type RunState = "starting" | "running" | "exited" | "stopped";
interface RunLog {
  title: string;
  lines: string[];
  id: number | null;
  state: RunState;
  exitCode: number | null;
}
const MAX_LINES = 5000;
const [logs, setLogs] = createSignal<Record<string, RunLog>>({});
const patch = (key: string, f: (l: RunLog) => RunLog) => setLogs((m) => (m[key] ? { ...m, [key]: f(m[key]) } : m));
const isLive = (l: RunLog | undefined) => l?.state === "starting" || l?.state === "running";
const panelIdOf = (key: string) => `terminal-run:${key}`;

let tabs: { open: (id: string, title: string, key: string) => void; activate: (id: string) => void } | undefined;
export function initRunTabs(t: NonNullable<typeof tabs>) {
  tabs = t;
}

const pending = new Map<string, string[]>();
let flushTimer: ReturnType<typeof setTimeout> | undefined;
function pushLine(key: string, line: string) {
  const b = pending.get(key) ?? [];
  b.push(line);
  pending.set(key, b);
  flushTimer ??= setTimeout(flush, 60);
}
function flush() {
  flushTimer = undefined;
  const all = [...pending];
  pending.clear();
  setLogs((m) => {
    const next = { ...m };
    for (const [key, add] of all) {
      const l = next[key];
      if (!l) continue;
      const lines = l.lines.concat(add);
      next[key] = { ...l, lines: lines.length > MAX_LINES ? lines.slice(lines.length - MAX_LINES) : lines };
    }
    return next;
  });
}

type DotnetEntry = Extract<RunEntry, { kind: "dotnet" }>;

/** Start (or restart) a .NET project in its own output tab. */
export async function startDotnet(e: DotnetEntry) {
  const key = entryKey(e);
  if (isLive(logs()[key])) {
    tabs?.activate(panelIdOf(key));
    return;
  }
  const tab = !logs()[key];
  setLogs((m) => ({ ...m, [key]: { title: stem(e.project), lines: [], id: null, state: "starting", exitCode: null } }));
  if (tab) tabs?.open(panelIdOf(key), stem(e.project), key);
  else tabs?.activate(panelIdOf(key));
  const ch = new Channel<{ type: string; line?: string; exitCode?: number | null; stopped?: boolean }>();
  ch.onmessage = (ev) => {
    if (ev.type === "output") pushLine(key, ev.line ?? "");
    else if (ev.type === "exited") {
      flush();
      patch(key, (l) => ({
        ...l,
        id: null,
        state: ev.stopped ? "stopped" : "exited",
        exitCode: ev.exitCode ?? null,
        lines: l.lines.concat(ev.stopped ? "== Stopped ==" : `== Process exited with code ${ev.exitCode ?? "?"} ==`),
      }));
    }
  };
  try {
    const id = await invoke<number>("run_start", { project: e.project, configuration: configuration(), launchProfile: e.launchProfile ?? null, onEvent: ch });
    patch(key, (l) => (l.state === "starting" ? { ...l, id, state: "running" } : { ...l, id: l.state === "running" ? id : null }));
    pushLine(key, `== dotnet run --project ${e.project} (${configuration()})${e.launchProfile ? ` --launch-profile ${e.launchProfile}` : ""} ==`);
  } catch (err) {
    patch(key, (l) => ({ ...l, state: "exited", exitCode: 1, lines: l.lines.concat(`Could not start: ${err}`) }));
  }
}

async function stopLog(key: string) {
  const id = logs()[key]?.id;
  if (id != null) await invoke("proc_cancel_many", { ids: [id] });
}
function closeLog(key: string) {
  const id = logs()[key]?.id;
  if (id != null) void invoke("proc_cancel_many", { ids: [id] });
  pending.delete(key);
  setLogs((m) => {
    const { [key]: _gone, ...rest } = m;
    return rest;
  });
}

function RunOutput(props: { logKey: string }) {
  let el!: HTMLDivElement;
  let stick = true;
  const log = () => logs()[props.logKey];
  const lines = () => {
    const l = log()?.lines ?? [];
    queueMicrotask(() => stick && el && (el.scrollTop = el.scrollHeight));
    return l;
  };
  const entry = (): DotnetEntry => ({ kind: "dotnet", project: props.logKey.replace(/^dotnet:/, "") });
  return (
    <div class="run-out">
      <div class="claude-header script-header">
        <span class="claude-title">{log()?.title}</span>
        <span class="claude-state" data-state={log()?.state === "running" ? "running" : log()?.state === "exited" && log()?.exitCode ? "exited" : "none"}>
          {log()?.state === "starting" ? "Starting…" : log()?.state === "running" ? "Running" : log()?.state === "stopped" ? "Stopped" : `Exited (${log()?.exitCode ?? "?"})`}
        </span>
        <span style={{ flex: 1 }} />
        <button class="ghost" disabled={!isLive(log())} onClick={() => void stopLog(props.logKey)}>
          Stop
        </button>
        <button class="ghost" disabled={log()?.state === "starting"} onClick={() => void stopLog(props.logKey).then(() => setTimeout(() => void startDotnet(entry()), 300))}>
          Restart
        </button>
      </div>
      <div class="output" ref={(e) => ((el = e), e.addEventListener("scroll", () => (stick = e.scrollTop + e.clientHeight >= e.scrollHeight - 4)))}>
        <For each={lines()}>{(l) => <div class="output-line">{l}</div>}</For>
      </div>
    </div>
  );
}

/** Dock panel for one run's output (component "runout"). */
export function runOutputPanel(): IContentRenderer {
  const element = document.createElement("div");
  element.className = "panel-solid";
  let key = "";
  let dispose: (() => void) | undefined;
  return {
    element,
    init(params) {
      key = (params.params as { key: string }).key;
      dispose = render(() => <RunOutput logKey={key} />, element);
    },
    dispose() {
      dispose?.();
      closeLog(key);
    },
  };
}

// ------------------------------------------------------------------ state + I/O

const [profiles, setProfiles] = createSignal<RunProfile[]>([]);
const [selected, setSelected] = createSignal<string | null>(null);
const [launchSel, setLaunchSel] = createSignal<string | null>(null);
const [options, setOptions] = createSignal<Options>({ dotnet: [], node: [] });
let rootPath: string | undefined;

const persist = () => {
  if (!rootPath) return;
  const stored: Stored = { version: 1, lastSelected: selected(), lastLaunchProfile: launchSel(), profiles: profiles() };
  void invoke("run_profiles_save", { root: rootPath, profiles: stored }).catch((e) => console.warn("run profiles not saved:", e));
};

/** Launch profile a single .NET project runs with: the chosen one if still valid, else the first. */
const effectiveLaunch = (p: DotnetOption, key: string) => {
  const chosen = selected() === key ? launchSel() : null;
  return chosen && p.launchProfiles.includes(chosen) ? chosen : (p.launchProfiles[0] ?? null);
};

const singles = createMemo(() => [
  ...options().dotnet.map((p): { key: string; entry: RunEntry; launch: string[] } => {
    const key = `single:dotnet:${p.path}`;
    return { key, launch: p.launchProfiles, entry: { kind: "dotnet", project: p.path, launchProfile: effectiveLaunch(p, key) } };
  }),
  ...options().node.map((n): { key: string; entry: RunEntry; launch: string[] } => ({ key: `single:node:${scriptKey(n)}`, launch: [], entry: { kind: "node", ...n } })),
]);

/** Entries the current selection starts. */
const selectionEntries = createMemo((): RunEntry[] => {
  const s = selected();
  if (!s) return [];
  if (s.startsWith("profile:")) return profiles().find((p) => p.id === s.slice(8))?.entries ?? [];
  const one = singles().find((x) => x.key === s);
  return one ? [one.entry] : [];
});

const selectionLabel = () => {
  const s = selected();
  if (s?.startsWith("profile:")) return profiles().find((p) => p.id === s.slice(8))?.name ?? "Run";
  const one = singles().find((x) => x.key === s);
  return one ? entryName(one.entry) + (one.launch.length > 1 && one.entry.kind === "dotnet" && one.entry.launchProfile ? ` › ${one.entry.launchProfile}` : "") : startupProject() ? "Startup project" : "Select…";
};

const entryLive = (e: RunEntry) => (e.kind === "dotnet" ? isLive(logs()[entryKey(e)]) : isScriptLive(scriptKey(e)));
const anyLive = () => selectionEntries().some(entryLive);

/** Start everything in the selection concurrently (entries already running are left alone). */
export function runSelection() {
  const entries = selectionEntries();
  if (!entries.length) {
    const sp = startupProject();
    if (sp) void startRun(sp);
    return;
  }
  for (const e of entries) {
    if (entryLive(e)) continue;
    if (e.kind === "dotnet") void startDotnet(e);
    else runScript(nodeRef(e));
  }
}

/** Stop every process of the selected profile. */
export function stopSelection() {
  const ids: number[] = [];
  for (const e of selectionEntries()) {
    if (e.kind === "dotnet") {
      const id = logs()[entryKey(e)]?.id;
      if (id != null) ids.push(id);
    } else if (isScriptLive(scriptKey(e))) void stopScript(scriptKey(e));
  }
  if (ids.length) void invoke("proc_cancel_many", { ids });
  if (running()?.kind === "run") stopLegacy();
}

export const canRunSelection = () => (selectionEntries().length > 0 || !!startupProject()) && !debugActive();
export const canStopSelection = () => anyLive() || running()?.kind === "run";
/** Keyboard shortcuts (Ctrl+F5 / Shift+F5): true if handled. */
export function runShortcut(): boolean {
  if (!canRunSelection() || (!selectionEntries().length && running())) return false;
  runSelection();
  return true;
}
export function stopShortcut(): boolean {
  if (!canStopSelection()) return false;
  stopSelection();
  return true;
}

async function loadOptions(ws: Workspace | undefined) {
  const root = ws?.root;
  if (!root) return setOptions({ dotnet: [], node: [] });
  const paths = projectsOf(ws).map((p) => p.path);
  const [runnable, pkgs] = await Promise.all([
    invoke<string[]>("runnable_projects", { projects: paths }).catch(() => [] as string[]),
    invoke<NodePackage[]>("node_packages", { root }).catch(() => [] as NodePackage[]),
  ]);
  const dotnet = await Promise.all(
    runnable.map(async (path) => {
      const lp = await invoke<{ name: string; commandName?: string | null }[]>("launch_profiles", { project: path }).catch(() => []);
      return { path, name: stem(path), launchProfiles: lp.filter((x) => x.commandName === "Project").map((x) => x.name) };
    }),
  );
  const node = pkgs.flatMap((p) => p.scripts.filter((s) => START_SCRIPT.test(s.name)).map((s) => ({ dir: p.dir, manager: p.manager, script: s.name, pkg: p.name })));
  setOptions({ dotnet, node });
}

// -------------------------------------------------------------------------- UI

export function RunControl(props: { workspace: () => Workspace | undefined }) {
  const [menu, setMenu] = createSignal(false);
  const [dialog, setDialog] = createSignal(false);
  const root = () => props.workspace()?.root;
  const projectKey = () => projectsOf(props.workspace()).map((p) => p.path).join("|");

  // Load profiles when the workspace changes.
  createEffect(
    on(root, (r) => {
      rootPath = r;
      setProfiles([]);
      setSelected(null);
      setLaunchSel(null);
      if (!r) return;
      void invoke<Stored>("run_profiles_load", { root: r })
        .then((s) => {
          if (rootPath !== r) return;
          setProfiles(s.profiles);
          setSelected(s.lastSelected);
          setLaunchSel(s.lastLaunchProfile ?? null);
        })
        .catch((e) => console.warn("run profiles:", e));
    }),
  );
  createEffect(on([root, projectKey], () => void loadOptions(props.workspace())));

  const pick = (key: string, launch: string | null = null) => {
    setSelected(key);
    setLaunchSel(launch);
    setMenu(false);
    persist();
  };
  const mark = (key: string, launch?: string) => {
    const e = singles().find((x) => x.key === key)?.entry;
    const on = selected() === key && (launch === undefined || (e?.kind === "dotnet" && e.launchProfile === launch));
    return <span class="menu-check">{on ? "✓" : ""}</span>;
  };

  return (
    <span class="run-control" style={{ position: "relative", display: "inline-flex", "align-items": "center" }}>
      <button
        class="icon-btn run"
        title={`Run ${selectionLabel()} (Ctrl+F5)`}
        disabled={!canRunSelection()}
        onClick={runSelection}
      >
        <Icon name="play" />
      </button>
      <button class="build-btn run-select" title="Choose what Run starts" onClick={() => setMenu(!menu())}>
        {selectionLabel()} <Icon name="chevron-down" class="small" />
      </button>
      <button class="icon-btn stop" title="Stop (Shift+F5)" disabled={!canStopSelection()} onClick={stopSelection}>
        <Icon name="square" />
      </button>
      <Show when={menu()}>
        <div class="menu" style={{ right: 0, left: "auto" }} onMouseLeave={() => setMenu(false)}>
          <div class="menu-label">Profiles</div>
          <For each={profiles()} fallback={<div class="menu-item disabled">(none)</div>}>
            {(p) => (
              <div class="menu-item" title={p.entries.map(entryName).join(", ")} onClick={() => pick(`profile:${p.id}`)}>
                {mark(`profile:${p.id}`)} {p.name}
                <span class="menu-hint">{p.entries.length} project(s)</span>
              </div>
            )}
          </For>
          <div class="menu-sep" />
          <div class="menu-label">Projects</div>
          <For each={singles()} fallback={<div class="menu-item disabled">(no runnable projects)</div>}>
            {(s) => (
              <Show
                when={s.launch.length > 0}
                fallback={
                  <div class="menu-item" onClick={() => pick(s.key)}>
                    {mark(s.key)} {entryName(s.entry)}
                    <span class="menu-hint">{s.entry.kind === "node" ? "npm" : ".NET"}</span>
                  </div>
                }
              >
                <For each={s.launch}>
                  {(lp) => (
                    <div class="menu-item" title={`Run ${entryName(s.entry)} with launch profile “${lp}”`} onClick={() => pick(s.key, lp)}>
                      {mark(s.key, lp)} {entryName(s.entry)} › {lp}
                      <span class="menu-hint">.NET</span>
                    </div>
                  )}
                </For>
              </Show>
            )}
          </For>
          <div class="menu-sep" />
          <div class="menu-item" onClick={() => (setMenu(false), setDialog(true))}>
            <Icon name="settings" /> Configure profiles…
          </div>
        </div>
      </Show>
      <Show when={dialog()}>
        <ProfilesDialog onClose={() => setDialog(false)} />
      </Show>
    </span>
  );
}

function ProfilesDialog(props: { onClose: () => void }) {
  const [draft, setDraft] = createSignal<RunProfile[]>(structuredClone(profiles()));
  const [cur, setCur] = createSignal<string | null>(draft()[0]?.id ?? null);
  const key = (e: Event) => (e as KeyboardEvent).key === "Escape" && props.onClose();
  window.addEventListener("keydown", key);
  onCleanup(() => window.removeEventListener("keydown", key));
  const [opts] = createResource(options, (o) => o);

  const profile = () => draft().find((p) => p.id === cur());
  const update = (f: (p: RunProfile) => RunProfile) => setDraft((d) => d.map((p) => (p.id === cur() ? f(p) : p)));
  const add = () => {
    const id = `p${Date.now().toString(36)}`;
    setDraft((d) => [...d, { id, name: `Profile ${d.length + 1}`, entries: [] }]);
    setCur(id);
  };
  const remove = () => {
    setDraft((d) => d.filter((p) => p.id !== cur()));
    setCur(draft()[0]?.id ?? null);
  };
  const has = (k: string) => profile()?.entries.find((e) => entryKey(e) === k);
  const toggle = (e: RunEntry) => update((p) => ({ ...p, entries: has(entryKey(e)) ? p.entries.filter((x) => entryKey(x) !== entryKey(e)) : [...p.entries, e] }));
  const setLaunch = (project: string, lp: string) =>
    update((p) => ({ ...p, entries: p.entries.map((x) => (x.kind === "dotnet" && x.project === project ? { ...x, launchProfile: lp || null } : x)) }));
  const save = () => {
    setProfiles(draft());
    const s = selected();
    if (s?.startsWith("profile:") && !draft().some((p) => p.id === s.slice(8))) setSelected(null);
    persist();
    props.onClose();
  };

  return (
    <div class="palette-backdrop" onMouseDown={props.onClose}>
      <div class="modal" style={{ cursor: "default" }} onMouseDown={(e) => e.stopPropagation()}>
        <div class="modal-head">
          <span>Run profiles</span>
          <button class="ghost icon-btn" title="Close" onClick={props.onClose}>
            <Icon name="x" />
          </button>
        </div>
        <div class="modal-body">
          <div style={{ display: "flex", gap: "8px", "align-items": "center" }}>
            <select class="config" style={{ flex: 1, border: "1px solid var(--border)" }} value={cur() ?? ""} onChange={(e) => setCur(e.currentTarget.value || null)}>
              <For each={draft()} fallback={<option value="">(no profiles)</option>}>
                {(p) => <option value={p.id}>{p.name}</option>}
              </For>
            </select>
            <button class="ghost" onClick={add}>
              <Icon name="plus" /> New
            </button>
            <button class="ghost" disabled={!profile()} onClick={remove} title="Delete this profile">
              <Icon name="trash-2" />
            </button>
          </div>
          <Show when={profile()} fallback={<div class="placeholder">Create a profile to run several projects together.</div>}>
            {(p) => (
              <>
                <input class="watch-input" value={p().name} spellcheck={false} placeholder="Profile name" onInput={(e) => update((x) => ({ ...x, name: e.currentTarget.value }))} />
                <div class="menu-label">Projects started by “{p().name || "(unnamed)"}”</div>
                <For each={opts()?.dotnet} fallback={<div class="menu-item disabled">(no runnable .NET projects)</div>}>
                  {(d) => {
                    const e: RunEntry = { kind: "dotnet", project: d.path };
                    return (
                      <label class="menu-item" style={{ cursor: "pointer" }}>
                        <input type="checkbox" checked={!!has(entryKey(e))} onChange={() => toggle(e)} /> {d.name}
                        <Show when={has(entryKey(e)) && d.launchProfiles.length}>
                          <select
                            class="config"
                            style={{ "margin-left": "auto", border: "1px solid var(--border)" }}
                            title="Launch profile"
                            value={(has(entryKey(e)) as DotnetEntry | undefined)?.launchProfile ?? ""}
                            onChange={(ev) => setLaunch(d.path, ev.currentTarget.value)}
                          >
                            <option value="">(no launch profile)</option>
                            <For each={d.launchProfiles}>{(n) => <option value={n}>{n}</option>}</For>
                          </select>
                        </Show>
                      </label>
                    );
                  }}
                </For>
                <For each={opts()?.node}>
                  {(n) => {
                    const e: RunEntry = { kind: "node", ...n };
                    return (
                      <label class="menu-item" style={{ cursor: "pointer" }}>
                        <input type="checkbox" checked={!!has(entryKey(e))} onChange={() => toggle(e)} /> {entryName(e)}
                        <span class="menu-hint">{n.manager} run {n.script}</span>
                      </label>
                    );
                  }}
                </For>
              </>
            )}
          </Show>
        </div>
        <div class="modal-foot">
          <button class="ghost" onClick={props.onClose}>
            Cancel
          </button>
          <button class="primary" onClick={save}>
            Save
          </button>
        </div>
      </div>
    </div>
  );
}
