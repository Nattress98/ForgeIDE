import { createDockview, themeDark, type DockviewApi, type IContentRenderer } from "dockview-core";
import { open } from "@tauri-apps/plugin-dialog";
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { monaco } from "./monaco";
import { mark, maybeRunMeasurement, reportReady } from "./perf";
import { documentComponents, documentTabs, documentsTestApi, initDocuments, openDocument } from "./documents";
import { Explorer } from "./explorer";
import { ipc, type TreeNode, type Workspace } from "./ipc";
import {
  OutputPanel,
  ProblemsPanel,
  configuration,
  running,
  setConfiguration,
  setPanelActivator,
  setStartupProject,
  startBuild,
  startRun,
  startupProject,
  stop,
  buildTestApi,
} from "./buildui";
import "./styles.css";

// Records whether the embedded bundle or a dev server is being measured.
mark(`ui-modules-loaded (${location.origin})`);

const LAYOUT_KEY = "forge.layout.v3";

const WELCOME = `// Welcome to Forge.
//
// Open a folder or a .sln / .slnx with the toolbar above.
// Files open in tabs; Ctrl+S saves. Changes made on disk (e.g. by Claude Code,
// git or another editor) reload automatically when you have no unsaved edits,
// and show a conflict prompt when you do.
`;

const [workspace, setWorkspace] = createSignal<Workspace>();
const [status, setStatus] = createSignal("");

async function openWorkspace(directory: boolean) {
  const picked = await open(
    directory
      ? { directory: true, title: "Open folder" }
      : { title: "Open solution", filters: [{ name: "Solutions", extensions: ["sln", "slnx"] }] },
  );
  if (typeof picked !== "string") return;
  setStatus(`Loading ${picked}…`);
  try {
    const ws = await ipc.openWorkspace(picked);
    setWorkspace(ws);
    setStartupProject(firstRunnable(ws.tree));
    setStatus("");
  } catch (e) {
    setWorkspace(undefined);
    setStatus(`Could not open ${picked}: ${e}`);
  }
}

/** First project in the tree (default startup project). */
function firstRunnable(n: TreeNode): string | null {
  if (n.kind === "project" && n.path && !n.missing) return n.path;
  for (const c of n.children) {
    const p = firstRunnable(c);
    if (p) return p;
  }
  return null;
}

/** Build the solution if there is one, else the startup project. */
const buildTarget = () => workspace()?.solution ?? startupProject();
const shortName = (p: string | null) => (p ? (p.split(/[\\/]/).pop() ?? p).replace(/\.\w+proj$/, "") : "none");

function Toolbar() {
  return (
    <div class="toolbar">
      <span class="brand">Forge</span>
      <button onClick={() => void openWorkspace(true)}>Open Folder…</button>
      <button onClick={() => void openWorkspace(false)}>Open Solution…</button>
      <span class="sep" />
      <select value={configuration()} onChange={(e) => setConfiguration(e.currentTarget.value)}>
        <option>Debug</option>
        <option>Release</option>
      </select>
      <button disabled={!buildTarget() || !!running()} onClick={() => void startBuild(buildTarget()!)}>
        Build
      </button>
      <button
        disabled={!startupProject() || !!running()}
        onClick={() => void startRun(startupProject()!)}
        title="Run the startup project (click a project in Solution Explorer to choose)"
      >
        ▶ Run {shortName(startupProject())}
      </button>
      <button disabled={!running()} onClick={stop}>
        ■ Stop
      </button>
      <span class="status">{status()}</span>
    </div>
  );
}

function welcomePanel(): IContentRenderer {
  const element = document.createElement("div");
  element.className = "doc-editor";
  return {
    element,
    init() {
      // Defer until dockview has attached and sized the element.
      queueMicrotask(async () => {
        const editor = monaco.editor.create(element, {
          value: WELCOME,
          language: "csharp",
          theme: "vs-dark",
          automaticLayout: true,
          fontSize: 13,
          minimap: { enabled: false },
        });
        mark("editor-created");
        await reportReady();
        await maybeRunMeasurement(monaco, editor);
      });
    },
  };
}

function solidPanel(view: () => unknown): IContentRenderer {
  const element = document.createElement("div");
  element.className = "panel-solid";
  return {
    element,
    init() {
      render(() => view() as never, element);
    },
  };
}

function defaultLayout(api: DockviewApi) {
  api.addPanel({ id: "welcome", component: "welcome", title: "Welcome" });
  api.addPanel({
    id: "explorer",
    component: "explorer",
    title: "Solution Explorer",
    position: { referencePanel: "welcome", direction: "left" },
    initialWidth: 280,
  });
  api.addPanel({
    id: "output",
    component: "output",
    title: "Output",
    position: { referencePanel: "welcome", direction: "below" },
    initialHeight: 180,
  });
  api.addPanel({
    id: "problems",
    component: "problems",
    title: "Problems",
    position: { referencePanel: "output", direction: "within" },
  });
}

render(() => <Toolbar />, document.getElementById("toolbar")!);

const api = createDockview(document.getElementById("dock")!, {
  theme: themeDark,
  createComponent: (options) => {
    const doc = documentComponents[options.name as keyof typeof documentComponents];
    if (doc) return doc();
    switch (options.name) {
      case "welcome":
        return welcomePanel();
      case "explorer":
        return solidPanel(() => <Explorer workspace={workspace} status={status} />);
      case "problems":
        return solidPanel(() => <ProblemsPanel />);
      default:
        return solidPanel(() => <OutputPanel />);
    }
  },
  createTabComponent: (options) => documentTabs[options.name as keyof typeof documentTabs]?.(),
});
initDocuments(api);
setPanelActivator((id) => api.getPanel(id)?.api.setActive());

const saved = localStorage.getItem(LAYOUT_KEY);
try {
  if (saved) api.fromJSON(JSON.parse(saved));
  else defaultLayout(api);
  // Document buffers don't survive a restart; drop their restored panels.
  for (const p of [...api.panels]) if (/^(doc|diff):/.test(p.id)) p.api.close();
  if (!api.getPanel("welcome")) defaultLayout(api);
} catch {
  api.clear();
  defaultLayout(api);
}
api.onDidLayoutChange(() => localStorage.setItem(LAYOUT_KEY, JSON.stringify(api.toJSON())));

// End-to-end test hooks (ui/tests/smoke.mjs drives these over CDP).
Object.assign(window, {
  __forgeTest: {
    openWorkspace: async (path: string) => {
      const ws = await ipc.openWorkspace(path);
      setWorkspace(ws);
      return ws;
    },
    openDocument,
    docs: documentsTestApi,
    build: buildTestApi,
  },
});
