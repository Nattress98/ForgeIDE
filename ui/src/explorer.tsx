// Solution Explorer: solution folders and projects from the Rust workspace
// model; project contents listed lazily from disk and refreshed on
// `fs-changed` events (files added/removed/renamed by Claude, git, ...).
import { listen } from "@tauri-apps/api/event";
import { For, Show, createEffect, createSignal, type Accessor } from "solid-js";
import { ipc, type DirEntry, type Support, type TreeNode, type Workspace } from "./ipc";
import { openDocument } from "./documents";
import { setStartupProject, startupProject } from "./buildui";

// Bumped per directory path when its listing may have changed.
const [fsTick, setFsTick] = createSignal(new Map<string, number>());
void listen<{ paths: string[] }>("fs-changed", (e) => {
  const next = new Map(fsTick());
  for (const p of e.payload.paths) {
    const parent = p.replace(/[\\/][^\\/]*$/, "");
    next.set(norm(parent), (next.get(norm(parent)) ?? 0) + 1);
  }
  setFsTick(next);
});
const norm = (p: string) => p.replace(/\\/g, "/").toLowerCase();

function DirListing(props: { dir: string; depth: number }) {
  const [entries, setEntries] = createSignal<DirEntry[]>([]);
  const [error, setError] = createSignal<string>();
  // (Re)load on mount and whenever this directory's tick changes.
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
        <div class="tree-row muted" style={{ "padding-left": `${props.depth * 14 + 8}px` }}>{error()}</div>
      </Show>
      <For each={entries()}>{(e) => <EntryRow entry={e} depth={props.depth} />}</For>
    </>
  );
}

function EntryRow(props: { entry: DirEntry; depth: number }) {
  const [open, setOpen] = createSignal(false);
  const click = () => (props.entry.isDir ? setOpen(!open()) : void openDocument(props.entry.path));
  return (
    <>
      <div class="tree-row" style={{ "padding-left": `${props.depth * 14 + 8}px` }} onClick={click} title={props.entry.path}>
        <span class="twisty">{props.entry.isDir ? (open() ? "▾" : "▸") : ""}</span>
        {props.entry.name}
      </div>
      <Show when={props.entry.isDir && open()}>
        <DirListing dir={props.entry.path} depth={props.depth + 1} />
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
  const title = tiers.map(([n, t]) => `${n}: ${t.level}${t.reason ? ` — ${t.reason}` : ""}`).join("\n");
  return <span class={`badge ${worst}`} title={title}>●</span>;
}

function NodeRow(props: { node: TreeNode; depth: number }) {
  const [open, setOpen] = createSignal(props.depth < 1);
  const n = props.node;
  const expandable = n.kind !== "project" || !!n.dir;
  const icon = n.kind === "solution" ? "◆" : n.kind === "folder" ? "▤" : "▣";
  return (
    <>
      <div
        class={`tree-row ${n.missing ? "muted" : ""} ${n.kind === "project" && n.path === startupProject() ? "startup" : ""}`}
        style={{ "padding-left": `${props.depth * 14 + 8}px` }}
        onClick={() => {
          setOpen(!open());
          if (n.kind === "project" && n.path && !n.missing) setStartupProject(n.path);
        }}
        onDblClick={() => n.kind === "project" && n.path && void openDocument(n.path)}
        title={n.missing ? `${n.path} (missing on disk)` : (n.path ?? n.name)}
      >
        <span class="twisty">{expandable ? (open() ? "▾" : "▸") : ""}</span>
        <span class="icon">{icon}</span>
        {n.name}
        {n.kind === "project" && supportBadge(n.support)}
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

export function Explorer(props: { workspace: Accessor<Workspace | undefined>; status: Accessor<string> }) {
  return (
    <div class="explorer">
      <Show
        when={props.workspace()}
        fallback={<div class="placeholder">{props.status() || "Open a folder or solution to begin."}</div>}
      >
        {(ws) => (
          <>
            <div class="toolchain" title={ws().root}>{ws().toolchain}</div>
            <NodeRow node={ws().tree} depth={0} />
          </>
        )}
      </Show>
    </div>
  );
}
