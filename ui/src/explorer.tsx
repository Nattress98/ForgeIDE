// Solution Explorer: solution folders and projects from the Rust workspace
// model; project contents listed lazily from disk and refreshed on
// `fs-changed` events (files added/removed/renamed by Claude, git, ...).
// A search box switches to a flat, ranked file-name search (like VS's
// "Go to File").
import { listen } from "@tauri-apps/api/event";
import { For, Show, createEffect, createResource, createSignal, onCleanup, type Accessor } from "solid-js";
import { ipc, type DirEntry, type RootInfo, type Support, type TreeNode, type Workspace } from "./ipc";
import { reveal, revealInTree, setShowAllFiles, showAllFiles } from "./roots";
import { activeInfo, openDocument } from "./documents";
import { setStartupProject, startupProject } from "./buildui";
import { iconFor } from "./icons";
import { Icon } from "./icon";
import { RecentList, type RecentEntry } from "./shell";
import { gitLetters } from "./gitpanel";
import { addExistingProject, hideFromProjects, openNewProject, openNuget, showContextMenu, type MenuItem } from "./projects";
import { toast } from "./commands";
import { isTestProject, runTestsForProject } from "./testui";
import { hasNodeTest, runNodeTests } from "./npm";

const norm = (p: string) => p.replace(/\\/g, "/").toLowerCase();

// Expansion state keyed by a stable path-based key (not object identity), so a
// tree rebuilt from fresh data (branch switch, .forgeignore) stays expanded.
const expanded = new Map<string, boolean>();
function useOpen(key: string, dflt: boolean) {
  const [open, set] = createSignal(expanded.get(key) ?? dflt);
  return [
    open,
    (v: boolean) => {
      expanded.set(key, v);
      set(v);
    },
  ] as const;
}

// Bumped per directory path when its listing may have changed.
const [fsTick, setFsTick] = createSignal(new Map<string, number>());
void listen<{ paths: string[] }>("fs-changed", (e) => {
  const next = new Map(fsTick());
  for (const p of e.payload.paths) {
    const parent = norm(p.replace(/[\\/][^\\/]*$/, ""));
    next.set(parent, (next.get(parent) ?? 0) + 1);
  }
  setFsTick(next);
});

// SLICE-13: project / solution actions (context menu + hover buttons).
const solutionItems = (): MenuItem[] => [
  { label: "New Project…", run: openNewProject },
  { label: "Add Existing Project…", run: () => void addExistingProject() },
];
/** Visual Studio "Manage User Secrets": ensure UserSecretsId + secrets.json, then open it in the editor. */
async function manageUserSecrets(project: string) {
  try {
    await openDocument(await ipc.userSecretsOpen(project));
  } catch (e) {
    toast(`Manage User Secrets failed: ${String(e).split("\n")[0]}`);
  }
}
const projectItems = (path: string): MenuItem[] => [
  ...(isTestProject(path) ? [{ label: "Run Tests", run: () => void runTestsForProject(path) }] : []),
  { label: "Manage NuGet Packages…", run: () => openNuget(path) },
  ...(/\.csproj$/i.test(path)
    ? [
        { label: "Manage User Secrets", run: () => void manageUserSecrets(path) },
      ]
    : []),
  ...solutionItems(),
  { label: "Hide from Projects view", run: () => void hideFromProjects(path, false) },
];
/** Menu for a detected root in the Projects section (C# solution or Node package). */
async function rootItems(r: RootInfo): Promise<MenuItem[]> {
  const hide: MenuItem = { label: "Hide from Projects view", run: () => void hideFromProjects(r.path, r.kind === "node") };
  if (r.kind === "dotnet") return [...solutionItems(), hide];
  const tests: MenuItem[] = (await hasNodeTest(r.path)) ? [{ label: "Run Tests (npm test)", run: () => void runNodeTests(r.path) }] : [];
  return [...tests, hide];
}
function HoverButtons(props: { items: { icon: "plus" | "package"; title: string; run: () => void }[] }) {
  return (
    <span class="row-actions">
      <For each={props.items}>
        {(i) => (
          <button class="icon-btn" title={i.title} onClick={(e) => (e.stopPropagation(), i.run())}>
            <Icon name={i.icon} />
          </button>
        )}
      </For>
    </span>
  );
}

const indent = (depth: number) => ({ "padding-left": `${depth * 12 + 6}px` });

function FileIcon(props: { name: string }) {
  const i = iconFor(props.name);
  return "badge" in i ? (
    <span class={`fi fi-badge ${i.cls}`}>{i.badge}</span>
  ) : (
    <Icon name={i.icon} class={`fi ${i.cls ?? ""}`} />
  );
}

function Chevron(props: { open: boolean; visible?: boolean }) {
  return (
    <span class="chev" style={{ visibility: props.visible === false ? "hidden" : "visible" }}>
      <Icon name={props.open ? "chevron-down" : "chevron-right"} />
    </span>
  );
}

function DirListing(props: { dir: string; depth: number }) {
  const [entries, setEntries] = createSignal<DirEntry[]>([]);
  const [error, setError] = createSignal<string>();
  createEffect(() => {
    fsTick().get(norm(props.dir));
    ipc
      .listDir(props.dir)
      .then((e) => (setEntries(e), setError(undefined)))
      .catch((e) => setError(String(e)));
  });
  return (
    <>
      <Show when={error()}>
        <div class="tree-row muted" style={indent(props.depth)}>
          {error()}
        </div>
      </Show>
      <For each={entries()}>{(e) => <EntryRow entry={e} depth={props.depth} />}</For>
    </>
  );
}

function EntryRow(props: { entry: DirEntry; depth: number }) {
  const [open, setOpen] = useOpen("e|" + norm(props.entry.path), false);
  let rowEl: HTMLDivElement | undefined;
  // "Reveal in tree": expand ancestors of the revealed path; highlight and scroll to the target.
  const [flash, setFlash] = createSignal(false);
  createEffect(() => {
    const r = reveal();
    if (!r) return;
    const target = norm(r.path);
    const mine = norm(props.entry.path);
    if (props.entry.isDir && target.startsWith(mine + "/")) setOpen(true);
    else if (target === mine) {
      setFlash(true);
      setTimeout(() => rowEl?.scrollIntoView({ block: "center" }), 0);
      setTimeout(() => setFlash(false), 1800);
    }
  });
  const active = () => !props.entry.isDir && activeInfo()?.path && norm(activeInfo()!.path) === norm(props.entry.path);
  // A solution file in a folder workspace expands in place into its projects.
  const isSln = !props.entry.isDir && /\.slnx?$/i.test(props.entry.name);
  const isProj = !props.entry.isDir && /\.(cs|vb|fs)proj$/i.test(props.entry.name);
  const [sln] = createResource(() => isSln && open() && props.entry.path, (p) => ipc.solutionTree(p).catch(() => undefined));
  const click = () => {
    if (props.entry.isDir || isSln) setOpen(!open());
    else void openDocument(props.entry.path);
    if (isProj) setStartupProject(props.entry.path);
  };
  return (
    <>
      <div
        ref={rowEl}
        class={`tree-row ${active() ? "active" : ""} ${flash() ? "flash" : ""}`}
        style={indent(props.depth)}
        onClick={click}
        onDblClick={() => isSln && void openDocument(props.entry.path)}
        onContextMenu={(e) => (isSln || isProj) && showContextMenu(e, isProj ? projectItems(props.entry.path) : solutionItems())}
        title={isSln ? `${props.entry.path}\nClick: expand projects · Double-click: open file` : props.entry.path}
      >
        <Chevron open={open()} visible={props.entry.isDir || isSln} />
        <Show when={props.entry.isDir} fallback={<FileIcon name={props.entry.name} />}>
          <Icon name={open() ? "folder-open" : "folder"} class="fi fi-folder" />
        </Show>
        <span class="tree-label">{props.entry.name}</span>
        <Show when={isProj}>
          <HoverButtons items={[{ icon: "package", title: "Manage NuGet Packages…", run: () => openNuget(props.entry.path) }]} />
        </Show>
        <Show when={isSln}>
          <HoverButtons items={[{ icon: "plus", title: "New Project…", run: openNewProject }]} />
        </Show>
        <Show when={!props.entry.isDir && gitLetters().get(norm(props.entry.path))}>{(l) => <span class={`git-letter git-${l()}`}>{l()}</span>}</Show>
      </div>
      <Show when={props.entry.isDir && open()}>
        <DirListing dir={props.entry.path} depth={props.depth + 1} />
      </Show>
      <Show when={isSln && open() && sln()}>
        <For each={sln()!.children}>{(c) => <NodeRow node={c} depth={props.depth + 1} pkey={"e|" + norm(props.entry.path)} />}</For>
      </Show>
    </>
  );
}

function supportBadge(s: Support | null) {
  if (!s) return null;
  const tiers = [
    ["Load", s.load],
    ["Build", s.build],
    ["Run", s.run],
    ["Debug", s.debug],
  ] as const;
  const worst = tiers.some(([, t]) => t.level === "unsupported")
    ? "unsupported"
    : tiers.some(([, t]) => t.level === "degraded")
      ? "degraded"
      : "supported";
  if (worst === "supported") return null; // only call out limitations
  const title = tiers.map(([n, t]) => `${n}: ${t.level}${t.reason ? ` — ${t.reason}` : ""}`).join("\n");
  return (
    <span class={`support ${worst}`} title={title}>
      {worst === "unsupported" ? "limited" : "partial"}
    </span>
  );
}

function NodeRow(props: { node: TreeNode; depth: number; pkey: string }) {
  const n = props.node;
  const key = `${props.pkey}>${n.kind}|${norm(n.path ?? n.name)}`;
  const [open, setOpen] = useOpen(key, props.depth < 2);
  const isStartup = () => n.kind === "project" && n.path === startupProject();
  const icon = n.kind === "solution" ? "layers" : n.kind === "folder" ? "folder" : "package";
  const iconCls = n.kind === "solution" ? "fi-sln" : n.kind === "folder" ? "fi-folder" : "fi-proj";
  return (
    <>
      <div
        class={`tree-row node-${n.kind} ${n.missing ? "muted" : ""} ${isStartup() ? "startup" : ""}`}
        style={indent(props.depth)}
        onClick={() => {
          setOpen(!open());
          if (n.kind === "project" && n.path && !n.missing) setStartupProject(n.path);
        }}
        onDblClick={() => n.kind === "project" && n.path && void openDocument(n.path)}
        onContextMenu={(e) => {
          if (n.kind === "solution") showContextMenu(e, solutionItems());
          else if (n.kind === "project" && n.path && !n.missing) showContextMenu(e, projectItems(n.path));
        }}
        title={n.missing ? `${n.path} (missing on disk)` : n.kind === "project" ? `${n.path}\nClick: set as startup project · Double-click: open project file` : (n.path ?? n.name)}
      >
        <Chevron open={open()} />
        <Icon name={icon} class={`fi ${iconCls}`} />
        <span class="tree-label">{n.name}</span>
        <Show when={isStartup()}>
          <span class="startup-tag" title="Startup project">▶</span>
        </Show>
        {n.kind === "project" && supportBadge(n.support)}
        <Show when={n.kind === "solution"}>
          <HoverButtons items={[{ icon: "plus", title: "New Project…", run: openNewProject }]} />
        </Show>
        <Show when={n.kind === "project" && n.path && !n.missing}>
          <HoverButtons items={[{ icon: "package", title: "Manage NuGet Packages…", run: () => openNuget(n.path!) }]} />
        </Show>
      </div>
      <Show when={open()}>
        <For each={n.children}>{(c) => <NodeRow node={c} depth={props.depth + 1} pkey={key} />}</For>
        <Show when={n.kind === "project" && n.dir && !n.missing}>
          <DirListing dir={n.dir!} depth={props.depth + 1} />
        </Show>
      </Show>
    </>
  );
}

/** A detected workspace root in the "Projects" section. Chevron expands; the name reveals it in the folder tree. */
function RootRow(props: { root: RootInfo }) {
  const r = props.root;
  const [open, setOpen] = useOpen("r|" + norm(r.path), false);
  const isSln = r.kind === "dotnet";
  const [sln] = createResource(() => isSln && open() && r.path, (p) => ipc.solutionTree(p).catch(() => undefined));
  return (
    <>
      <div
        class="tree-row root-row"
        style={indent(0)}
        onClick={() => setOpen(!open())}
        onContextMenu={(e) => {
          e.preventDefault();
          void rootItems(r).then((items) => showContextMenu(e, items));
        }}
        title={`${r.path}\n${isSln ? "C# solution" : "Node / TypeScript package"} · Click: expand · Click name: reveal in folder tree`}
      >
        <Chevron open={open()} />
        <Icon name={isSln ? "layers" : "hexagon"} class={`fi ${isSln ? "fi-sln" : "fi-node"}`} />
        <span
          class="tree-label root-name"
          onClick={(e) => (e.stopPropagation(), revealInTree(r.path))}
          title="Reveal in folder tree"
        >
          {r.name}
        </span>
        <span class="root-kind">{isSln ? "C#" : "Node"}</span>
      </div>
      <Show when={open()}>
        <Show when={isSln}>
          <Show when={sln()}>
            <For each={sln()!.children}>{(c) => <NodeRow node={c} depth={1} pkey={"r|" + norm(r.path)} />}</For>
          </Show>
        </Show>
        <Show when={!isSln}>
          <DirListing dir={r.path} depth={1} />
        </Show>
      </Show>
    </>
  );
}

function SearchResults(props: { root: string; query: string }) {
  const [hits, setHits] = createSignal<{ name: string; path: string; relative: string }[]>([]);
  createEffect(() => {
    const q = props.query;
    const t = setTimeout(() => void ipc.searchFiles(props.root, q).then(setHits), 120);
    onCleanup(() => clearTimeout(t));
  });
  return (
    <Show when={hits().length} fallback={<div class="placeholder">No files match “{props.query}”.</div>}>
      <For each={hits()}>
        {(h) => (
          <div class="tree-row search-hit" style={indent(0)} onClick={() => void openDocument(h.path)} title={h.path}>
            <FileIcon name={h.name} />
            <span class="tree-label">{h.name}</span>
            <span class="hit-dir">{h.relative.replace(/[\\/][^\\/]*$/, "")}</span>
          </div>
        )}
      </For>
    </Show>
  );
}

export function Explorer(props: {
  workspace: Accessor<Workspace | undefined>;
  status: Accessor<string>;
  onOpen: (dir: boolean) => void;
  recents: Accessor<RecentEntry[]>;
  onOpenPath: (path: string) => void;
}) {
  const [query, setQuery] = createSignal("");
  return (
    <div class="explorer">
      <Show
        when={props.workspace()}
        fallback={
          <div class="empty-state">
            <div class="empty-title">No solution open</div>
            <div class="muted">{props.status() || "Open a .sln / .slnx, or a folder containing projects."}</div>
            <button class="primary" onClick={() => props.onOpen(false)}>
              Open Solution…
            </button>
            <button onClick={() => props.onOpen(true)}>Open Folder…</button>
            <RecentList recents={props.recents} onOpen={props.onOpenPath} />
          </div>
        }
      >
        {(ws) => (
          <>
            <div class="explorer-search">
              <Icon name="search" />
              <input
                id="explorer-search"
                placeholder="Search files"
                value={query()}
                onInput={(e) => setQuery(e.currentTarget.value)}
                onKeyDown={(e) => e.key === "Escape" && setQuery("")}
              />
            </div>
            <div class="tree">
              <Show
                when={query().trim()}
                fallback={
                  ws().tree.kind === "dir" ? (
                    <>
                      <Show when={ws().roots.length > 0}>
                        <div class="section-head">
                          <span>Projects</span>
                          <button class="link-btn" onClick={() => setShowAllFiles(!showAllFiles())} title="Toggle between detected projects and the full folder tree">
                            {showAllFiles() ? "Projects only" : "Show all files"}
                          </button>
                        </div>
                        <For each={ws().roots}>{(r) => <RootRow root={r} />}</For>
                        <Show when={ws().rootsTruncated}>
                          <div class="tree-row muted" style={indent(0)}>Root detection hit its time limit; some projects may be missing.</div>
                        </Show>
                        <Show when={showAllFiles()}>
                          <div class="section-head">
                            <span>{ws().tree.name}</span>
                          </div>
                        </Show>
                      </Show>
                      <Show when={ws().roots.length === 0 || showAllFiles()}>
                        <DirListing dir={ws().root} depth={0} />
                      </Show>
                    </>
                  ) : (
                    <NodeRow node={ws().tree} depth={0} pkey="w" />
                  )
                }
              >
                <SearchResults root={ws().root} query={query().trim()} />
              </Show>
            </div>
          </>
        )}
      </Show>
    </div>
  );
}
