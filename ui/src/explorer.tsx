// Solution Explorer: solution folders and projects from the Rust workspace
// model; project contents listed lazily from disk and refreshed on
// `fs-changed` events (files added/removed/renamed by Claude, git, ...).
// A search box switches to a flat, ranked file-name search (like VS's
// "Go to File").
import { listen } from "@tauri-apps/api/event";
import { For, Show, createEffect, createResource, createSignal, onCleanup, type Accessor } from "solid-js";
import { ipc, type DirEntry, type Support, type TreeNode, type Workspace } from "./ipc";
import { activeInfo, openDocument } from "./documents";
import { setStartupProject, startupProject } from "./buildui";
import { iconFor } from "./icons";
import { Icon } from "./icon";
import { gitLetters } from "./gitpanel";
import { addExistingProject, openNewProject, openNuget, showContextMenu, type MenuItem } from "./projects";

const norm = (p: string) => p.replace(/\\/g, "/").toLowerCase();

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
const projectItems = (path: string): MenuItem[] => [
  { label: "Manage NuGet Packages…", run: () => openNuget(path) },
  ...solutionItems(),
];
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
  const [open, setOpen] = createSignal(false);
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
        class={`tree-row ${active() ? "active" : ""}`}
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
        <For each={sln()!.children}>{(c) => <NodeRow node={c} depth={props.depth + 1} />}</For>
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

function NodeRow(props: { node: TreeNode; depth: number }) {
  const [open, setOpen] = createSignal(props.depth < 2);
  const n = props.node;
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
        <For each={n.children}>{(c) => <NodeRow node={c} depth={props.depth + 1} />}</For>
        <Show when={n.kind === "project" && n.dir && !n.missing}>
          <DirListing dir={n.dir!} depth={props.depth + 1} />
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

export function Explorer(props: { workspace: Accessor<Workspace | undefined>; status: Accessor<string>; onOpen: (dir: boolean) => void }) {
  const [query, setQuery] = createSignal("");
  return (
    <div class="explorer">
      <Show
        when={props.workspace()}
        keyed
        fallback={
          <div class="empty-state">
            <div class="empty-title">No solution open</div>
            <div class="muted">{props.status() || "Open a .sln / .slnx, or a folder containing projects."}</div>
            <button class="primary" onClick={() => props.onOpen(false)}>
              Open Solution…
            </button>
            <button onClick={() => props.onOpen(true)}>Open Folder…</button>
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
              <Show when={query().trim()} fallback={ws.tree.kind === "dir" ? <DirListing dir={ws.root} depth={0} /> : <NodeRow node={ws.tree} depth={0} />}>
                <SearchResults root={ws.root} query={query().trim()} />
              </Show>
            </div>
          </>
        )}
      </Show>
    </div>
  );
}
