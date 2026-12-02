// npm script terminal tabs: `<pm> run <script>` in a PTY session (so dev
// servers, colours and Turbo's TTY UI work), with Stop / Restart controls.
import { invoke } from "@tauri-apps/api/core";
import type { Terminal } from "@xterm/xterm";
import type { IContentRenderer } from "dockview-core";
import { createSignal } from "solid-js";
import { dataChannel, focusOnActivate, makeTerm, wire } from "./terminal";

export interface ScriptRef {
  dir: string;
  manager: string;
  script: string;
  /** Package name. */
  pkg: string;
  /** Tab title: the script name (with the package for workspace packages). */
  title: string;
}

export type RunState = "starting" | "running" | "exited" | "stopped";
export interface RunInfo {
  state: RunState;
  exitCode: number | null;
}

export const scriptKey = (r: { dir: string; script: string }) => `${r.dir}::${r.script}`;
export const panelIdOf = (key: string) => `terminal-npm:${key}`;

const [runs, setRuns] = createSignal<Record<string, RunInfo>>({});
/** State of every script tab that exists, by `scriptKey`. */
export const scriptRuns = runs;
const setRun = (key: string, info: RunInfo | null) =>
  setRuns((prev) => {
    const next = { ...prev };
    if (info) next[key] = info;
    else delete next[key];
    return next;
  });

/** Live controllers of open script tabs. */
const controllers = new Map<string, { start: () => void; stop: () => Promise<void>; restart: () => Promise<void> }>();

let opener: ((id: string, title: string, ref: ScriptRef) => void) | undefined;
let activator: ((id: string) => void) | undefined;
export function initNpmTerminals(o: { open: (id: string, title: string, ref: ScriptRef) => void; activate: (id: string) => void }) {
  opener = o.open;
  activator = o.activate;
}

const titleOf = (r: ScriptRef) => r.title;

/** Start a script in its terminal tab (reusing the tab if it exists). */
export function runScript(ref: ScriptRef) {
  const key = scriptKey(ref);
  const c = controllers.get(key);
  if (c) {
    activator?.(panelIdOf(key));
    if (runs()[key]?.state === "exited" || runs()[key]?.state === "stopped") void c.restart();
    return;
  }
  opener?.(panelIdOf(key), titleOf(ref), ref);
}

export const stopScript = (key: string) => controllers.get(key)?.stop();
export const restartScript = (ref: ScriptRef) => {
  const c = controllers.get(scriptKey(ref));
  if (c) void c.restart();
  else runScript(ref);
};
export const isScriptLive = (key: string) => {
  const s = runs()[key]?.state;
  return s === "starting" || s === "running";
};

export function scriptPanel(): IContentRenderer {
  const element = document.createElement("div");
  element.className = "term-panel script-panel";
  const header = document.createElement("div");
  header.className = "claude-header script-header";
  const title = document.createElement("span");
  title.className = "claude-title";
  const badge = document.createElement("span");
  badge.className = "claude-state";
  const spacer = document.createElement("span");
  const stopBtn = document.createElement("button");
  stopBtn.className = "ghost";
  stopBtn.textContent = "Stop";
  const restartBtn = document.createElement("button");
  restartBtn.className = "ghost";
  restartBtn.textContent = "Restart";
  header.append(title, badge, spacer, stopBtn, restartBtn);
  const host = document.createElement("div");
  host.className = "term-host";
  element.append(header, host);

  let ref: ScriptRef | undefined;
  let key = "";
  let session: number | null = null;
  let disposed = false;
  let ctl: ReturnType<typeof wire> | undefined;
  let term: Terminal | undefined;
  let offTheme: (() => void) | undefined;
  let activeSub: { dispose(): void } | undefined;
  let poll: ReturnType<typeof setInterval> | undefined;

  const show = (info: RunInfo) => {
    setRun(key, info);
    badge.textContent =
      info.state === "starting" ? "Starting…" : info.state === "running" ? "Running" : info.state === "stopped" ? "Stopped" : `Exited (${info.exitCode ?? "?"})`;
    badge.dataset.state = info.state === "running" ? "running" : info.state === "exited" && info.exitCode ? "exited" : "none";
    const live = info.state === "starting" || info.state === "running";
    stopBtn.disabled = !live;
    restartBtn.disabled = info.state === "starting";
  };

  const stopPolling = () => {
    if (poll) clearInterval(poll);
    poll = undefined;
  };

  const stop = async () => {
    stopPolling();
    const s = session;
    session = null;
    if (s !== null) await invoke("term_close", { session: s }).catch(() => {});
    if (!disposed) show({ state: "stopped", exitCode: null });
  };

  const start = () => {
    if (!ref || !term || !ctl) return;
    const r = ref;
    const t = term;
    t.reset();
    show({ state: "starting", exitCode: null });
    void (async () => {
      try {
        const o = await invoke<{ session: number }>("term_open_script", {
          dir: r.dir,
          manager: r.manager,
          script: r.script,
          cols: t.cols,
          rows: t.rows,
          onData: dataChannel(t),
        });
        if (disposed) {
          void invoke("term_close", { session: o.session });
          return;
        }
        session = o.session;
        ctl?.sync();
        show({ state: "running", exitCode: null });
        const mine = o.session;
        poll = setInterval(async () => {
          if (session !== mine) return stopPolling();
          const code = await invoke<number | null>("term_status", { session: mine }).catch(() => null);
          if (code !== null && session === mine) {
            stopPolling();
            session = null;
            show({ state: "exited", exitCode: code });
            void invoke("term_close", { session: mine }).catch(() => {});
          }
        }, 1000);
      } catch (e) {
        t.write(`\r\n\x1b[31m${e}\x1b[0m\r\n`);
        show({ state: "exited", exitCode: 1 });
      }
    })();
  };

  const restart = async () => {
    await stop();
    start();
  };
  stopBtn.onclick = () => void stop();
  restartBtn.onclick = () => void restart();

  return {
    element,
    init(params) {
      ref = (params.params as { ref: ScriptRef }).ref;
      key = scriptKey(ref);
      title.textContent = `${ref.manager} run ${ref.script}`;
      title.title = ref.dir;
      controllers.set(key, { start, stop, restart });
      show({ state: "starting", exitCode: null });
      activeSub = focusOnActivate(element, params, () => term, () => () => ctl?.sync() ?? false);
      requestAnimationFrame(() => {
        if (disposed) return;
        const made = makeTerm(host);
        term = made.term;
        offTheme = made.offTheme;
        ctl = wire(made.term, made.fit, host, () => session);
        ctl.sync();
        start();
      });
    },
    dispose() {
      disposed = true;
      stopPolling();
      controllers.delete(key);
      setRun(key, null);
      activeSub?.dispose();
      ctl?.dispose();
      offTheme?.();
      if (session !== null) void invoke("term_close", { session });
      term?.dispose();
    },
  };
}
