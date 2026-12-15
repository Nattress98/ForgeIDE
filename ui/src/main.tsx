import { activeSolution, resetRoots, setRootsSource } from "./roots";
import "./vendor/dockview.css";
import { createDockview, type AddPanelOptions, type DockviewApi, type IContentRenderer } from "dockview-core";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { createEffect, createRoot, createSignal } from "solid-js";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { render } from "solid-js/web";
import { monaco } from "./monaco";
import "./json";
// @ts-expect-error internal Monaco module (debug probe for e2e tests only)
import { StandaloneServices } from "monaco-esm/editor/standalone/browser/standaloneServices.js";
// @ts-expect-error internal Monaco module (debug probe for e2e tests only)
import { IStandaloneThemeService } from "monaco-esm/editor/standalone/common/standaloneTheme.js";
import { mark, maybeRunMeasurement, reportReady } from "./perf";
import { activeInfo, closeAllDocuments, documentComponents, documentTabs, documentsTestApi, initDocuments, openDocument, openPaths, saveAllDocuments } from "./documents";
import { Explorer } from "./explorer";
import { ipc, type Workspace } from "./ipc";
import {
  OutputPanel,
  ProblemsPanel,
  buildTestApi,
  dotnetStartup,
  running,
  setPanelActivator,
  setStartupProject,
  startBuild,
  startupProject,
  stop,
} from "./buildui";
import { CallStackPanel, LocalsPanel, WatchPanel, debugTestApi, handleDebugKey, initDebug } from "./debugui";
import { claudePanel, setTerminalWorkspace, shellPanel } from "./terminal";
import { ActivityBar, LoadingOverlay, LspConsentBar, RecentList, StatusBar, TopBar, type RecentEntry, type ShellActions } from "./shell";
import { initCodeLens, runTestsAtCaret } from "./codelens";
import { cleanupDocument, initLsp, lspConsent, lspDebug, lspStatus } from "./lsp";
import { initEditorCommands, registerShortcut, renameAtCaret } from "./commands";
import { clearNavHistory, initNavHistory } from "./navhistory";
import { initPlacement, kindOf, placementFor } from "./placement";
import { initShortcuts, openShortcuts } from "./shortcuts";
import { initGoTo, openGoTo } from "./goto";
import { addExistingProject, initProjects, openNewProject, openNuget } from "./projects";
import { GitPanel, initGit, initWorktrees } from "./gitpanel";
import { FindPanel, findTestApi, initFind, openFind } from "./findpanel";
import { TestsPanel, initTests, refreshTests, runAllTests } from "./testui";
import { NpmPanel, initNpm } from "./npm";
import { initRunTabs, runOutputPanel, runShortcut, stopShortcut } from "./runprofiles";
import { scriptPanel } from "./npmterm";
import { applyTheme, editorOptions, theme } from "./theme";
import { Icon } from "./icon";
import { checkForUpdates } from "./updater";
import "./styles.css";

// Records whether the embedded bundle or a dev server is being measured.
mark(`ui-modules-loaded (${location.origin})`);

const LAYOUT_KEY = "forge.layout.v4";

const [workspace, setWorkspace] = createSignal<Workspace>();
setRootsSource(workspace);
const [status, setStatus] = createSignal("");
const [activePanel, setActivePanel] = createSignal<string>();
setTerminalWorkspace(() => workspace()?.root);
applyTheme(theme());

const [loading, setLoading] = createSignal<string | null>(null);
const [recents, setRecents] = createSignal<RecentEntry[]>([]);
const refreshRecents = () => void invoke<RecentEntry[]>("recent_list").then(setRecents).catch(() => {});
const BUSY_LSP = ["installing", "restoring", "starting", "loading"];
const nextFrame = () => new Promise<void>((r) => requestAnimationFrame(() => r()));

/** Wait (bounded) until Roslyn has settled for the freshly opened workspace. */
async function waitForLsp(timeoutMs: number) {
  const end = Date.now() + timeoutMs;
  await new Promise((r) => setTimeout(r, 300));
  while (Date.now() < end && BUSY_LSP.includes(lspStatus().state)) {
    await new Promise((r) => setTimeout(r, 100));
  }
}

// ------------------------------------------------------------------ session
// The dock layout is saved separately (LAYOUT_KEY); this records what was
// open so the next launch can reopen it.

const SESSION_KEY = "forge.session.v1";
const RESTORE_KEY = "forge.restoreSession";
interface Session {
  workspace?: string;
  docs: string[];
  active?: string;
}
let sessionPath: string | undefined;
/** False until startup restore finishes, so the restore itself can't overwrite the session. */
let sessionReady = false;
const [restoreSession, setRestoreSessionSignal] = createSignal(localStorage.getItem(RESTORE_KEY) !== "0");
function setRestoreSession(on: boolean) {
  localStorage.setItem(RESTORE_KEY, on ? "1" : "0");
  setRestoreSessionSignal(on);
}

function saveSession() {
  if (!sessionReady) return;
  const s: Session = { workspace: sessionPath, docs: openPaths(), active: activeInfo()?.path };
  localStorage.setItem(SESSION_KEY, JSON.stringify(s));
}

async function restoreLastSession() {
  try {
    const s: Session | null = JSON.parse(localStorage.getItem(SESSION_KEY) ?? "null");
    if (!restoreSession() || !s?.workspace) return;
    await loadWorkspace(s.workspace);
    for (const p of s.docs) await openDocument(p).catch(() => {});
    if (s.active) await openDocument(s.active).catch(() => {});
  } catch {
    // A moved/deleted workspace just means starting fresh.
  } finally {
    pruneEmptyGroups();
    sessionReady = true;
    saveSession();
  }
}

// Empty groups have no tab to close, so they'd be stuck. Drop them all, except the
// largest one while no editor exists (it's the editor area, kept so sizes don't shift).
function pruneEmptyGroups() {
  const empty = api.groups.filter((g) => g.panels.length === 0);
  if (!api.panels.some((p) => kindOf(p.id) === "editor")) {
    empty.sort((a, b) => b.width * b.height - a.width * a.height).shift();
  }
  for (const g of empty) api.removeGroup(g);
}

function resetLayout() {
  localStorage.removeItem(LAYOUT_KEY);
  const docs = openPaths();
  api.clear();
  defaultLayout(api);
  if (workspace()) api.getPanel("welcome")?.api.close();
  // After the dock's removal handlers have disposed the old document panels.
  setTimeout(() => docs.forEach((p) => void openDocument(p)), 0);
}

async function loadWorkspace(path: string) {
  // Tabs from the previous workspace don't belong to the new one.
  if (workspace() && !(await closeAllDocuments())) return workspace();
  clearNavHistory();
  setStatus(`Loading ${path}…`);
  setLoading(`Opening ${path}…`);
  // The Claude session belongs to the old workspace; the core stops it, and
  // the panel is reopened against the new one below, in the same group so the
  // layout's sizes survive. With no previous workspace there is no session, and
  // the panel's hint follows workspace() by itself.
  const claude = workspace() ? api.getPanel("claude") : undefined;
  const claudeGroup = claude?.group;
  if (claude) api.removePanel(claude, { removeEmptyGroup: false });
  try {
    const ws = await ipc.openWorkspace(path);
    resetRoots();
    setWorkspace(ws);
    sessionPath = path;
    saveSession();
    // The start page has done its job once something is open.
    // Keep its (editor) group so the restored layout's sizes don't shift.
    const welcome = api.getPanel("welcome");
    if (welcome) api.removePanel(welcome, { removeEmptyGroup: false });
    setStartupProject(ws.startup);
    setStatus("");
    refreshRecents();
    await nextFrame();
    await nextFrame(); // explorer rendered
    setLoading("Loading projects (IntelliSense)…");
    await waitForLsp(20000);
    return ws;
  } catch (e) {
    setStatus(`Could not open ${path}: ${e}`);
    throw e;
  } finally {
    setLoading(null);
    if (claude && !api.getPanel("claude")) {
      if (claudeGroup && api.groups.includes(claudeGroup))
        api.addPanel({ id: "claude", component: "claude", title: "Claude", position: { referenceGroup: claudeGroup } });
      else showPanel(api, "claude");
    }
    pruneEmptyGroups();
  }
}

async function pickWorkspace(directory: boolean) {
  const picked = await open(
    directory
      ? { directory: true, title: "Open folder" }
      : { title: "Open solution", filters: [{ name: "Solutions", extensions: ["sln", "slnx"] }] },
  );
  if (typeof picked === "string") await loadWorkspace(picked).catch(() => {});
}

// ------------------------------------------------------------------ panels

function solidPanel(view: () => unknown): IContentRenderer {
  const element = document.createElement("div");
  element.className = "panel-solid";
  return { element, init: () => void render(() => view() as never, element) };
}

function StartPage() {
  return (
    <div class="start-page">
      <div class="start-logo">Forge</div>
      <div class="start-sub">A lightweight IDE for .NET</div>
      <div class="start-actions">
        <button class="primary" onClick={() => void pickWorkspace(false)}>
          <Icon name="layers" /> Open a solution
        </button>
        <button onClick={() => void pickWorkspace(true)}>
          <Icon name="folder-open" /> Open a folder
        </button>
        <button onClick={openNewProject}>
          <Icon name="plus" /> New project
        </button>
      </div>
      <RecentList recents={recents} onOpen={(p) => void loadWorkspace(p).catch(() => {})} />
      <div class="start-keys">
        <div><kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>B</kbd> Build</div>
        <div><kbd>Ctrl</kbd>+<kbd>F5</kbd> Run startup project</div>
        <div><kbd>Ctrl</kbd>+<kbd>P</kbd> Search files</div>
        <div><kbd>Ctrl</kbd>+<kbd>S</kbd> Save</div>
      </div>
    </div>
  );
}

/** Start page. In S1 measure mode it hosts a Monaco editor instead, so the
 * harness measures time to the first painted editor frame. */
function welcomePanel(): IContentRenderer {
  const element = document.createElement("div");
  element.className = "panel-solid";
  return {
    element,
    init() {
      render(() => <StartPage />, element);
      void invoke<{ measure: boolean }>("perf_config").then(async (c) => {
        if (!c.measure) return;
        element.replaceChildren();
        element.className = "doc-editor";
        const editor = monaco.editor.create(element, { ...editorOptions, value: "// S1 measurement\n", language: "csharp" });
        mark("editor-created");
        await reportReady();
        await maybeRunMeasurement(monaco, editor);
      });
    },
  };
}


const PANELS: Record<string, { title: string; component: string; position?: (api: DockviewApi) => AddPanelOptions["position"] }> = {
  welcome: { title: "Start", component: "welcome" },
  solution: { title: "Solution", component: "solution", position: () => ({ direction: "left" }) },
  git: { title: "Git", component: "git" },
  npm: { title: "NPM Scripts", component: "npm" },
  terminal: { title: "Terminal", component: "terminal", position: () => ({ direction: "below" }) },
  output: { title: "Output", component: "output" },
  problems: { title: "Problems", component: "problems" },
  find: { title: "Find Results", component: "find", position: () => ({ direction: "below" }) },
  tests: { title: "Tests", component: "tests", position: () => ({ direction: "below" }) },
  locals: { title: "Locals", component: "locals", position: () => ({ direction: "below" }) },
  callstack: { title: "Call Stack", component: "callstack", position: () => ({ direction: "below" }) },
  watch: { title: "Watch", component: "watch", position: () => ({ direction: "below" }) },
  claude: { title: "Claude", component: "claude", position: () => ({ direction: "right" }) },
};

/** Open an npm script terminal tab beside the Terminal / Output group. */
function openScriptTab(id: string, title: string, ref: unknown) {
  const term = api.panels.find((p) => kindOf(p.id) === "terminal");
  api.addPanel({
    id,
    component: "npmterm",
    title,
    params: { ref },
    position: term ? { referencePanel: term.id, direction: "within" } : { direction: "below" },
  });
}

/** Siblings that share a group with each panel by default. */
const GROUP_OF: Record<string, string[]> = {
  solution: ["git", "npm"],
  git: ["solution", "npm"],
  npm: ["solution", "git"],
  terminal: ["output", "problems", "find"],
  output: ["terminal", "problems", "find"],
  problems: ["terminal", "output", "find"],
  find: ["output", "terminal", "problems"],
  tests: ["output", "terminal", "problems", "find"],
  locals: ["callstack", "watch", "output", "terminal", "problems", "find"],
  callstack: ["locals", "watch", "output", "terminal", "problems", "find"],
  watch: ["locals", "callstack", "output", "terminal", "problems", "find"],
};

function showPanel(api: DockviewApi, id: string) {
  if (id === "goto") return openGoTo();
  const existing = api.getPanel(id);
  if (existing) {
    existing.api.setActive();
  } else {
    const def = PANELS[id];
    const sibling = (GROUP_OF[id] ?? []).map((s) => api.getPanel(s)).find(Boolean);
    const kind = kindOf(id);
    const remembered = placementFor(kind);
    api.addPanel({
      id,
      component: def.component,
      title: def.title,
      position: remembered ?? (sibling ? { referencePanel: sibling.id, direction: "within" } : def.position?.(api)),
    });
  }
  setActivePanel(id);
  if (id === "solution") setTimeout(() => document.getElementById("explorer-search")?.focus(), 0);
  if (id === "find") setTimeout(() => document.getElementById("find-input")?.focus(), 30);
}

function defaultLayout(api: DockviewApi) {
  api.addPanel({ id: "welcome", component: "welcome", title: "Start" });
  api.addPanel({ id: "solution", component: "solution", title: "Solution", position: { referencePanel: "welcome", direction: "left" }, initialWidth: 300 });
  api.addPanel({ id: "git", component: "git", title: "Git", position: { referencePanel: "solution", direction: "within" }, inactive: true });
  api.addPanel({ id: "claude", component: "claude", title: "Claude", position: { referencePanel: "welcome", direction: "right" }, initialWidth: 460 });
  api.addPanel({ id: "terminal", component: "terminal", title: "Terminal", position: { referencePanel: "welcome", direction: "below" }, initialHeight: 230 });
  api.addPanel({ id: "output", component: "output", title: "Output", position: { referencePanel: "terminal", direction: "within" } });
  api.addPanel({ id: "problems", component: "problems", title: "Problems", position: { referencePanel: "terminal", direction: "within" }, inactive: true });
}

// ------------------------------------------------------------------ shell

let api!: DockviewApi;
const actions: ShellActions = {
  openWorkspace: (dir) => void pickWorkspace(dir),
  openPath: (p) => void loadWorkspace(p).catch(() => {}),
  clearRecent: () => void invoke("recent_clear").then(refreshRecents),
  showShortcuts: openShortcuts,
  newProject: openNewProject,
  addExistingProject: () => void addExistingProject(),
  manageNuget: () => openNuget(),
  checkUpdates: () => void checkForUpdates(true),
  resetLayout,
  restoreSession,
  setRestoreSession,
  showPanel: (id) => showPanel(api, id),
  saveActive: () => {
    const p = activeInfo()?.path;
    if (p) void documentsTestApi.save(p);
  },
  saveAll: () => void saveAllDocuments(),
};

refreshRecents();
requestAnimationFrame(() => requestAnimationFrame(() => document.getElementById("splash")?.remove()));
render(() => <TopBar workspace={workspace} status={status} actions={actions} recents={recents} />, document.getElementById("topbar")!);
const overlayHost = document.createElement("div");
document.body.append(overlayHost);
render(() => <LoadingOverlay message={loading} />, overlayHost);
render(() => <LspConsentBar />, document.getElementById("infobar")!);
render(() => <ActivityBar active={activePanel} actions={actions} />, document.getElementById("activity")!);
render(() => <StatusBar workspace={workspace} onRepo={() => actions.showPanel("git")} />, document.getElementById("statusbar")!);

api = createDockview(document.getElementById("dock")!, {
  theme: { name: "forge", className: "forge-dock" },
  createComponent: (options) => {
    const doc = documentComponents[options.name as keyof typeof documentComponents];
    if (doc) return doc();
    switch (options.name) {
      case "welcome":
        return welcomePanel();
      case "solution":
        return solidPanel(() => (
          <Explorer
            workspace={workspace}
            status={status}
            onOpen={(d) => void pickWorkspace(d)}
            recents={recents}
            onOpenPath={(p) => void loadWorkspace(p).catch(() => {})}
          />
        ));
      case "git":
        return solidPanel(() => <GitPanel workspace={workspace} />);
      case "terminal":
        return shellPanel();
      case "claude":
        return claudePanel();
      case "problems":
        return solidPanel(() => <ProblemsPanel />);
      case "find":
        return solidPanel(() => <FindPanel />);
      case "npm":
        return solidPanel(() => <NpmPanel workspaceRoot={() => workspace()?.root} />);
      case "npmterm":
        return scriptPanel();
      case "runout":
        return runOutputPanel();
      case "tests":
        return solidPanel(() => <TestsPanel workspaceKey={() => workspace()?.root} />);
      case "locals":
        return solidPanel(() => <LocalsPanel />);
      case "callstack":
        return solidPanel(() => <CallStackPanel />);
      case "watch":
        return solidPanel(() => <WatchPanel />);
      default:
        return solidPanel(() => <OutputPanel />);
    }
  },
  createTabComponent: (options) => documentTabs[options.name as keyof typeof documentTabs]?.(),
});
initPlacement(api);
initShortcuts();
initDocuments(api);
initLsp();
initCodeLens();
initEditorCommands();
initNavHistory();
initGoTo(() => workspace()?.root);
initProjects({
  workspace,
  // After the project set changed: re-read the solution tree (this also
  // restarts the language server against the new projects). With no workspace
  // yet, open the new project's folder.
  reload: async (created) => {
    const ws = workspace();
    if (!ws) return created ? loadWorkspace(created.replace(/[\\/][^\\/]*$/, "")).catch(() => {}) : undefined;
    const fresh = await ipc.openWorkspace(ws.tree.kind === "dir" ? ws.root : (ws.solution ?? ws.root));
    setWorkspace(fresh);
    return fresh;
  },
  refreshView: async () => {
    const ws = workspace();
    if (!ws) return;
    const fresh = await ipc.refreshWorkspaceView(ws.tree.kind === "dir" ? ws.root : (ws.solution ?? ws.root)).catch(() => undefined);
    if (fresh) setWorkspace(fresh);
  },
});
// A git branch switch re-discovered the workspace: refresh it in place (no
// document/nav/watcher reset) and re-discover tests for the new branch.
void listen<Workspace>("workspace-reloaded", (e) => {
  if (workspace()?.root !== e.payload.root) return;
  setWorkspace(e.payload);
  void refreshTests();
});
// Window title: "Forge - <solution or folder name>".
createRoot(() =>
  createEffect(() => {
    const p = workspace()?.solution ?? workspace()?.root;
    const name = p?.split(/[\\/]/).filter(Boolean).pop()?.replace(/\.slnx?$/i, "");
    const title = name ? `Forge - ${name}` : "Forge";
    document.title = title;
    void getCurrentWindow().setTitle(title).catch(() => {});
  }),
);
initGit(() => workspace()?.root);
initWorktrees(
  () => workspace()?.solution ?? workspace()?.root,
  (path) => loadWorkspace(path),
);
initFind(() => workspace()?.root, () => showPanel(api, "find"));
initTests(() => workspace()?.root, () => activeSolution() ?? undefined, () => showPanel(api, "tests"));
setPanelActivator((id) => api.getPanel(id)?.api.setActive());
initNpm({ openTab: (id, title, ref) => openScriptTab(id, title, ref), activate: (id) => api.getPanel(id)?.api.setActive() });
initRunTabs({
  open: (id, title, key) => {
    const term = api.panels.find((p) => kindOf(p.id) === "terminal");
    api.addPanel({ id, component: "runout", title, params: { key }, position: term ? { referencePanel: term.id, direction: "within" } : { direction: "below" } });
  },
  activate: (id) => api.getPanel(id)?.api.setActive(),
});
initDebug({
  showPanels: () => {
    showPanel(api, "callstack");
    showPanel(api, "watch");
    showPanel(api, "locals");
  },
});
api.onDidActivePanelChange((e) => e.panel && PANELS[e.panel.id] && setActivePanel(e.panel.id));

const saved = localStorage.getItem(LAYOUT_KEY);
// Document buffers don't survive a restart. Strip their panels from the saved layout
// (keeping the now-empty groups) rather than closing them after fromJSON, which would
// remove the groups and re-proportion every sibling's size.
function withoutDocuments(layout: any) {
  const isDoc = (id: string) => /^(doc|diff|terminal-npm):/.test(id);
  for (const id of Object.keys(layout.panels ?? {})) if (isDoc(id)) delete layout.panels[id];
  const walk = (node: any) => {
    if (node.type === "leaf") {
      node.data.views = node.data.views.filter((v: string) => !isDoc(v));
      if (!node.data.views.includes(node.data.activeView)) node.data.activeView = node.data.views[0];
    } else node.data.forEach(walk);
  };
  walk(layout.grid.root);
  return layout;
}
let restoring = true;
try {
  if (saved) api.fromJSON(withoutDocuments(JSON.parse(saved)));
  else defaultLayout(api);
  if (!api.getPanel("welcome") && !api.panels.some((p) => p.id.startsWith("doc:"))) showPanel(api, "welcome");
} catch {
  api.clear();
  defaultLayout(api);
}
restoring = false;
api.onDidLayoutChange(() => {
  // Skip the layout churn while the window/container is still settling at start-up.
  if (!restoring) localStorage.setItem(LAYOUT_KEY, JSON.stringify(api.toJSON()));
  saveSession();
});
window.addEventListener("beforeunload", saveSession);
void restoreLastSession();
setTimeout(() => void checkForUpdates(false), 5000);

// VS-style global shortcuts (capture phase so the editor can't swallow them).
let chordK = false;
let chordR = false;
for (const [keys, title] of [
  ["Ctrl+Shift+B", "Build"],
  ["Ctrl+F5", "Run startup project"],
  ["Shift+F5", "Stop running / debugging"],
  ["F5", "Start debugging / Continue"],
  ["F10", "Debug: Step over"],
  ["F11", "Debug: Step into"],
  ["Shift+F11", "Debug: Step out"],
  ["Ctrl+T", "Go to All"],
  ["Ctrl+P", "Go to All (search files)"],
  ["Ctrl+Shift+F", "Find in Files"],
  ["Ctrl+Shift+H", "Replace in Files"],
  ["Ctrl+S", "Save"],
  ["Ctrl+Shift+S", "Save All"],
  ["Ctrl+K, Ctrl+S", "Keyboard Shortcuts"],
  ["Ctrl+R, A", "Run All Tests"],
])
  registerShortcut({ keys, title, category: "Forge" });

window.addEventListener(
  "keydown",
  (e) => {
    const ctrl = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();
    if (chordK && ctrl && key === "s") {
      chordK = false;
      e.preventDefault();
      e.stopPropagation();
      openShortcuts();
      return;
    }
    if (chordR && !ctrl && !e.altKey && !e.shiftKey && key === "a") {
      chordR = false;
      e.preventDefault();
      e.stopPropagation();
      void runAllTests();
      return;
    }
    // Ctrl+R, T: run the test / class / file tests at the caret.
    if (chordR && !e.altKey && !e.shiftKey && key === "t") {
      chordR = false;
      e.preventDefault();
      e.stopPropagation();
      void runTestsAtCaret();
      return;
    }
    // Ctrl+R, Ctrl+R (or Ctrl+R, R): rename the symbol at the caret (Visual Studio).
    if (chordR && !e.altKey && !e.shiftKey && key === "r") {
      chordR = false;
      e.preventDefault();
      e.stopPropagation();
      renameAtCaret();
      return;
    }
    chordR = ctrl && !e.shiftKey && !e.altKey && key === "r";
    // Ctrl+R would reload the webview; it is the first key of the Run Tests and Rename chords.
    if (chordR) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    chordK = ctrl && !e.shiftKey && !e.altKey && key === "k";
    const buildTarget = activeSolution() ?? dotnetStartup();
    const handled = () => (e.preventDefault(), e.stopPropagation());
    if (handleDebugKey(e, startupProject())) {
      handled();
    } else if (ctrl && e.shiftKey && !e.altKey && key === "s") {
      handled();
      void saveAllDocuments();
    } else if (ctrl && e.shiftKey && key === "b" && buildTarget) {
      handled();
      void startBuild(buildTarget);
    } else if (ctrl && e.key === "F5" && runShortcut()) {
      handled();
    } else if (e.shiftKey && e.key === "F5" && (stopShortcut() || (running() && (stop(), true)))) {
      handled();
    } else if (ctrl && !e.shiftKey && !e.altKey && (key === "t" || key === "," || key === "p")) {
      // Go to All (Visual Studio: Ctrl+T / Ctrl+,).
      handled();
      openGoTo();
    } else if (ctrl && e.shiftKey && key === "f") {
      handled();
      openFind(false);
    } else if (ctrl && e.shiftKey && key === "h") {
      handled();
      openFind(true);
    }
  },
  true,
);

/** Debug probe: colour the current theme assigns to semantic token types. */
function themeProbe(types: string[]) {
  const th = StandaloneServices.get(IStandaloneThemeService).getColorTheme();
  const map = th.tokenTheme.getColorMap();
  return {
    theme: th.themeName,
    out: types.map((t) => {
      const s = th.getTokenStyleMetadata(t, [], "csharp");
      return t + "=" + (s?.foreground ? `${s.foreground}:${String(map[s.foreground])}` : "none");
    }),
    mtk: [...document.styleSheets]
      .flatMap((sh) => {
        try {
          return [...sh.cssRules].map((r) => r.cssText);
        } catch {
          return [];
        }
      })
      .filter((c) => /^\.mtk(4[0-9]|[0-9]|1[0-9]) /.test(c))
      .slice(0, 50),
  };
}

// End-to-end test hooks (ui/tests/*.mjs drive these over CDP).
Object.assign(window, {
  __forgeTest: {
    openWorkspace: loadWorkspace,
    openDocument,
    showPanel: (id: string) => showPanel(api, id),
    /** Dockview operations for ui/tests/panels.mjs. */
    dock: {
      panels: () => api.panels.map((p) => ({ id: p.id, group: p.group.id, active: p.api.isActive })),
      has: (id: string) => !!api.getPanel(id),
      /** Move a panel into a new group to the right of its own (split right). */
      splitRight: (id: string) => {
        const p = api.getPanel(id)!;
        p.api.moveTo({ group: p.group, position: "right" });
      },
      /** Move a panel back into the group of another panel. */
      moveInto: (id: string, otherId: string) => {
        api.getPanel(id)!.api.moveTo({ group: api.getPanel(otherId)!.group, position: "center" });
      },
      close: (id: string) => api.getPanel(id)?.api.close(),
    },
    docs: documentsTestApi,
    build: buildTestApi,
    debug: debugTestApi,
    tokenize: (text: string, lang: string) => monaco.editor.tokenize(text, lang),
    lspStatus: () => lspStatus(),
    lspConsent: (accept: boolean) => lspConsent(accept),
    lspDebug: () => ({ ...lspDebug }),
    themeProbe,
    find: findTestApi,
    openGoTo,
    cleanup: (path: string) => {
      const d = documentsTestApi.find(path);
      const ed = d && [...d.editors][0];
      return ed ? cleanupDocument(ed) : Promise.resolve("no editor");
    },
    markers: (owner: string) =>
      monaco.editor
        .getModelMarkers({ owner })
        .map((m) => ({ code: m.code, message: m.message, resource: m.resource.fsPath, line: m.startLineNumber })),
  },
});
