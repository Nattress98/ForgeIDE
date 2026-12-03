// NPM Scripts panel: package.json scripts grouped by package (monorepo root +
// workspace packages), run in terminal tabs, debuggable with js-debug, and
// selectable as the startup target of the toolbar Run / Debug buttons.
import { invoke } from "@tauri-apps/api/core";
import { For, Show, createEffect, createResource, createSignal, on } from "solid-js";
import { activeInfo } from "./documents";
import { encodeNodeTarget, parseNodeTarget, setNodeRunner, setStartupProject, startupProject } from "./buildui";
import { startNodeDebug, debugActive } from "./debugui";
import { Icon } from "./icon";
import { initNpmTerminals, isScriptLive, restartScript, runScript, scriptKey, scriptRuns, stopScript, type ScriptRef } from "./npmterm";

export interface NodePackage {
  dir: string;
  name: string;
  manager: string;
  scripts: { name: string; command: string }[];
  isRoot: boolean;
  isWorkspaceRoot: boolean;
  hints: string[];
  devUrl: string;
}

const base = (p: string) => p.split(/[\\/]/).pop() ?? p;
/** Tab title: the script name, plus the package for workspace packages. */
const refOf = (p: NodePackage, script: string): ScriptRef => ({ dir: p.dir, manager: p.manager, script, pkg: p.name, title: p.isRoot ? script : `${script} (${p.name})` });

/** Whether the package in `dir` has a `test` script. */
export async function hasNodeTest(dir: string): Promise<boolean> {
  const pkgs = await invoke<NodePackage[]>("node_packages", { root: dir }).catch(() => [] as NodePackage[]);
  return pkgs.some((p) => p.dir.replace(/\\/g, "/").toLowerCase() === dir.replace(/\\/g, "/").toLowerCase() && p.scripts.some((s) => s.name === "test"));
}
/** Run the package's `test` script in a terminal tab. */
export async function runNodeTests(dir: string) {
  const pkgs = await invoke<NodePackage[]>("node_packages", { root: dir }).catch(() => [] as NodePackage[]);
  const p = pkgs.find((x) => x.dir.replace(/\\/g, "/").toLowerCase() === dir.replace(/\\/g, "/").toLowerCase());
  if (p?.scripts.some((s) => s.name === "test")) runScript(refOf(p, "test"));
}

/** Wire the dock integration (called once from main). */
export function initNpm(o: { openTab: (id: string, title: string, ref: ScriptRef) => void; activate: (id: string) => void }) {
  initNpmTerminals({ open: o.openTab, activate: o.activate });
  setNodeRunner((t) => runScript({ ...t, title: t.title ?? t.script }));
}

export function NpmPanel(props: { workspaceRoot: () => string | undefined }) {
  const [pkgs, { refetch }] = createResource(props.workspaceRoot, (root) =>
    invoke<NodePackage[]>("node_packages", { root }).catch(() => [] as NodePackage[]),
  );
  // Re-read when the folder changes; keep a stale list while reloading.
  createEffect(on(props.workspaceRoot, () => void refetch(), { defer: true }));
  const visible = () => (pkgs() ?? []).filter((p) => p.scripts.length > 0);
  const startup = () => parseNodeTarget(startupProject());
  const activeFile = () => {
    const p = activeInfo()?.path;
    return p && /\.(c|m)?[jt]s$/i.test(p) ? p : null;
  };
  const debugFile = () => {
    const f = activeFile();
    if (!f) return;
    void startNodeDebug({ kind: "file", file: f, cwd: f.replace(/[\\/][^\\/]*$/, "") }, base(f));
  };
  return (
    <div class="npm-panel">
      <div class="npm-bar">
        <span class="npm-title">NPM Scripts</span>
        <button class="ghost" title="Debug the active .js/.ts file with Node" disabled={!activeFile() || debugActive()} onClick={debugFile}>
          <Icon name="bug" /> Debug file
        </button>
        <button class="ghost" title="Reload package.json files" onClick={() => void refetch()}>
          <Icon name="refresh-cw" />
        </button>
      </div>
      <Show when={props.workspaceRoot()} fallback={<div class="placeholder">Open a folder to see its npm scripts.</div>}>
        <Show when={visible().length} fallback={<div class="placeholder">{pkgs.loading ? "Looking for package.json files..." : "No package.json scripts found."}</div>}>
          <For each={visible()}>{(p) => <PackageView pkg={p} startup={startup()} />}</For>
        </Show>
      </Show>
    </div>
  );
}

function PackageView(props: { pkg: NodePackage; startup: ReturnType<typeof parseNodeTarget> }) {
  const [open, setOpen] = createSignal(true);
  const [url, setUrl] = createSignal(props.pkg.devUrl);
  const [port, setPort] = createSignal("9229");
  const p = () => props.pkg;
  const isStartup = (s: string) => props.startup?.dir === p().dir && props.startup?.script === s;
  const setAsStartup = (s: string) => setStartupProject(isStartup(s) ? null : encodeNodeTarget(refOf(p(), s)));
  const debugScript = (s: string) => void startNodeDebug({ kind: "npm", dir: p().dir, script: s, manager: p().manager }, `${p().manager} run ${s}`);
  const debugBrowser = (browser: "edge" | "chrome") => void startNodeDebug({ kind: "browser", browser, url: url(), webRoot: p().dir }, url());
  const attach = () => {
    const n = Number(port());
    if (Number.isInteger(n) && n > 0 && n < 65536) void startNodeDebug({ kind: "attach", port: n }, `port ${n}`);
  };
  return (
    <div class="npm-pkg">
      <div class="npm-pkg-head" title={p().dir} onClick={() => setOpen(!open())}>
        <span class={`var-twisty ${open() ? "open" : ""}`}>
          <Icon name="chevron-right" />
        </span>
        <span class="npm-pkg-name">{p().name}</span>
        <span class="npm-pm">{p().manager}</span>
        <Show when={p().isRoot}>
          <span class="npm-pm">root</span>
        </Show>
      </div>
      <Show when={open()}>
        <For each={p().scripts}>
          {(s) => {
            const key = scriptKey({ dir: p().dir, script: s.name });
            const live = () => isScriptLive(key);
            const state = () => scriptRuns()[key];
            return (
              <div class={`npm-script ${isStartup(s.name) ? "startup" : ""}`} title={s.command}>
                <span class={`npm-dot ${state()?.state ?? ""}`} />
                <span class="npm-name">{s.name}</span>
                <span class="npm-cmd">{s.command}</span>
                <span class="npm-actions">
                  <Show
                    when={live()}
                    fallback={
                      <button class="icon-btn" title={`Run ${p().manager} run ${s.name} in a terminal tab`} onClick={() => runScript(refOf(p(), s.name))}>
                        <Icon name="play" />
                      </button>
                    }
                  >
                    <button class="icon-btn" title="Stop" onClick={() => void stopScript(key)}>
                      <Icon name="square" />
                    </button>
                  </Show>
                  <Show when={state()}>
                    <button class="icon-btn" title="Restart" onClick={() => restartScript(refOf(p(), s.name))}>
                      <Icon name="refresh-cw" />
                    </button>
                  </Show>
                  <button class="icon-btn" title="Debug this script (js-debug)" disabled={debugActive()} onClick={() => debugScript(s.name)}>
                    <Icon name="bug" />
                  </button>
                  <button
                    class={`npm-startup ${isStartup(s.name) ? "on" : ""}`}
                    title={isStartup(s.name) ? "Startup target for Run (Ctrl+F5) and Debug (F5): click to clear" : "Use as the startup target for Run (Ctrl+F5) and Debug (F5)"}
                    onClick={() => setAsStartup(s.name)}
                  >
                    {isStartup(s.name) ? "Startup" : "Set startup"}
                  </button>
                </span>
              </div>
            );
          }}
        </For>
        <div class="npm-debug-row">
          <input class="watch-input npm-url" value={url()} spellcheck={false} onInput={(e) => setUrl(e.currentTarget.value)} title="Dev server URL (start the dev script first)" />
          <button class="ghost" disabled={debugActive()} onClick={() => debugBrowser("edge")} title="Open the URL in Edge under the debugger">
            Debug in Edge
          </button>
          <button class="ghost" disabled={debugActive()} onClick={() => debugBrowser("chrome")} title="Open the URL in Chrome under the debugger">
            Chrome
          </button>
          <input class="watch-input npm-port" value={port()} spellcheck={false} onInput={(e) => setPort(e.currentTarget.value)} title="--inspect port" />
          <button class="ghost" disabled={debugActive()} onClick={attach} title="Attach to a Node process started with --inspect">
            Attach
          </button>
        </div>
      </Show>
    </div>
  );
}
