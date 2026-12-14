// Project creation and NuGet management (SLICE-13): New Project dialog, Add
// Existing Project, Manage NuGet Packages dialog and a small context menu for
// Solution Explorer nodes. All work is done by the .NET CLI in the Rust core;
// the CLI output goes to the Output panel and failures to toasts.
import { activeSolution } from "./roots";
import { For, Show, createEffect, createSignal, onCleanup, type JSX } from "solid-js";
import { render } from "solid-js/web";
import { listen } from "@tauri-apps/api/event";
import { ask, open as pickPath } from "@tauri-apps/plugin-dialog";
import { ipc, type Secret, type NewProjectOptions, type NugetHit, type NugetInstalled, type TreeNode, type Workspace } from "./ipc";
import { activateOutput, appendOutput, startupProject } from "./buildui";
import { toast } from "./commands";
import { modelOfPath, secretsHooks } from "./documents";
import { Icon } from "./icon";

interface Deps {
  workspace: () => Workspace | undefined;
  /** Reload the solution tree after the solution or project set changed. */
  reload: (created?: string) => Promise<unknown>;
  /** Re-read the Projects view only (after `.forgeignore` changed). */
  refreshView: () => Promise<unknown>;
}
let deps: Deps = { workspace: () => undefined, reload: async () => {}, refreshView: async () => {} };

type Dlg = { kind: "new" } | { kind: "nuget"; project?: string };
const [dlg, setDlg] = createSignal<Dlg | null>(null);
const [menu, setMenu] = createSignal<{ x: number; y: number; items: MenuItem[] } | null>(null);

export interface MenuItem {
  label: string;
  run: () => void;
}

const dirname = (p: string) => p.replace(/[\\/][^\\/]*$/, "");
const first = (s: unknown) => String(s).split("\n").find((l) => l.trim()) ?? String(s);

export const openNewProject = () => setDlg({ kind: "new" });
export const openNuget = (project?: string) => setDlg({ kind: "nuget", project });
export const showContextMenu = (e: MouseEvent, items: MenuItem[]) => {
  e.preventDefault();
  setMenu({ x: Math.min(e.clientX, window.innerWidth - 240), y: Math.min(e.clientY, window.innerHeight - 40 * items.length), items });
};

export async function addExistingProject() {
  const sln = activeSolution();
  if (!sln) return toast("Open a solution (.sln / .slnx) first");
  const picked = await pickPath({ title: "Add existing project", filters: [{ name: "Projects", extensions: ["csproj", "vbproj", "fsproj"] }] });
  if (typeof picked !== "string") return;
  activateOutput();
  appendOutput(`> dotnet sln add ${picked}`);
  try {
    appendOutput(await ipc.solutionAddProject(sln, picked));
    toast("Project added to the solution");
    await deps.reload();
  } catch (e) {
    appendOutput(String(e));
    toast(`Add project failed: ${first(e)}`);
  }
}

/** Project files in the open workspace (solution tree, or the startup project). */
export function projectsOf(ws: Workspace | undefined): { name: string; path: string }[] {
  const out: { name: string; path: string }[] = [];
  const walk = (n: TreeNode) => {
    if (n.kind === "project" && n.path && !n.missing) out.push({ name: n.name, path: n.path });
    n.children.forEach(walk);
  };
  if (ws) walk(ws.tree);
  const sp = startupProject();
  if (sp && !out.some((p) => p.path === sp)) out.push({ name: sp.split(/[\\/]/).pop()!.replace(/\.\w+proj$/i, ""), path: sp });
  return out;
}

/** Append `path` to the workspace `.forgeignore` (the file watcher then refreshes the Projects view). */
export async function hideFromProjects(path: string, isDir: boolean) {
  const root = deps.workspace()?.root;
  if (!root) return;
  try {
    await ipc.forgeignoreAdd(root, path, isDir);
    toast("Hidden from Projects view (see .forgeignore)");
    await deps.refreshView();
  } catch (e) {
    toast(`Hide failed: ${first(e)}`);
  }
}

export function initProjects(d: Deps) {
  deps = d;
  // `.forgeignore` edited: re-read the Projects view (no language-server restart).
  let t: ReturnType<typeof setTimeout> | undefined;
  void listen<{ paths: string[] }>("fs-changed", (e) => {
    if (!e.payload.paths.some((p) => /(^|[\\/])\.forgeignore$/i.test(p))) return;
    clearTimeout(t);
    t = setTimeout(() => void deps.refreshView(), 150);
  });
  const host = document.createElement("div");
  document.body.append(host);
  render(() => <Host />, host);
}

function Modal(props: { title: string; onClose: () => void; wide?: boolean; children: JSX.Element }) {
  const key = (e: KeyboardEvent) => e.key === "Escape" && props.onClose();
  window.addEventListener("keydown", key);
  onCleanup(() => window.removeEventListener("keydown", key));
  return (
    <div class="palette-backdrop" onMouseDown={props.onClose}>
      <div class={`modal ${props.wide ? "wide" : ""}`} onMouseDown={(e) => e.stopPropagation()}>
        <div class="modal-head">
          <span>{props.title}</span>
          <button class="ghost icon-btn" title="Close" onClick={props.onClose}>
            <Icon name="x" />
          </button>
        </div>
        {props.children}
      </div>
    </div>
  );
}

function Host() {
  const close = () => setDlg(null);
  return (
    <>
      <Show when={dlg()?.kind === "new"}>
        <NewProject onClose={close} />
      </Show>
      <Show when={dlg()?.kind === "nuget"}>
        <Nuget onClose={close} initial={(dlg() as { project?: string }).project} />
      </Show>
      <SecretsPanel />
      <Show when={menu()}>
        {(m) => (
          <div class="ctx-backdrop" onMouseDown={() => setMenu(null)} onContextMenu={(e) => (e.preventDefault(), setMenu(null))}>
            <div class="menu ctx-menu" style={{ left: `${m().x}px`, top: `${m().y}px` }}>
              <For each={m().items}>
                {(i) => (
                  <div class="menu-item" onMouseDown={(e) => e.stopPropagation()} onClick={() => (setMenu(null), i.run())}>
                    {i.label}
                  </div>
                )}
              </For>
            </div>
          </div>
        )}
      </Show>
    </>
  );
}

// ------------------------------------------------------------ New Project

function NewProject(props: { onClose: () => void }) {
  const ws = deps.workspace();
  const [opts, setOpts] = createSignal<NewProjectOptions>();
  const [template, setTemplate] = createSignal("console");
  const [name, setName] = createSignal("");
  const [nameErr, setNameErr] = createSignal<string | null>(null);
  const [location, setLocation] = createSignal(ws ? (activeSolution() ? dirname(activeSolution()!) : ws.root) : "");
  const [framework, setFramework] = createSignal("");
  const [addToSln, setAddToSln] = createSignal(!!activeSolution());
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  void ipc.newProjectOptions().then((o) => (setOpts(o), setFramework(o.frameworks.default)));
  const sep = () => (location().includes("/") && !location().includes("\\") ? "/" : "\\");

  const onName = (v: string) => {
    setName(v);
    setError("");
    if (!v) return setNameErr(null);
    void ipc.validateProjectName(v).then((m) => v === name() && setNameErr(m));
  };
  const browse = async () => {
    const p = await pickPath({ directory: true, title: "Project location", defaultPath: location() || undefined });
    if (typeof p === "string") setLocation(p);
  };
  const valid = () => !!name() && !nameErr() && !!location().trim() && !!opts()?.dotnet;
  const create = async () => {
    setBusy(true);
    setError("");
    const o = opts()!;
    const label = o.templates.find((t) => t.id === template())?.name ?? template();
    activateOutput();
    appendOutput(`> dotnet new ${template()} -n ${name()} (${label})${addToSln() ? " + add to solution" : ""}`);
    try {
      const r = await ipc.projectCreate({
        template: template(),
        name: name(),
        location: location().trim(),
        framework: framework() && framework() !== o.frameworks.default ? framework() : null,
        solution: addToSln() && activeSolution() ? activeSolution() : null,
      });
      appendOutput(r.output);
      toast(`Created ${name()}`);
      props.onClose();
      if (addToSln() || !ws) await deps.reload(r.project);
    } catch (e) {
      appendOutput(String(e));
      setError(String(e));
      toast(`Create project failed: ${first(e)}`);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal title="New Project" onClose={props.onClose}>
      <div class="modal-body">
        <Show when={opts()} fallback={<div class="muted">Loading…</div>}>
          {(o) => (
            <>
              <Show when={!o().dotnet}>
                <div class="form-error">The .NET SDK was not found on PATH.</div>
              </Show>
              <div class="tpl-list">
                <For each={o().templates}>
                  {(t) => (
                    <div class={`tpl-row ${template() === t.id ? "sel" : ""}`} onClick={() => setTemplate(t.id)}>
                      <span class="tpl-name">{t.name}</span>
                      <span class="tpl-desc">{t.description}</span>
                    </div>
                  )}
                </For>
              </div>
              <label class="form-row">
                <span>Name</span>
                <input value={name()} placeholder="MyProject" onInput={(e) => onName(e.currentTarget.value)} autofocus />
              </label>
              <Show when={nameErr()}>
                <div class="form-error">{nameErr()}</div>
              </Show>
              <label class="form-row">
                <span>Location</span>
                <input value={location()} onInput={(e) => setLocation(e.currentTarget.value)} />
                <button onClick={() => void browse()}>Browse…</button>
              </label>
              <label class="form-row">
                <span>Framework</span>
                <select value={framework()} onChange={(e) => setFramework(e.currentTarget.value)}>
                  <For each={o().frameworks.options}>{(f) => <option value={f}>{f}{f === o().frameworks.default ? " (SDK default)" : ""}</option>}</For>
                </select>
              </label>
              <Show when={activeSolution()}>
                <label class="form-check">
                  <input type="checkbox" checked={addToSln()} onChange={(e) => setAddToSln(e.currentTarget.checked)} /> Add to current solution
                </label>
              </Show>
              <div class="muted">
                Creates {location() ? `${location()}${sep()}` : ""}
                {name() || "<name>"}
              </div>
              <Show when={error()}>
                <pre class="form-error">{error()}</pre>
              </Show>
            </>
          )}
        </Show>
      </div>
      <div class="modal-foot">
        <button onClick={props.onClose}>Cancel</button>
        <button class="primary" disabled={!valid() || busy()} onClick={() => void create()}>
          <Show when={busy()}>
            <Icon name="loader" class="spin" />
          </Show>
          Create
        </button>
      </div>
    </Modal>
  );
}

// ------------------------------------------------------------ NuGet

const projName = (p: string) => p.split(/[\\/]/).pop()!.replace(/\.\w+proj$/i, "");

/** Every .csproj in the workspace: its tree plus all detected / loaded solutions (solution folders included). */
async function allCsProjects(): Promise<{ name: string; path: string }[]> {
  const ws = deps.workspace();
  const out = projectsOf(ws);
  const slns = new Set<string>([...(ws?.roots ?? []).filter((r) => r.kind === "dotnet").map((r) => r.path), ...(ws?.solution ? [ws.solution] : [])]);
  const walk = (n: TreeNode) => {
    if (n.kind === "project" && n.path && !n.missing) out.push({ name: n.name, path: n.path });
    n.children.forEach(walk);
  };
  await Promise.all([...slns].map((s) => ipc.solutionTree(s).then(walk).catch(() => {})));
  const seen = new Set<string>();
  return out
    .filter((p) => /\.csproj$/i.test(p.path) && !seen.has(p.path.toLowerCase()) && seen.add(p.path.toLowerCase()))
    .sort((a, b) => a.name.localeCompare(b.name));
}

const [secretsFile, setSecretsFile] = createSignal<string | null>(null);
secretsHooks.open = (p) => setSecretsFile(p);

/** Side panel for an open user secrets.json: pick a project, insert its secrets into the buffer one by one. */
function SecretsPanel() {
  return <Show when={secretsFile()}>{(f) => <SecretsPanelBody file={f()} onClose={() => setSecretsFile(null)} />}</Show>;
}

function SecretsPanelBody(props: { file: string; onClose: () => void }) {
  const ownId = props.file.split(/[\\/]/).slice(-2, -1)[0]?.toLowerCase();
  const [projects, setProjects] = createSignal<{ name: string; path: string }[]>([]);
  const [q, setQ] = createSignal("");
  const [src, setSrc] = createSignal<string>();
  const [info, setInfo] = createSignal<{ id: string | null; secrets: Secret[] }>({ id: null, secrets: [] });
  const [err, setErr] = createSignal("");
  const [show, setShow] = createSignal(false);
  const [present, setPresent] = createSignal(new Map<string, boolean>()); // lowercase key -> replaceable (top-level)
  const [bufErr, setBufErr] = createSignal("");
  const shown = () => projects().filter((p) => p.name.toLowerCase().includes(q().trim().toLowerCase()));
  void allCsProjects().then(setProjects);

  const model = () => modelOfPath(props.file);
  const evaluate = async () => {
    const m = model();
    if (!m) return;
    try {
      const l = await ipc.userSecretsParse(m.getValue());
      setPresent(new Map(l.map((s) => [s.key.toLowerCase(), s.top])));
      setBufErr("");
    } catch (e) {
      setPresent(new Map());
      setBufErr(first(e));
    }
  };
  void evaluate();
  const m0 = model();
  if (m0) {
    let t: ReturnType<typeof setTimeout> | undefined;
    const d = m0.onDidChangeContent(() => (clearTimeout(t), (t = setTimeout(() => void evaluate(), 150))));
    onCleanup(() => (clearTimeout(t), d.dispose()));
  }

  const pickProject = async (path: string) => {
    setSrc(path);
    setErr("");
    try {
      const r = await ipc.userSecretsList(path);
      setInfo(r);
      if (r.id && r.id.toLowerCase() === ownId) setErr("This is the project whose secrets you are editing.");
    } catch (e) {
      setInfo({ id: null, secrets: [] });
      setErr(first(e));
    }
  };

  const insert = async (s: Secret) => {
    const m = model();
    if (!m) return;
    const replace = present().get(s.key.toLowerCase()) === true;
    if (replace && !(await ask(`Replace the value of ${s.key} in this file?`, { title: "User Secrets", kind: "warning" }))) return;
    try {
      const before = m.getValue();
      const after = await ipc.userSecretsSet(before, s.key, s.json, replace);
      if (m.getValue() !== before) return toast("The file changed meanwhile; try again");
      let a = 0;
      while (a < before.length && a < after.length && before[a] === after[a]) a++;
      let e = 0;
      while (e < before.length - a && e < after.length - a && before[before.length - 1 - e] === after[after.length - 1 - e]) e++;
      const s0 = m.getPositionAt(a);
      const s1 = m.getPositionAt(before.length - e);
      m.pushStackElement();
      m.pushEditOperations([], [{ range: { startLineNumber: s0.lineNumber, startColumn: s0.column, endLineNumber: s1.lineNumber, endColumn: s1.column }, text: after.slice(a, after.length - e) }], () => null);
      m.pushStackElement();
      void evaluate();
    } catch (er) {
      toast(`Insert failed: ${first(er)}`);
    }
  };

  return (
    <div class="secrets-panel">
      <div class="modal-head">
        <span>Copy from project</span>
        <button class="ghost icon-btn" title="Close" onClick={props.onClose}>
          <Icon name="x" />
        </button>
      </div>
      <div class="secrets-pad">
        <input placeholder="Search projects" spellcheck={false} value={q()} onInput={(e) => setQ(e.currentTarget.value)} />
        <div class="secrets-list">
          <For each={shown()} fallback={<div class="muted">No matching C# projects.</div>}>
            {(p) => (
              <div class={`menu-item ${src() === p.path ? "sel" : ""}`} title={p.path} onClick={() => void pickProject(p.path)}>
                {p.name}
              </div>
            )}
          </For>
        </div>
        <Show when={bufErr()}>
          <div class="form-error">This file is not valid JSON ({bufErr()}); fix it to insert.</div>
        </Show>
        <Show when={src()}>
          <div class="secrets-head">
            <b>{projName(src()!)}</b>
            <button class="ghost" onClick={() => setShow(!show())}>{show() ? "Hide values" : "Reveal values"}</button>
          </div>
          <Show when={err()}>
            <div class="form-error">{err()}</div>
          </Show>
          <div class="secrets-rows">
            <For each={info().secrets} fallback={<Show when={!err()}><div class="muted">No user secrets in this project.</div></Show>}>
              {(s) => {
                const state = () => present().get(s.key.toLowerCase());
                return (
                  <div class="secret-row">
                    <span class="secret-key" title={s.key}>{s.key}</span>
                    <span class="muted secret-val">{show() ? s.value : "••••••••"}</span>
                    <Show when={state() !== undefined}>
                      <span class="secret-present">present</span>
                    </Show>
                    <button
                      class="ghost icon-btn"
                      disabled={!!bufErr() || state() === false}
                      title={state() === undefined ? "Insert into this file" : state() ? "Replace the existing value" : "Already present as a nested key"}
                      onClick={() => void insert(s)}
                    >
                      <Icon name="arrow-down-to-line" />
                    </button>
                  </div>
                );
              }}
            </For>
          </div>
        </Show>
      </div>
    </div>
  );
}
type Sel = { id: string; installed?: NugetInstalled; hit?: NugetHit };

function Nuget(props: { onClose: () => void; initial?: string }) {
  const projects = () => projectsOf(deps.workspace());
  const [project, setProject] = createSignal(props.initial ?? projects()[0]?.path ?? "");
  const [tab, setTab] = createSignal<"installed" | "browse">("installed");
  const [installed, setInstalled] = createSignal<NugetInstalled[]>([]);
  const [loading, setLoading] = createSignal(false);
  const [query, setQuery] = createSignal("");
  const [pre, setPre] = createSignal(false);
  const [hits, setHits] = createSignal<NugetHit[]>([]);
  const [searching, setSearching] = createSignal(false);
  const [searchErr, setSearchErr] = createSignal("");
  const [sel, setSel] = createSignal<Sel>();
  const [versions, setVersions] = createSignal<string[]>([]);
  const [version, setVersion] = createSignal("");
  const [busy, setBusy] = createSignal(false);

  const refresh = async () => {
    if (!project()) return setInstalled([]);
    setLoading(true);
    try {
      setInstalled(await ipc.nugetInstalled(project()));
    } catch (e) {
      setInstalled([]);
      appendOutput(String(e));
      toast(`Could not list packages: ${first(e)}`);
    } finally {
      setLoading(false);
    }
  };
  createEffect(() => (project(), setSel(undefined), void refresh()));

  createEffect(() => {
    const q = query().trim();
    const p = pre();
    if (tab() !== "browse") return;
    const t = setTimeout(async () => {
      setSearching(true);
      setSearchErr("");
      try {
        const h = await ipc.nugetSearch(q, p);
        if (q === query().trim()) setHits(h);
      } catch (e) {
        setHits([]);
        setSearchErr(first(e));
      } finally {
        setSearching(false);
      }
    }, 350);
    onCleanup(() => clearTimeout(t));
  });

  const select = (s: Sel) => {
    setSel(s);
    const cur = s.installed?.resolved ?? s.installed?.requested;
    const known = s.hit ? [...s.hit.versions].reverse() : [];
    setVersions(known);
    setVersion(s.installed?.latest ?? known[0] ?? s.hit?.version ?? cur ?? "");
    void ipc
      .nugetVersions(s.id, pre() || /-/.test(cur ?? ""))
      .then((v) => {
        if (sel()?.id !== s.id || !v.length) return;
        setVersions(v);
        if (!v.includes(version())) setVersion(s.installed?.latest ?? v[0]);
      })
      .catch(() => {});
  };

  const act = async (label: string, cmd: string, f: () => Promise<string>, done: string) => {
    setBusy(true);
    activateOutput();
    appendOutput(`> ${cmd}`);
    try {
      appendOutput(await f());
      toast(done);
      await refresh();
      const id = sel()?.id;
      const now = installed().find((p) => p.id.toLowerCase() === id?.toLowerCase());
      setSel(now ? { ...sel()!, installed: now } : sel() && { ...sel()!, installed: undefined });
    } catch (e) {
      appendOutput(String(e));
      toast(`${label} failed: ${first(e)}`);
    } finally {
      setBusy(false);
    }
  };
  const proj = () => project().split(/[\\/]/).pop() ?? project();
  const install = (s: Sel) =>
    act(s.installed ? "Update" : "Install", `dotnet add ${proj()} package ${s.id} --version ${version()}`, () => ipc.nugetAdd(project(), s.id, version()), `${s.installed ? "Updated" : "Installed"} ${s.id} ${version()}`);
  const remove = (s: Sel) => act("Remove", `dotnet remove ${proj()} package ${s.id}`, () => ipc.nugetRemove(project(), s.id), `Removed ${s.id}`);
  const isInstalled = (id: string) => installed().find((p) => p.id.toLowerCase() === id.toLowerCase());
  const cur = (p: NugetInstalled) => p.resolved ?? p.requested;

  return (
    <Modal title="Manage NuGet Packages" wide onClose={props.onClose}>
      <div class="nuget-bar">
        <select value={project()} onChange={(e) => setProject(e.currentTarget.value)} title={project()}>
          <For each={projects()} fallback={<option value="">(no projects)</option>}>
            {(p) => <option value={p.path}>{p.name}</option>}
          </For>
        </select>
        <button class={tab() === "installed" ? "primary" : ""} onClick={() => setTab("installed")}>Installed</button>
        <button class={tab() === "browse" ? "primary" : ""} onClick={() => setTab("browse")}>Browse</button>
        <Show when={tab() === "browse"}>
          <input class="grow" placeholder="Search nuget.org" value={query()} onInput={(e) => setQuery(e.currentTarget.value)} autofocus />
          <label class="form-check">
            <input type="checkbox" checked={pre()} onChange={(e) => setPre(e.currentTarget.checked)} /> Prerelease
          </label>
        </Show>
        <Show when={tab() === "installed"}>
          <button class="ghost icon-btn" title="Refresh" onClick={() => void refresh()}>
            <Icon name="refresh-cw" class={loading() ? "spin" : ""} />
          </button>
        </Show>
      </div>
      <div class="nuget-body">
        <div class="nuget-list">
          <Show when={tab() === "installed"}>
            <Show when={!loading() || installed().length} fallback={<div class="muted pad">Loading packages (restoring if needed)…</div>}>
              <For each={installed()} fallback={<div class="muted pad">No package references.</div>}>
                {(p) => (
                  <div class={`pkg-row ${sel()?.id === p.id ? "sel" : ""}`} onClick={() => select({ id: p.id, installed: p })}>
                    <span class="pkg-id">{p.id}</span>
                    <span class="pkg-ver">{cur(p)}</span>
                    <Show when={p.latest}>
                      <span class="pkg-update" title={`Update available: ${p.latest}`}>↑ {p.latest}</span>
                    </Show>
                  </div>
                )}
              </For>
            </Show>
          </Show>
          <Show when={tab() === "browse"}>
            <Show when={searchErr()}>
              <div class="form-error">{searchErr()}</div>
            </Show>
            <Show when={searching() && !hits().length}>
              <div class="muted pad">Searching…</div>
            </Show>
            <For each={hits()}>
              {(h) => (
                <div class={`pkg-row ${sel()?.id === h.id ? "sel" : ""}`} onClick={() => select({ id: h.id, hit: h, installed: isInstalled(h.id) })}>
                  <span class="pkg-id">{h.id}</span>
                  <span class="pkg-ver">{h.version}</span>
                  <Show when={isInstalled(h.id)}>
                    <Icon name="package" class="pkg-installed" title="Installed" />
                  </Show>
                  <span class="pkg-desc">{h.description}</span>
                </div>
              )}
            </For>
          </Show>
        </div>
        <div class="nuget-detail">
          <Show when={sel()} fallback={<div class="muted pad">Select a package.</div>}>
            {(s) => (
              <>
                <div class="pkg-title">{s().id}</div>
                <Show when={s().hit}>
                  {(h) => (
                    <div class="muted">
                      {h().authors}
                      {h().verified ? " · verified" : ""} · {h().downloads.toLocaleString()} downloads
                    </div>
                  )}
                </Show>
                <Show when={s().hit?.description}>
                  <p>{s().hit!.description}</p>
                </Show>
                <Show when={s().installed}>
                  {(i) => (
                    <div class="muted">
                      Installed: {cur(i())}
                      {i().latest ? ` (latest ${i().latest})` : ""} · {i().frameworks.join(", ")}
                    </div>
                  )}
                </Show>
                <label class="form-row">
                  <span>Version</span>
                  <select value={version()} onChange={(e) => setVersion(e.currentTarget.value)}>
                    <For each={versions()}>{(v) => <option value={v}>{v}</option>}</For>
                  </select>
                </label>
                <div class="detail-actions">
                  <button class="primary" disabled={busy() || !version() || !project() || (!!s().installed && cur(s().installed!) === version())} onClick={() => void install(s())}>
                    <Show when={busy()}>
                      <Icon name="loader" class="spin" />
                    </Show>
                    {s().installed ? "Update" : "Install"}
                  </button>
                  <Show when={s().installed}>
                    <button disabled={busy()} onClick={() => void remove(s())}>
                      <Icon name="trash-2" /> Remove
                    </button>
                  </Show>
                </div>
              </>
            )}
          </Show>
        </div>
      </div>
    </Modal>
  );
}
