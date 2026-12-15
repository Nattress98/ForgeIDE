// Git panel (SLICE-11): staged/unstaged changes, stage/unstage, commit, branch
// switcher, pull/push. All git work happens in Rust (`forge_core::git`, via the
// git CLI); this refreshes on file-watcher events (debounced) and after each action.
import { listen } from "@tauri-apps/api/event";
import { For, Show, createEffect, createMemo, createRoot, createSignal, onCleanup, type Accessor } from "solid-js";
import { ask } from "@tauri-apps/plugin-dialog";
import { ipc, type GitEntry, type GitStash, type GitStatus, type GitWorktree } from "./ipc";
import { openGitDiff } from "./documents";
import { appendOutput } from "./buildui";
import { toast } from "./commands";
import { iconFor } from "./icons";
import { Icon } from "./icon";

const EMPTY: GitStatus = { state: "noRepo", message: "", root: "", branch: null, detachedAt: null, upstream: null, ahead: 0, behind: 0, entries: [] };
export const [gitStatus, setGitStatus] = createSignal<GitStatus>(EMPTY);
/** Lower-cased, `/`-separated absolute path -> status letter (worktree side wins), for Solution Explorer. */
export const gitLetters = createRoot(() =>
  createMemo(() => {
    const m = new Map<string, string>();
    for (const e of gitStatus().entries) m.set(e.abs.replace(/\\/g, "/").toLowerCase(), letter(e.worktree ?? e.index));
    return m;
  }),
);
const [branches, setBranches] = createSignal<string[]>([]);
/** Checkouts of the active repo (`git worktree list`); the switcher shows when there are several. */
const [worktrees, setWorktrees] = createSignal<GitWorktree[]>([]);
const [stashes, setStashes] = createSignal<GitStash[]>([]);
const [stashOpen, setStashOpen] = createSignal(true);
const [stashMsg, setStashMsg] = createSignal("");
const [message, setMessage] = createSignal("");
const [busy, setBusy] = createSignal(false);

let getRoot: () => string | undefined = () => undefined;
let timer: ReturnType<typeof setTimeout> | undefined;
let epoch = 0;

/** Repositories under the workspace folder (own repo first); the selector shows when there are several. */
export const [gitRepos, setGitRepos] = createSignal<string[]>([]);
const [repoSel, setRepoSel] = createSignal<string>();
const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();
const repoKey = (ws: string) => `forge.gitRepo:${norm(ws)}`;
const safe = <T,>(f: () => T): T | undefined => {
  try {
    return f();
  } catch {
    return undefined;
  }
};
/** Folder name of the active repo (for the status bar), or null when there is only one / none. */
export const gitRepoName = () => {
  const r = repoSel();
  return r && gitRepos().length > 1 ? (r.split(/[\\/]/).filter(Boolean).pop() ?? r) : null;
};
/** Root every git call uses: the selected repo, else the workspace folder (single-repo / no-repo case). */
const gitRoot = () => {
  const ws = getRoot();
  const sel = repoSel();
  return ws && sel && gitRepos().some((r) => norm(r) === norm(sel)) ? sel : ws;
};

export function selectRepo(repo: string) {
  const ws = getRoot();
  if (ws) safe(() => localStorage.setItem(repoKey(ws), repo));
  setRepoSel(repo);
  setBranches([]);
  setStashes([]);
  void refreshGit();
}

/** Re-scan the workspace for repos, restore the remembered one (or fall back to the first), then refresh. */
export async function rescanRepos() {
  const ws = getRoot();
  if (!ws) {
    setGitRepos([]);
    setRepoSel(undefined);
    return refreshGit();
  }
  const list = await ipc.gitDiscoverRepos(ws).catch(() => [] as string[]);
  if (getRoot() !== ws) return; // workspace changed while scanning
  setGitRepos(list);
  const saved = safe(() => localStorage.getItem(repoKey(ws)));
  const keep = repoSel();
  const pick =
    list.find((r) => keep && norm(r) === norm(keep)) ?? list.find((r) => saved && norm(r) === norm(saved)) ?? list[0];
  setRepoSel(pick);
  await refreshGit();
}

export async function refreshGit() {
  const root = gitRoot();
  const my = ++epoch;
  if (!root) return setGitStatus(EMPTY);
  try {
    const st = await ipc.gitStatus(root);
    if (my !== epoch) return;
    setGitStatus(st);
    if (st.state === "ready") {
      const [b, s, w] = await Promise.all([
        ipc.gitBranches(root).catch(() => ({ names: [] as string[], current: null })),
        ipc.gitStashList(root).catch(() => [] as GitStash[]),
        ipc.gitWorktrees(root).catch(() => [] as GitWorktree[]),
      ]);
      if (my === epoch) {
        setBranches(b.names);
        setStashes(s);
        setWorktrees(w);
      }
    } else if (my === epoch) {
      setWorktrees([]);
    }
  } catch (e) {
    if (my === epoch) setGitStatus({ ...EMPTY, message: String(e) });
  }
}

const scheduleRefresh = () => {
  clearTimeout(timer);
  timer = setTimeout(() => void refreshGit(), 400);
};

export function initGit(root: () => string | undefined) {
  getRoot = root;
  // Refresh on workspace change even while the Git tab is hidden (Explorer letters need it).
  createRoot(() =>
    createEffect(() => {
      root();
      setGitRepos([]);
      setRepoSel(undefined);
      void rescanRepos();
    }),
  );
  void listen("fs-changed", scheduleRefresh);
  void listen("doc-external", scheduleRefresh);
  // The watcher ignores .git, so commits/switches from the terminal (or Claude) are
  // picked up by focus and a light poll instead.
  window.addEventListener("focus", scheduleRefresh);
  setInterval(() => document.visibilityState === "visible" && !busy() && void refreshGit(), 5000);
}

let wsPath: () => string | undefined = () => undefined;
let openPath: (path: string) => Promise<unknown> = async () => {};

/** How the panel reopens the workspace in another worktree: `ws` is the open solution or folder. */
export function initWorktrees(ws: () => string | undefined, open: (path: string) => Promise<unknown>) {
  wsPath = ws;
  openPath = open;
}

const wtLabel = (w: GitWorktree) =>
  `${w.path.split(/[\\/]/).filter(Boolean).pop() ?? w.path} — ${w.branch ?? `detached ${w.head}`}${w.prunable ? " (missing)" : ""}`;

/** Reopen the workspace in worktree `target` (same solution/subfolder there when it exists). */
async function switchWorktree(target: string) {
  const root = gitRoot();
  const ws = wsPath();
  if (!root || !ws || busy()) return;
  try {
    const path = await ipc.gitWorktreeTarget(root, target, ws);
    await openPath(path);
  } catch (e) {
    appendOutput(`git worktree: ${e}`);
    toast(`Could not open worktree: ${String(e).split("\n")[0]}`);
  }
}

/** Run a git action, surface failures in Output + a toast, then refresh. */
async function act(what: string, f: (root: string) => Promise<unknown>, ok?: string): Promise<boolean> {
  const root = gitRoot();
  if (!root || busy()) return false;
  setBusy(true);
  try {
    await f(root);
    if (ok) toast(ok);
    return true;
  } catch (e) {
    appendOutput(`git ${what}: ${e}`);
    toast(`git ${what} failed: ${String(e).split("\n")[0]}`);
    return false;
  } finally {
    setBusy(false);
    await refreshGit();
  }
}

async function openDiff(e: GitEntry) {
  const root = gitRoot();
  if (!root) return;
  try {
    if (e.worktree === "D") return toast("File is deleted in the working copy");
    await openGitDiff(e.abs, await ipc.gitShowHead(root, e.abs));
  } catch (err) {
    appendOutput(`git diff ${e.path}: ${err}`);
    toast(`Could not open diff: ${String(err).split("\n")[0]}`);
  }
}

const confirm = (msg: string) => ask(msg, { title: "Forge", kind: "warning" });

/** Discard unstaged changes after confirming; open editors pick the disk change up via `doc-external`. */
async function discard(entries: GitEntry[], all: boolean) {
  if (!entries.length || busy()) return;
  const names = entries.map((e) => e.path.split("/").pop());
  const what = all ? `all ${entries.length} unstaged changes` : `changes to ${names[0]}`;
  const untracked = entries.filter((e) => e.worktree === "?").length;
  const note = untracked ? ` ${untracked === 1 ? "An untracked file" : `${untracked} untracked files`} will be deleted.` : "";
  if (!(await confirm(`Discard ${what}? This cannot be undone.${note}`))) return;
  await act("discard", (r) => ipc.gitDiscard(r, all ? [] : entries.map((e) => e.abs)), "Changes discarded");
}

/** Run a stash action and show git's output (conflicts arrive as the error). */
const stashAct = (what: string, f: (root: string) => Promise<string>) =>
  act(`stash ${what}`, async (r) => {
    const out = (await f(r)).trim();
    if (out) appendOutput(`git stash ${what}: ${out}`);
    toast(out.split("\n")[0] || `Stash ${what} done`);
  });

async function dropStash(s: GitStash) {
  if (busy() || !(await confirm(`Drop stash@{${s.index}} (${s.message})? This cannot be undone.`))) return;
  await stashAct("drop", (r) => ipc.gitStashDrop(r, s.index));
}

function StashSection() {
  return (
    <>
      <div class="git-section">
        <span class="git-collapse" onClick={() => setStashOpen(!stashOpen())}>
          <Icon name={stashOpen() ? "chevron-down" : "chevron-right"} />
          Stashes ({stashes().length})
        </span>
      </div>
      <Show when={stashOpen()}>
        <div class="git-stash-new">
          <input
            placeholder="Stash message (optional)"
            value={stashMsg()}
            onInput={(e) => setStashMsg(e.currentTarget.value)}
            onKeyDown={(e) => e.key === "Enter" && !busy() && void stashAct("push", (r) => ipc.gitStashPush(r, stashMsg())).then(() => setStashMsg(""))}
          />
          <button
            class="git-btn"
            title="Stash all changes (including untracked files)"
            disabled={busy()}
            onClick={() => void stashAct("push", (r) => ipc.gitStashPush(r, stashMsg())).then(() => setStashMsg(""))}
          >
            <Icon name="archive" />
            Stash all
          </button>
        </div>
        <For each={stashes()}>
          {(s) => (
            <div class="git-row" title={`stash@{${s.index}}: ${s.message}`}>
              <Icon name="archive" class="fi" />
              <span class="git-dir git-stash-msg">{s.message}</span>
              <button class="git-btn" title="Apply (keep stash)" disabled={busy()} onClick={() => void stashAct("apply", (r) => ipc.gitStashApply(r, s.index))}>
                <Icon name="archive-restore" />
              </button>
              <button class="git-btn" title="Pop (apply and drop)" disabled={busy()} onClick={() => void stashAct("pop", (r) => ipc.gitStashPop(r, s.index))}>
                <Icon name="arrow-up-from-line" />
              </button>
              <button class="git-btn" title="Drop" disabled={busy()} onClick={() => void dropStash(s)}>
                <Icon name="trash-2" />
              </button>
            </div>
          )}
        </For>
      </Show>
    </>
  );
}

const letter = (c: string | null) => (c === "?" ? "U" : (c ?? ""));

function Row(props: { e: GitEntry; staged: boolean }) {
  const name = () => props.e.path.split("/").pop() ?? props.e.path;
  const dir = () => props.e.path.slice(0, props.e.path.length - name().length).replace(/\/$/, "");
  const code = () => letter(props.staged ? props.e.index : props.e.worktree);
  const icon = () => iconFor(name());
  return (
    <div class="git-row" title={props.e.path} onClick={() => void openDiff(props.e)}>
      {(() => {
        const i = icon();
        return "badge" in i ? <span class={`fi fi-badge ${i.cls}`}>{i.badge}</span> : <Icon name={i.icon} class={`fi ${i.cls ?? ""}`} />;
      })()}
      <span class="git-name">{name()}</span>
      <span class="git-dir">{dir()}</span>
      <Show when={!props.staged}>
        <button
          class="git-btn"
          title={props.e.worktree === "?" ? "Delete untracked file" : "Discard changes"}
          disabled={busy()}
          onClick={(ev) => {
            ev.stopPropagation();
            void discard([props.e], false);
          }}
        >
          <Icon name="undo-2" />
        </button>
      </Show>
      <button
        class="git-btn"
        title={props.staged ? "Unstage" : "Stage"}
        disabled={busy()}
        onClick={(ev) => {
          ev.stopPropagation();
          void act(props.staged ? "unstage" : "stage", (r) => (props.staged ? ipc.gitUnstage(r, [props.e.abs]) : ipc.gitStage(r, [props.e.abs])));
        }}
      >
        <Icon name={props.staged ? "minus" : "plus"} />
      </button>
      <span class={`git-letter git-${code()}`}>{code()}</span>
    </div>
  );
}

function Section(props: { title: string; entries: GitEntry[]; staged: boolean }) {
  return (
    <Show when={props.entries.length > 0}>
      <div class="git-section">
        <span>
          {props.title} ({props.entries.length})
        </span>
        <span>
        <Show when={!props.staged}>
          <button class="git-btn" title="Discard all changes" disabled={busy()} onClick={() => void discard(props.entries, true)}>
            <Icon name="undo-2" />
          </button>
        </Show>
        <button
          class="git-btn"
          title={props.staged ? "Unstage all" : "Stage all"}
          disabled={busy()}
          onClick={() => void act(props.staged ? "unstage" : "stage", (r) => (props.staged ? ipc.gitUnstage(r, []) : ipc.gitStage(r, [])))}
        >
          <Icon name={props.staged ? "minus" : "plus"} />
        </button>
        </span>
      </div>
      <For each={props.entries}>{(e) => <Row e={e} staged={props.staged} />}</For>
    </Show>
  );
}

/** A row of the branch list: an existing branch, or "create a branch named <query>". */
type BranchRow = { create: boolean; name: string };

/** Branch switcher: a button that opens a searchable list (search box focused on open).
 * Typing a name that doesn't exist offers "Create branch" (from the current HEAD; uncommitted
 * changes carry over). `statusBar`: compact button that opens upwards (bottom status bar). */
export function BranchPicker(props: { statusBar?: boolean }) {
  const [open, setOpen] = createSignal(false);
  const [q, setQ] = createSignal("");
  const [sel, setSel] = createSignal(0);
  let wrap!: HTMLDivElement;
  let list: HTMLDivElement | undefined;
  const shown = createMemo((): BranchRow[] => {
    const raw = q().trim();
    const s = raw.toLowerCase();
    const rows = (s ? branches().filter((b) => b.toLowerCase().includes(s)) : branches()).map((name) => ({ create: false, name }));
    // Offer to create it unless a branch has exactly that name. Spaces aren't valid in names.
    if (raw && !branches().some((b) => b === raw)) rows.push({ create: true, name: raw.replace(/\s+/g, "-") });
    return rows;
  });
  const close = () => {
    setOpen(false);
    setQ("");
  };
  const pick = (row: BranchRow | undefined) => {
    if (!row) return;
    close();
    const name = row.name;
    if (row.create) void act("create branch", (r) => ipc.gitCreateBranch(r, name), `Created and switched to ${name}`);
    else if (name !== gitStatus().branch) void act("switch", (r) => ipc.gitSwitch(r, name), `Switched to ${name}`);
  };
  const move = (d: number) => {
    const n = shown().length;
    if (!n) return;
    setSel((sel() + d + n) % n);
    list?.children[sel()]?.scrollIntoView({ block: "nearest" });
  };
  createEffect(() => {
    if (!open()) return;
    const outside = (e: MouseEvent) => {
      if (!wrap.contains(e.target as Node)) close();
    };
    document.addEventListener("mousedown", outside);
    onCleanup(() => document.removeEventListener("mousedown", outside));
  });
  return (
    <div class={props.statusBar ? "branch-picker status-branch" : "git-branch branch-picker"} ref={wrap}>
      <button
        class={props.statusBar ? "status-item status-branch-btn" : "branch-btn"}
        title="Switch or create branch"
        disabled={busy()}
        onClick={() => {
          if (!open()) void refreshGit(); // branches made outside Forge
          setSel(Math.max(0, branches().indexOf(gitStatus().branch ?? "")));
          setOpen(!open());
        }}
      >
        <Show when={props.statusBar}>
          <Icon name="git-branch" />
        </Show>
        <span class="branch-name">{gitStatus().branch ?? `(detached ${gitStatus().detachedAt ?? ""})`}</span>
        <Show when={!props.statusBar}>
          <Icon name="chevron-down" />
        </Show>
      </button>
      <Show when={open()}>
        <div class={props.statusBar ? "branch-pop up" : "branch-pop"}>
          <input
            ref={(el) => queueMicrotask(() => el.focus())}
            placeholder="Search or create branch"
            spellcheck={false}
            value={q()}
            onInput={(e) => {
              setQ(e.currentTarget.value);
              setSel(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowDown") move(1);
              else if (e.key === "ArrowUp") move(-1);
              else if (e.key === "Enter") pick(shown()[sel()]);
              else if (e.key === "Escape") close();
              else return;
              e.preventDefault();
              e.stopPropagation();
            }}
          />
          <div class="branch-list" ref={list}>
            <For each={shown()} fallback={<div class="palette-empty">No matching branches</div>}>
              {(b, i) => (
                <div
                  class="menu-item"
                  classList={{ sel: i() === sel(), current: !b.create && b.name === gitStatus().branch, create: b.create }}
                  title={b.create ? `Create branch ${b.name} from ${gitStatus().branch ?? "HEAD"} and switch to it` : b.name}
                  onMouseEnter={() => setSel(i())}
                  onClick={() => pick(b)}
                >
                  {b.create ? `+ Create branch "${b.name}"` : b.name}
                </div>
              )}
            </For>
          </div>
        </div>
      </Show>
    </div>
  );
}

export function GitPanel(props: { workspace: Accessor<unknown> }) {
  onCleanup(() => clearTimeout(timer));
  const st = gitStatus;
  const staged = () => st().entries.filter((e) => e.index);
  const unstaged = () => st().entries.filter((e) => e.worktree);
  const commit = async () => {
    const msg = message();
    if (!msg.trim() || !staged().length) return;
    if (await act("commit", (r) => ipc.gitCommit(r, msg), "Committed")) setMessage("");
  };
  return (
    <div class="git-panel">
      <Show when={props.workspace()} fallback={<div class="placeholder centered">Open a folder or solution first.</div>}>
        <Show when={gitRepos().length > 1}>
          <div class="git-head">
            <Icon name="folder-open" />
            <select
              class="git-branch"
              title="Repository"
              disabled={busy()}
              value={repoSel() ?? ""}
              onChange={(e) => selectRepo(e.currentTarget.value)}
            >
              <For each={gitRepos()}>{(r) => <option value={r}>{r.split(/[\\/]/).filter(Boolean).pop() ?? r}</option>}</For>
            </select>
            <button class="git-btn" title="Rescan for repositories" onClick={() => void rescanRepos()}>
              <Icon name="refresh-cw" />
            </button>
          </div>
        </Show>
        <Show
          when={st().state === "ready"}
          fallback={
            <div class="placeholder centered">
              {st().state === "noGit" ? "Git is not installed (or not on PATH)." : "This folder is not a git repository."}
              <Show when={st().message && st().state !== "noRepo"}>
                <div class="git-msg">{st().message}</div>
              </Show>
            </div>
          }
        >
          <Show when={worktrees().length > 1}>
            <div class="git-head">
              <Icon name="folder-git-2" />
              <select
                class="git-branch"
                title="Worktree (reopens the workspace in that checkout)"
                disabled={busy()}
                value={worktrees().find((w) => w.current)?.path ?? ""}
                onChange={(e) => {
                  const el = e.currentTarget;
                  const target = el.value;
                  el.value = worktrees().find((w) => w.current)?.path ?? ""; // until the switch actually happens
                  void switchWorktree(target);
                }}
              >
                <For each={worktrees()}>
                  {(w) => (
                    <option value={w.path} disabled={w.prunable} title={w.path}>
                      {wtLabel(w)}
                    </option>
                  )}
                </For>
              </select>
            </div>
          </Show>
          <div class="git-head">
            <Icon name="git-branch" />
            <BranchPicker />
            <button
              class="git-btn"
              title="Fetch from all remotes"
              disabled={busy()}
              onClick={() => void act("fetch", (r) => ipc.gitFetch(r), "Fetched")}
            >
              <Icon name="cloud-download" />
            </button>
            <button
              class="git-btn"
              title={st().upstream ? `Pull from ${st().upstream}` : "Pull (no upstream)"}
              disabled={busy() || !st().upstream}
              onClick={() => void act("pull", (r) => ipc.gitPull(r), "Pulled")}
            >
              <Icon name="arrow-down" />
              {st().behind}
            </button>
            <button
              class="git-btn"
              title={st().upstream ? `Push to ${st().upstream}` : "Push (publishes the branch to origin)"}
              disabled={busy() || !st().branch}
              onClick={() => void act("push", (r) => ipc.gitPush(r), "Pushed")}
            >
              <Icon name="arrow-up" />
              {st().ahead}
            </button>
            <button class="git-btn" title="Refresh" onClick={() => void (gitRepos().length > 1 ? rescanRepos() : refreshGit())}>
              <Icon name="refresh-cw" />
            </button>
          </div>
          <div class="git-commit">
            <textarea
              placeholder="Commit message (Ctrl+Enter to commit)"
              value={message()}
              onInput={(e) => setMessage(e.currentTarget.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
                  e.preventDefault();
                  void commit();
                }
              }}
            />
            <button class="primary" disabled={busy() || !message().trim() || !staged().length} onClick={() => void commit()}>
              Commit
            </button>
          </div>
          <div class="git-list">
            <Section title="Staged Changes" entries={staged()} staged={true} />
            <Section title="Changes" entries={unstaged()} staged={false} />
            <Show when={!st().entries.length}>
              <div class="placeholder centered">No changes.</div>
            </Show>
            <StashSection />
          </div>
        </Show>
      </Show>
    </div>
  );
}
