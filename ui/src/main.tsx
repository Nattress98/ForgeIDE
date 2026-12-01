import "./vendor/dockview.css";
import { createDockview, type AddPanelOptions, type DockviewApi, type IContentRenderer } from "dockview-core";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { monaco } from "./monaco";
import "./json";
// @ts-expect-error internal Monaco module (debug probe for e2e tests only)
import { StandaloneServices } from "monaco-esm/editor/standalone/browser/standaloneServices.js";
// @ts-expect-error internal Monaco module (debug probe for e2e tests only)
import { IStandaloneThemeService } from "monaco-esm/editor/standalone/common/standaloneTheme.js";
import { mark, maybeRunMeasurement, reportReady } from "./perf";
import { activeInfo, documentComponents, documentTabs, documentsTestApi, initDocuments, openDocument } from "./documents";
import { Explorer } from "./explorer";
import { ipc, type TreeNode, type Workspace } from "./ipc";
import {
  OutputPanel,
  ProblemsPanel,
  buildTestApi,
  running,
  setPanelActivator,
  setStartupProject,
  startBuild,
  startRun,
  startupProject,
  stop,
} from "./buildui";
import { CallStackPanel, LocalsPanel, WatchPanel, debugTestApi, handleDebugKey, initDebug } from "./debugui";
import { claudePanel, setTerminalWorkspace, shellPanel } from "./terminal";
import { ActivityBar, LspConsentBar, StatusBar, TopBar, type ShellActions } from "./shell";
import { cleanupDocument, initLsp, lspConsent, lspDebug, lspStatus } from "./lsp";
import { initEditorCommands } from "./commands";
import { initGoTo, openGoTo } from "./goto";
import { FindPanel, findTestApi, initFind, openFind } from "./findpanel";
import { applyTheme, editorOptions, theme } from "./theme";
import { Icon } from "./icon";
import "./styles.css";

// Records whether the embedded bundle or a dev server is being measured.
mark(`ui-modules-loaded (${location.origin})`);

const LAYOUT_KEY = "forge.layout.v4";

const [workspace, setWorkspace] = createSignal<Workspace>();
const [status, setStatus] = createSignal("");
const [activePanel, setActivePanel] = createSignal<string>();
setTerminalWorkspace(() => workspace()?.root);
applyTheme(theme());

function firstProject(n: TreeNode): string | null {
  if (n.kind === "project" && n.path && !n.missing) return n.path;
  for (const c of n.children) {
    const p = firstProject(c);
    if (p) return p;
  }
  return null;
}

async function loadWorkspace(path: string) {
  setStatus(`Loading ${path}…`);
  try {
    const ws = await ipc.openWorkspace(path);
    setWorkspace(ws);
    setStartupProject(firstProject(ws.tree));
    setStatus("");
    return ws;
  } catch (e) {
    setStatus(`Could not open ${path}: ${e}`);
    throw e;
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
      </div>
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

const placeholder = (text: string) => () => solidPanel(() => <div class="placeholder centered">{text}</div>);

const PANELS: Record<string, { title: string; component: string; position?: (api: DockviewApi) => AddPanelOptions["position"] }> = {
  welcome: { title: "Start", component: "welcome" },
  solution: { title: "Solution", component: "solution", position: () => ({ direction: "left" }) },
  git: { title: "Git", component: "git" },
  terminal: { title: "Terminal", component: "terminal", position: () => ({ direction: "below" }) },
  output: { title: "Output", component: "output" },
  problems: { title: "Problems", component: "problems" },
  find: { title: "Find Results", component: "find", position: () => ({ direction: "below" }) },
  locals: { title: "Locals", component: "locals", position: () => ({ direction: "below" }) },
  callstack: { title: "Call Stack", component: "callstack", position: () => ({ direction: "below" }) },
  watch: { title: "Watch", component: "watch", position: () => ({ direction: "below" }) },
  claude: { title: "Claude", component: "claude", position: () => ({ direction: "right" }) },
};

/** Siblings that share a group with each panel by default. */
const GROUP_OF: Record<string, string[]> = {
  solution: ["git"],
  git: ["solution"],
  terminal: ["output", "problems", "find"],
  output: ["terminal", "problems", "find"],
  problems: ["terminal", "output", "find"],
  find: ["output", "terminal", "problems"],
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
    api.addPanel({
      id,
      component: def.component,
      title: def.title,
      position: sibling ? { referencePanel: sibling.id, direction: "within" } : def.position?.(api),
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
  showPanel: (id) => showPanel(api, id),
  saveActive: () => {
    const p = activeInfo()?.path;
    if (p) void documentsTestApi.save(p);
  },
};

render(() => <TopBar workspace={workspace} status={status} actions={actions} />, document.getElementById("topbar")!);
render(() => <LspConsentBar />, document.getElementById("infobar")!);
render(() => <ActivityBar active={activePanel} actions={actions} />, document.getElementById("activity")!);
render(() => <StatusBar workspace={workspace} />, document.getElementById("statusbar")!);

api = createDockview(document.getElementById("dock")!, {
  theme: { name: "forge", className: "forge-dock" },
  createComponent: (options) => {
    const doc = documentComponents[options.name as keyof typeof documentComponents];
    if (doc) return doc();
    switch (options.name) {
      case "welcome":
        return welcomePanel();
      case "solution":
        return solidPanel(() => <Explorer workspace={workspace} status={status} onOpen={(d) => void pickWorkspace(d)} />);
      case "git":
        return placeholder("Git integration arrives in a later slice (status, diff, stage, commit, branches).")();
      case "terminal":
        return shellPanel();
      case "claude":
        return claudePanel();
      case "problems":
        return solidPanel(() => <ProblemsPanel />);
      case "find":
        return solidPanel(() => <FindPanel />);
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
initDocuments(api);
initLsp();
initEditorCommands();
initGoTo(() => workspace()?.root);
initFind(() => workspace()?.root, () => showPanel(api, "find"));
setPanelActivator((id) => api.getPanel(id)?.api.setActive());
initDebug({
  showPanels: () => {
    showPanel(api, "callstack");
    showPanel(api, "watch");
    showPanel(api, "locals");
  },
});
api.onDidActivePanelChange((e) => e.panel && PANELS[e.panel.id] && setActivePanel(e.panel.id));

const saved = localStorage.getItem(LAYOUT_KEY);
try {
  if (saved) api.fromJSON(JSON.parse(saved));
  else defaultLayout(api);
  // Document buffers don't survive a restart; drop their restored panels.
  for (const p of [...api.panels]) if (/^(doc|diff):/.test(p.id)) p.api.close();
  if (!api.getPanel("welcome") && !api.panels.some((p) => p.id.startsWith("doc:"))) showPanel(api, "welcome");
} catch {
  api.clear();
  defaultLayout(api);
}
api.onDidLayoutChange(() => localStorage.setItem(LAYOUT_KEY, JSON.stringify(api.toJSON())));

// VS-style global shortcuts (capture phase so the editor can't swallow them).
window.addEventListener(
  "keydown",
  (e) => {
    const ctrl = e.ctrlKey || e.metaKey;
    const key = e.key.toLowerCase();
    const buildTarget = workspace()?.solution ?? startupProject();
    const handled = () => (e.preventDefault(), e.stopPropagation());
    if (handleDebugKey(e, startupProject())) {
      handled();
    } else if (ctrl && e.shiftKey && key === "b" && buildTarget) {
      handled();
      void startBuild(buildTarget);
    } else if (ctrl && e.key === "F5" && startupProject() && !running()) {
      handled();
      void startRun(startupProject()!);
    } else if (e.shiftKey && e.key === "F5" && running()) {
      handled();
      stop();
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
