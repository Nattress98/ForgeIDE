// Git panel (SLICE-11): staged/unstaged changes, stage/unstage, commit, branch
// switcher, pull/push. All git work happens in Rust (`forge_core::git`, via the
// git CLI); this refreshes on file-watcher events (debounced) and after each action.
import { listen } from "@tauri-apps/api/event";
import { For, Show, createEffect, createMemo, createRoot, createSignal, onCleanup, type Accessor } from "solid-js";
import { ipc, type GitEntry, type GitStatus } from "./ipc";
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
const [message, setMessage] = createSignal("");
const [busy, setBusy] = createSignal(false);

let getRoot: () => string | undefined = () => undefined;
let timer: ReturnType<typeof setTimeout> | undefined;
let epoch = 0;

export async function refreshGit() {
  const root = getRoot();
  const my = ++epoch;
  if (!root) return setGitStatus(EMPTY);
  try {
    const st = await ipc.gitStatus(root);
    if (my !== epoch) return;
    setGitStatus(st);
    if (st.state === "ready") {
      const b = await ipc.gitBranches(root).catch(() => ({ names: [] as string[], current: null }));
      if (my === epoch) setBranches(b.names);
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
  createRoot(() => createEffect(() => (root(), void refreshGit())));
  void listen("fs-changed", scheduleRefresh);
  void listen("doc-external", scheduleRefresh);
  // The watcher ignores .git, so commits/switches from the terminal (or Claude) are
  // picked up by focus and a light poll instead.
  window.addEventListener("focus", scheduleRefresh);
  setInterval(() => document.visibilityState === "visible" && !busy() && void refreshGit(), 5000);
}

/** Run a git action, surface failures in Output + a toast, then refresh. */
async function act(what: string, f: (root: string) => Promise<unknown>, ok?: string): Promise<boolean> {
  const root = getRoot();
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
  const root = getRoot();
  if (!root) return;
  try {
    if (e.worktree === "D") return toast("File is deleted in the working copy");
    await openGitDiff(e.abs, await ipc.gitShowHead(root, e.abs));
  } catch (err) {
    appendOutput(`git diff ${e.path}: ${err}`);
    toast(`Could not open diff: ${String(err).split("\n")[0]}`);
  }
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
        <button
          class="git-btn"
          title={props.staged ? "Unstage all" : "Stage all"}
          disabled={busy()}
          onClick={() => void act(props.staged ? "unstage" : "stage", (r) => (props.staged ? ipc.gitUnstage(r, []) : ipc.gitStage(r, [])))}
        >
          <Icon name={props.staged ? "minus" : "plus"} />
        </button>
      </div>
      <For each={props.entries}>{(e) => <Row e={e} staged={props.staged} />}</For>
    </Show>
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
          <div class="git-head">
            <Icon name="git-branch" />
            <select
              class="git-branch"
              disabled={busy()}
              value={st().branch ?? ""}
              onChange={(e) => {
                const name = e.currentTarget.value;
                void act("switch", (r) => ipc.gitSwitch(r, name), `Switched to ${name}`);
              }}
            >
              <Show when={!st().branch}>
                <option value="">{`(detached ${st().detachedAt ?? ""})`}</option>
              </Show>
              <For each={branches()}>{(b) => <option value={b}>{b}</option>}</For>
            </select>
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
            <button class="git-btn" title="Refresh" onClick={() => void refreshGit()}>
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
          </div>
        </Show>
      </Show>
    </div>
  );
}
