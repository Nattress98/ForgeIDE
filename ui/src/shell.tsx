// App chrome: top bar, activity bar, status bar.
import { invoke } from "@tauri-apps/api/core";
import { activeSolution, chooseSolution } from "./roots";
import { dotnetRoots } from "./rootsutil";
import { For, Show, createSignal, type Accessor } from "solid-js";
import type { Workspace } from "./ipc";
import { activeInfo } from "./documents";
import { configuration, dotnetStartup, running, setConfiguration, startBuild, startupProject } from "./buildui";
import { RunControl } from "./runprofiles";
import {
  debugActive,
  debugContinue,
  debugLabel,
  debugNext,
  debugPause,
  debugState,
  debugStepIn,
  debugStepOut,
  debugStop,
  startDebug,
} from "./debugui";
import { claudeState, headroomEnabled, headroomPort, headroomStats, toggleHeadroom } from "./terminal";
import { toggleTheme } from "./theme";
import { lspConsent, lspStatus, setLspStatus, tsConsent, tsStatus } from "./lsp";
import { Icon, type IconName } from "./icon";
import { runAllTests } from "./testui";
import { BranchPicker, gitRepoName, gitStatus } from "./gitpanel";
import { canBack, canForward, navigateBackward, navigateForward } from "./navhistory";

const base = (p: string | null | undefined) => (p ? (p.split(/[\\/]/).pop() ?? p) : "");
const stem = (p: string | null | undefined) => base(p).replace(/\.(sln|slnx|csproj|vbproj|fsproj)$/i, "");

export interface ShellActions {
  openWorkspace: (directory: boolean) => void;
  showPanel: (id: string) => void;
  saveActive: () => void;
  saveAll: () => void;
  openPath: (path: string) => void;
  clearRecent: () => void;
  showShortcuts: () => void;
  newProject: () => void;
  addExistingProject: () => void;
  manageNuget: () => void;
  checkUpdates: () => void;
  resetLayout: () => void;
  restoreSession: Accessor<boolean>;
  setRestoreSession: (on: boolean) => void;
}

export interface RecentEntry {
  path: string;
  kind: "solution" | "folder";
}

/** Recently opened solutions/folders (empty Solution Explorer, start page). */
export function RecentList(props: { recents: Accessor<RecentEntry[]>; onOpen: (path: string) => void }) {
  return (
    <Show when={props.recents().length > 0}>
      <div class="recent-list">
        <div class="recent-title">Recent</div>
        <For each={props.recents()}>
          {(r) => (
            <div class="recent-item" title={r.path} onClick={() => props.onOpen(r.path)}>
              <Icon name={r.kind === "solution" ? "layers" : "folder-open"} />
              <span class="recent-name">{base(r.path)}</span>
              <span class="recent-path">{r.path}</span>
            </div>
          )}
        </For>
      </div>
    </Show>
  );
}

/** Full-window loading bar shown while a workspace is being switched. */
export function LoadingOverlay(props: { message: Accessor<string | null> }) {
  return (
    <Show when={props.message()}>
      <div class="loading-overlay">
        <div class="loading-box">
          <div class="loading-text">{props.message()}</div>
          <div class="loading-bar">
            <div class="loading-bar-fill" />
          </div>
        </div>
      </div>
    </Show>
  );
}

function IconButton(props: { icon: IconName; title: string; onClick: () => void; disabled?: boolean; cls?: string }) {
  return (
    <button class={`icon-btn ${props.cls ?? ""}`} title={props.title} disabled={props.disabled} onClick={props.onClick}>
      <Icon name={props.icon} />
    </button>
  );
}

export function TopBar(props: { workspace: Accessor<Workspace | undefined>; status: Accessor<string>; actions: ShellActions; recents: Accessor<RecentEntry[]> }) {
  const [menu, setMenu] = createSignal(false);
  const name = () => stem(props.workspace()?.solution ?? props.workspace()?.root) || "No solution";
  const buildTarget = () => activeSolution() ?? dotnetStartup();
  const solutions = () => dotnetRoots(props.workspace());
  return (
    <div class="topbar">
      <div class="topbar-left">
        <button class="project-chip" onClick={() => setMenu(!menu())} title={props.workspace()?.root ?? ""}>
          <span class="project-mark">{name().slice(0, 1).toUpperCase()}</span>
          <span class="project-name">{name().toUpperCase()}</span>
          <Icon name="chevron-down" class="small" />
        </button>
        <Show when={menu()}>
          <div class="menu" onMouseLeave={() => setMenu(false)}>
            <div class="menu-item" onClick={() => (setMenu(false), props.actions.openWorkspace(false))}>
              <Icon name="layers" /> Open Solution…
            </div>
            <div class="menu-item" onClick={() => (setMenu(false), props.actions.openWorkspace(true))}>
              <Icon name="folder-open" /> Open Folder…
            </div>
            <div class="menu-sep" />
            <div class="menu-item" onClick={() => (setMenu(false), props.actions.newProject())}>
              <Icon name="plus" /> New Project…
            </div>
            <div class="menu-item" onClick={() => (setMenu(false), props.actions.addExistingProject())}>
              <Icon name="file-code" /> Add Existing Project…
            </div>
            <div class="menu-item" onClick={() => (setMenu(false), props.actions.manageNuget())}>
              <Icon name="package" /> Manage NuGet Packages…
            </div>
            <div class="menu-sep" />
            <div class="menu-label">Open Recent</div>
            <For each={props.recents()} fallback={<div class="menu-item disabled">(none)</div>}>
              {(r) => (
                <div class="menu-item" title={r.path} onClick={() => (setMenu(false), props.actions.openPath(r.path))}>
                  <Icon name={r.kind === "solution" ? "layers" : "folder-open"} /> {base(r.path)}
                  <span class="menu-hint">{r.path}</span>
                </div>
              )}
            </For>
            <Show when={props.recents().length > 0}>
              <div class="menu-item" onClick={() => (setMenu(false), props.actions.clearRecent())}>
                Clear Recent
              </div>
            </Show>
            <div class="menu-sep" />
            <div class="menu-item" onClick={() => (setMenu(false), props.actions.showShortcuts())}>
              <Icon name="sparkles" /> Keyboard Shortcuts <span class="menu-hint">Ctrl+K Ctrl+S</span>
            </div>
            <div class="menu-sep" />
            <div class="menu-item" onClick={() => props.actions.setRestoreSession(!props.actions.restoreSession())}>
              <span class="menu-check">{props.actions.restoreSession() ? "✓" : ""}</span> Reopen last session on startup
            </div>
            <div class="menu-item" onClick={() => (setMenu(false), void toggleHeadroom())} title="Route Claude Code through a local Headroom proxy (applies to the next Claude session)">
              <span class="menu-check">{headroomEnabled() ? "✓" : ""}</span> Use Headroom (token compression)
            </div>
            <div class="menu-item" onClick={() => (setMenu(false), props.actions.resetLayout())}>
              Reset Layout
            </div>
            <div class="menu-sep" />
            <div class="menu-item" onClick={() => (setMenu(false), props.actions.checkUpdates())}>
              Check for Updates…
            </div>
          </div>
        </Show>
      </div>
      <div class="topbar-center">
        <IconButton icon="arrow-left" title="Navigate Backward (Ctrl+-)" disabled={!canBack()} onClick={navigateBackward} />
        <IconButton icon="arrow-right" title="Navigate Forward (Ctrl+Shift+-)" disabled={!canForward()} onClick={navigateForward} />
        <button
          class="build-btn"
          disabled={!buildTarget() || !!running()}
          onClick={() => void startBuild(buildTarget()!)}
          title="Build (Ctrl+Shift+B)"
        >
          <Icon name="hammer" />
          {buildTarget() ? `Build ${base(buildTarget())}` : "Build"}
        </button>
        <Show when={solutions().length > 1}>
          <select
            class="config solution-picker"
            title="Active solution (Build / Test)"
            value={activeSolution() ?? ""}
            onChange={(e) => chooseSolution(e.currentTarget.value)}
          >
            <For each={solutions()}>{(r) => <option value={r.path}>{r.name}</option>}</For>
          </select>
        </Show>
        <select class="config" value={configuration()} onChange={(e) => setConfiguration(e.currentTarget.value)} title="Configuration">
          <option>Debug</option>
          <option>Release</option>
        </select>
        <span class="topbar-status">{props.status()}</span>
      </div>
      <div class="topbar-right">
        <RunControl workspace={props.workspace} />
        <Show
          when={debugActive()}
          fallback={
            <IconButton
              icon="bug"
              title={startupProject() ? "Start debugging (F5)" : "Debug: choose a startup project in Solution Explorer"}
              disabled={!startupProject() || !!running()}
              onClick={() => void startDebug(startupProject()!)}
            />
          }
        >
          <IconButton icon="play" cls="run" title="Continue (F5)" disabled={debugState() !== "paused"} onClick={() => void debugContinue()} />
          <IconButton icon="pause" title="Break all" disabled={debugState() !== "running"} onClick={() => void debugPause()} />
          <IconButton icon="step-forward" title="Step over (F10)" disabled={debugState() !== "paused"} onClick={() => void debugNext()} />
          <IconButton icon="arrow-down-to-line" title="Step into (F11)" disabled={debugState() !== "paused"} onClick={() => void debugStepIn()} />
          <IconButton icon="arrow-up-from-line" title="Step out (Shift+F11)" disabled={debugState() !== "paused"} onClick={() => void debugStepOut()} />
          <IconButton icon="square" cls="stop" title="Stop debugging (Shift+F5)" onClick={() => void debugStop()} />
        </Show>
        <IconButton icon="flask-conical" title="Run All Tests (Ctrl+R, A)" disabled={!!running()} onClick={() => void runAllTests()} />
        <span class="divider" />
        <IconButton icon="save" title="Save (Ctrl+S)" onClick={props.actions.saveActive} />
        <IconButton icon="save-all" title="Save All (Ctrl+Shift+S)" onClick={props.actions.saveAll} />
        <IconButton icon="search" title="Go to All: files, types, members (Ctrl+T)" onClick={() => props.actions.showPanel("goto")} />
        <IconButton icon="sun-moon" title="Toggle light/dark theme" onClick={toggleTheme} />
        <button class="claude-btn" onClick={() => props.actions.showPanel("claude")} title="Claude Code">
          <span class={`claude-dot ${claudeState()}`}>✳</span> Claude
        </button>
      </div>
    </div>
  );
}

const ACTIVITY_TOP = [
  { id: "solution", icon: "files" as IconName, title: "Solution Explorer" },
  { id: "git", icon: "git-branch" as IconName, title: "Git" },
  { id: "find", icon: "search" as IconName, title: "Find in Files (Ctrl+Shift+F)" },
  { id: "problems", icon: "triangle-alert" as IconName, title: "Problems" },
  { id: "tests", icon: "flask-conical" as IconName, title: "Tests (Run All: Ctrl+R, A)" },
  { id: "npm", icon: "package" as IconName, title: "NPM Scripts" },
];
const ACTIVITY_BOTTOM = [
  { id: "terminal", icon: "terminal" as IconName, title: "Terminal" },
  { id: "output", icon: "scroll-text" as IconName, title: "Output" },
  { id: "claude", icon: "sparkles" as IconName, title: "Claude Code" },
];

export function ActivityBar(props: { active: Accessor<string | undefined>; actions: ShellActions }) {
  const item = (a: { id: string; icon: IconName; title: string }) => (
    <button class={`activity ${props.active() === a.id ? "on" : ""}`} title={a.title} onClick={() => props.actions.showPanel(a.id)}>
      <Icon name={a.icon} />
    </button>
  );
  return (
    <div class="activitybar">
      <For each={ACTIVITY_TOP}>{item}</For>
      <div class="grow" />
      <For each={ACTIVITY_BOTTOM}>{item}</For>
    </div>
  );
}

const LANG: Record<string, string> = { csharp: "C#", xml: "XML", plaintext: "Plain Text", json: "JSON" };

export function StatusBar(props: { workspace: Accessor<Workspace | undefined>; onRepo?: () => void }) {
  const crumbs = () => {
    const a = activeInfo();
    const ws = props.workspace();
    if (!a) return ws ? [stem(ws.solution ?? ws.root)] : [];
    let rel = a.path;
    if (ws && a.path.toLowerCase().startsWith(ws.root.toLowerCase())) rel = a.path.slice(ws.root.length).replace(/^[\\/]/, "");
    return [stem(ws?.solution ?? ws?.root) || "", ...rel.split(/[\\/]/)].filter(Boolean);
  };
  return (
    <div class="statusbar">
      <div class="status-left">
        <For each={crumbs()}>
          {(c, i) => (
            <>
              <Show when={i() > 0}>
                <Icon name="chevron-right" class="crumb-sep" />
              </Show>
              <span class={i() === 0 ? "crumb-root" : "crumb"}>{i() === 0 ? c.toUpperCase() : c}</span>
            </>
          )}
        </For>
      </div>
      <div class="status-right">
        <Show when={running()}>
          <span class="status-item busy">
            <Icon name="loader" class="spin" /> {running()!.kind === "build" ? "Building…" : "Running…"}
          </span>
        </Show>
        <Show when={debugLabel()}>
          <span class={`status-item debug-status ${debugState()}`}>
            <Icon name="bug" /> {debugLabel()}
          </span>
        </Show>
        <Show when={gitRepoName()}>
          <span class="status-item" style={{ cursor: "pointer" }} title="Active Git repository (click to change)" onClick={() => props.onRepo?.()}>
            <Icon name="folder" /> {gitRepoName()}
          </span>
        </Show>
        <Show when={gitStatus().state === "ready"}>
          <BranchPicker statusBar />
        </Show>
        <LspStatusItem />
        <TsStatusItem />
        <Show when={headroomPort() !== null}>
          <span
            class="status-item"
            style={{ cursor: "pointer" }}
            title={`${headroomTitle()}\nClick to open the Headroom dashboard`}
            onClick={() => void invoke("headroom_open_dashboard", { port: headroomPort() }).catch(() => {})}
          >
            {headroomLabel()}
          </span>
        </Show>
        <Show when={activeInfo()}>
          {(a) => (
            <>
              <span class="status-item">
                Ln {a().line}, Col {a().column}
              </span>
              <span class="status-item">{LANG[a().languageId] ?? a().languageId}</span>
              <span class="status-item">{a().lineEnding}</span>
              <span class="status-item">{a().encoding}</span>
              <span class="status-item">{a().indent}</span>
            </>
          )}
        </Show>
        <span class="status-item muted" title="Toolchain">
          {props.workspace()?.toolchain ?? ""}
        </span>
      </div>
    </div>
  );
}

function headroomLabel() {
  const s = headroomStats();
  if (!s) return "Headroom: starting…";
  return s.savingsPercent === null ? "Headroom: on" : `Headroom: ${Math.round(s.savingsPercent)}% saved`;
}

function headroomTitle() {
  const s = headroomStats();
  if (!s) return "Waiting for the Headroom proxy to answer";
  const tok = s.tokensSaved === null ? "n/a" : s.tokensSaved.toLocaleString();
  const usd = s.savingsUsd === null ? "n/a" : `$${s.savingsUsd.toFixed(2)}`;
  return `Tokens saved: ${tok}\nCost saved: ${usd}`;
}

const LSP_LABEL: Record<string, string> = {
  off: "IntelliSense off",
  needsConsent: "IntelliSense: needs your OK",
  installing: "IntelliSense: downloading…",
  restoring: "IntelliSense: restoring…",
  starting: "IntelliSense: starting…",
  loading: "IntelliSense: loading projects…",
  ready: "IntelliSense ready",
  error: "IntelliSense error",
};

function LspStatusItem() {
  const s = () => lspStatus();
  const busy = () => ["installing", "restoring", "starting", "loading"].includes(s().state);
  const reopen = () => {
    if (s().state === "off" || s().state === "error") setLspStatus({ ...s(), state: "needsConsent" });
  };
  return (
    <span class={`status-item lsp-${s().state}`} title={s().message} onClick={reopen}>
      <Show when={busy()}>
        <Icon name="loader" class="spin" />{" "}
      </Show>
      {LSP_LABEL[s().state] ?? s().state}
    </span>
  );
}

/** TypeScript / JavaScript server status; hidden until a JS/TS file is opened. */
function TsStatusItem() {
  const s = () => tsStatus();
  const busy = () => ["installing", "starting"].includes(s().state);
  return (
    <Show when={s().state !== "off"}>
      <span class={`status-item lsp-${s().state}`} title={s().message}>
        <Show when={busy()}>
          <Icon name="loader" class="spin" />{" "}
        </Show>
        {s().state === "ready" ? "TypeScript ready" : s().state === "needsConsent" ? "TypeScript: needs your OK" : s().state === "error" ? "TypeScript error" : "TypeScript: " + s().state + "…"}
      </span>
    </Show>
  );
}

/** Licence consent for the Roslyn and TypeScript language servers (D4): shown
 * once, before anything is downloaded. */
export function LspConsentBar() {
  return (
    <>
      <TsConsentBar />
      <RoslynConsentBar />
    </>
  );
}

function TsConsentBar() {
  return (
    <>
    <Show when={tsStatus().state === "error" && tsStatus().message.startsWith("Node.js was not found")}>
      <div class="infobar">
        <Icon name="triangle-alert" />
        <div class="infobar-text">{tsStatus().message}</div>
      </div>
    </Show>
    <Show when={tsStatus().state === "needsConsent"}>
      <div class="infobar">
        <Icon name="sparkles" />
        <div class="infobar-text">
          <b>Enable TypeScript / JavaScript IntelliSense?</b> Forge uses {tsStatus().server} {tsStatus().version} and TypeScript (both Apache-2.0
          licence), installed once with npm into Forge's app data. Requires Node.js on PATH. Projects that have their own TypeScript use it.
        </div>
        <button class="primary" onClick={() => void tsConsent(true)}>
          Accept and enable
        </button>
        <button onClick={() => void tsConsent(false)}>Not now</button>
      </div>
    </Show>
    </>
  );
}

function RoslynConsentBar() {
  return (
    <Show when={lspStatus().state === "needsConsent"}>
      <div class="infobar">
        <Icon name="sparkles" />
        <div class="infobar-text">
          <b>Enable C# IntelliSense?</b> Forge uses Microsoft's Roslyn language server ({lspStatus().server} {lspStatus().version}, MIT
          licence), downloaded once from nuget.org (about 65 MB) into Forge's app data and run with telemetry off. Licence:{" "}
          <span class="mono-select">https://www.nuget.org/packages/roslyn-language-server/{lspStatus().version}/license</span>
        </div>
        <button class="primary" onClick={() => void lspConsent(true)}>
          Accept and enable
        </button>
        <button onClick={() => void lspConsent(false)}>Not now</button>
      </div>
    </Show>
  );
}