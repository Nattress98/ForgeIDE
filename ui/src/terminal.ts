// Terminal panels (xterm.js over Rust PTY sessions) and the Claude Code panel.
//
// Shell terminal: closing the tab ends the shell. Claude panel: closing it only
// detaches (the session keeps running and replays when reopened); "End
// session" stops Claude gracefully.
//
// Both panels share `makeTerm` + `wire`: the terminal is fitted only while its
// host is laid out (visible, non-zero size), the PTY is resized whenever the
// fitted size changes or a session becomes known, and clicking/activating the
// panel focuses xterm.
import { Channel, invoke } from "@tauri-apps/api/core";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import type { IContentRenderer } from "dockview-core";
import { ask, message } from "@tauri-apps/plugin-dialog";
import { createEffect, createRoot, createSignal, onCleanup } from "solid-js";
import { onThemeChange, theme, xtermTheme } from "./theme";

export type ClaudeState = "none" | "starting" | "running" | "awaitingInput" | "exited";
export const [claudeState, setClaudeState] = createSignal<ClaudeState>("none");
let claudeSession: number | null = null;

// ---- Headroom (optional token-compression proxy for Claude Code).
// The toggle is persisted and takes effect the next time a Claude session
// starts (a running session is never killed by flipping it).
const HEADROOM_KEY = "forge.headroom";
export const [headroomEnabled, setHeadroomEnabled] = createSignal(localStorage.getItem(HEADROOM_KEY) === "1");
/** Proxy port of the running wrapped session, or null. */
export const [headroomPort, setHeadroomPort] = createSignal<number | null>(null);
export interface HeadroomStats {
  tokensSaved: number | null;
  savingsPercent: number | null;
  savingsUsd: number | null;
}
/** null until the proxy answers /stats. */
export const [headroomStats, setHeadroomStats] = createSignal<HeadroomStats | null>(null);

const INSTALL_CMD = 'uv tool install --python 3.13 "headroom-ai[all]"';

export async function toggleHeadroom() {
  if (headroomEnabled()) {
    localStorage.setItem(HEADROOM_KEY, "0");
    setHeadroomEnabled(false);
    if (claudeSession !== null && claudeState() !== "exited") {
      await message("Headroom is off for the next Claude session. The running session keeps using it until you end it.", { title: "Headroom", kind: "info" });
    }
    return;
  }
  const st = await invoke<{ installed: boolean; version: string | null }>("headroom_status");
  if (!st.installed) {
    await message(
      `Headroom is not installed.\n\nInstall it with:\n  ${INSTALL_CMD}\nor:\n  pip install "headroom-ai[all]"\n\nThen turn this option on again.`,
      { title: "Headroom not found", kind: "warning" },
    );
    return;
  }
  const ok = await ask(
    "Headroom compresses Claude Code's context through a local proxy.\n\n" +
      "- It routes Claude traffic through a proxy on this machine that sees your prompts and responses.\n" +
      "- It writes .claude/settings.local.json and .headroom_* sidecar files in your project (add them to .gitignore).\n" +
      "- Forge turns Headroom's anonymous telemetry off.\n" +
      "- Remote Control is disabled while Claude is proxied.\n" +
      "- Small prompts save little.\n\n" +
      "Applies the next time a Claude session starts. Enable it?",
    { title: "Use Headroom (token compression)", kind: "warning", okLabel: "Enable", cancelLabel: "Cancel" },
  );
  if (!ok) return;
  localStorage.setItem(HEADROOM_KEY, "1");
  setHeadroomEnabled(true);
  if (claudeSession !== null && claudeState() !== "exited") {
    await message("Headroom will be used the next time a Claude session starts (End session, then start again).", { title: "Headroom", kind: "info" });
  }
}

// Poll the proxy's /stats every 5 s while a wrapped session is up.
createRoot(() => {
  createEffect(() => {
    const port = headroomPort();
    if (port === null) return setHeadroomStats(null);
    const poll = async () => {
      const s = await invoke<HeadroomStats | null>("headroom_stats", { port }).catch(() => null);
      if (headroomPort() === port) setHeadroomStats(s);
    };
    void poll();
    const t = setInterval(poll, 5000);
    onCleanup(() => clearInterval(t));
  });
  createEffect(() => {
    const s = claudeState();
    if (s === "none" || s === "exited") setHeadroomPort(null);
  });
});

let workspaceRoot: () => string | undefined = () => undefined;
export function setTerminalWorkspace(f: () => string | undefined) {
  workspaceRoot = f;
}

const FONT = '"JetBrains Mono", "Cascadia Mono", "Cascadia Code", "SF Mono", Menlo, Consolas, monospace';

export function makeTerm(host: HTMLElement) {
  const term = new Terminal({
    fontFamily: FONT,
    fontSize: 12,
    lineHeight: 1.2,
    cursorBlink: false,
    allowProposedApi: false,
    scrollback: 5000,
    theme: xtermTheme(theme()),
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.open(host);
  const offTheme = onThemeChange((t) => (term.options.theme = xtermTheme(t)));
  return { term, fit, offTheme };
}

export function dataChannel(term: Terminal) {
  const ch = new Channel<ArrayBuffer>();
  ch.onmessage = (buf) => term.write(new Uint8Array(buf));
  return ch;
}

/** Keystrokes -> PTY, and keep the PTY size equal to the fitted size. */
export function wire(term: Terminal, fit: FitAddon, host: HTMLElement, session: () => number | null) {
  // One write in flight at a time: keeps input in order (the command runs off the
  // main thread) and coalesces whatever arrives meanwhile into a single call.
  let pending = "";
  let writing = false;
  const send = async (data: string) => {
    pending += data;
    if (writing) return;
    writing = true;
    try {
      while (pending) {
        const s = session();
        const chunk = pending;
        pending = "";
        if (s !== null) await invoke("term_write", { session: s, data: chunk }).catch(() => undefined);
      }
    } finally {
      writing = false;
    }
  };
  const input = term.onData((data) => void send(data));
  // Ctrl+V: let the webview paste (xterm then sends the text as one bracketed paste)
  // instead of sending ^V, which makes Claude shell out to read the clipboard itself.
  // Ctrl+C with a selection (or Ctrl+Shift+C): copy instead of sending ^C, as in
  // Windows Terminal / VS Code. With nothing selected Ctrl+C still interrupts.
  term.attachCustomKeyEventHandler((e) => {
    if (e.type !== "keydown" || !(e.ctrlKey || e.metaKey) || e.altKey) return true;
    const k = e.key.toLowerCase();
    if (k === "v" && !e.shiftKey) return false;
    if (k === "c" && (e.shiftKey || term.hasSelection())) {
      e.preventDefault();
      const text = term.getSelection();
      if (text) void navigator.clipboard.writeText(text).catch(() => undefined);
      term.clearSelection();
      return false;
    }
    return true;
  });
  // No text on the clipboard (an image): forward ^V so Claude can still attach it.
  const onPaste = (e: ClipboardEvent) => {
    if (e.clipboardData?.getData("text/plain")) return;
    e.preventDefault();
    e.stopPropagation();
    void send("\x16");
  };
  host.addEventListener("paste", onPaste, true);
  /** Fit to the host (only when it is actually laid out) and tell the PTY.
   * Returns false while the host is hidden or detached. */
  const sync = () => {
    if (!host.isConnected || host.clientWidth === 0 || host.clientHeight === 0) return false;
    fit.fit();
    const s = session();
    if (s !== null) void invoke("term_resize", { session: s, cols: term.cols, rows: term.rows });
    return true;
  };
  const ro = new ResizeObserver(sync);
  ro.observe(host);
  return {
    sync,
    dispose() {
      ro.disconnect();
      input.dispose();
      host.removeEventListener("paste", onPaste, true);
    },
  };
}

/** Focus xterm when the panel is clicked or becomes the active tab, and re-fit
 * (it may have been hidden or moved while inactive). */
export function focusOnActivate(
  element: HTMLElement,
  params: { api: { onDidActiveChange: (f: (e: { isActive: boolean }) => void) => { dispose(): void } } },
  term: () => Terminal | undefined,
  sync: () => () => boolean,
) {
  element.addEventListener("mousedown", () => term()?.focus());
  return params.api.onDidActiveChange((e) => {
    if (!e.isActive) return;
    requestAnimationFrame(() => {
      sync()();
      term()?.focus();
    });
  });
}

export function shellPanel(): IContentRenderer {
  const element = document.createElement("div");
  element.className = "term-panel";
  const host = document.createElement("div");
  host.className = "term-host";
  element.append(host);
  let session: number | null = null;
  let disposed = false;
  let ctl: ReturnType<typeof wire> | undefined;
  let term: Terminal | undefined;
  let offTheme: (() => void) | undefined;
  let activeSub: { dispose(): void } | undefined;
  /** Workspace folder the shell was last put in. */
  let cwd: string | undefined;
  let opening = false;
  /** Start a shell in the workspace folder (the app's own folder when none is open). */
  const start = async () => {
    const t = term;
    if (!t || opening || disposed) return;
    opening = true;
    try {
      const root = workspaceRoot();
      const r = await invoke<{ session: number; attachment: number }>("term_open_shell", {
        cwd: root ?? ".",
        cols: t.cols,
        rows: t.rows,
        onData: dataChannel(t),
      });
      if (disposed) {
        void invoke("term_close", { session: r.session });
        return;
      }
      session = r.session;
      cwd = root;
      ctl?.sync(); // the host may have been resized/hidden while the shell started
    } catch (e) {
      t.write(`\r\n\x1b[31mCould not start shell: ${e}\x1b[0m\r\n`);
    } finally {
      opening = false;
    }
    follow(); // the workspace may have changed while the shell started
  };
  // Follow the workspace: when a folder or solution is opened, replace the shell
  // with a fresh one started in that folder.
  const follow = () => {
    const root = workspaceRoot();
    if (session === null || opening || !root || root === cwd) return;
    void invoke("term_close", { session });
    session = null;
    term?.reset();
    void start();
  };
  const stopFollow = createRoot((dispose) => {
    createEffect(() => (workspaceRoot(), follow()));
    return dispose;
  });
  return {
    element,
    init(params) {
      activeSub = focusOnActivate(element, params, () => term, () => () => ctl?.sync() ?? false);
      requestAnimationFrame(async () => {
        if (disposed) return;
        const made = makeTerm(host);
        term = made.term;
        offTheme = made.offTheme;
        ctl = wire(made.term, made.fit, host, () => session);
        ctl.sync();
        await start();
      });
    },
    dispose() {
      disposed = true;
      stopFollow();
      activeSub?.dispose();
      ctl?.dispose();
      offTheme?.();
      if (session !== null) void invoke("term_close", { session });
      term?.dispose();
    },
  };
}

const STATE_LABEL: Record<ClaudeState, string> = {
  none: "Not started",
  starting: "Starting…",
  running: "Working",
  awaitingInput: "Waiting for you",
  exited: "Session ended",
};

export function claudePanel(): IContentRenderer {
  const element = document.createElement("div");
  element.className = "term-panel claude-panel";
  const header = document.createElement("div");
  header.className = "claude-header";
  const badge = document.createElement("span");
  badge.className = "claude-state";
  const title = document.createElement("span");
  title.className = "claude-title";
  title.innerHTML = `<span class="claude-mark">✳</span> Claude Code`;
  const end = document.createElement("button");
  end.className = "ghost";
  end.textContent = "End session";
  end.title = "Stop Claude Code (Ctrl+C twice, then force)";
  header.append(title, badge, document.createElement("span"), end);
  const hint = document.createElement("div");
  hint.className = "claude-hint";
  const host = document.createElement("div");
  host.className = "term-host";
  element.append(header, hint, host);

  let attachment: number | null = null;
  let disposed = false;
  let ctl: ReturnType<typeof wire> | undefined;
  let term: Terminal | undefined;
  let offTheme: (() => void) | undefined;
  let activeSub: { dispose(): void } | undefined;
  const renderBadge = () => {
    const s = claudeState();
    badge.textContent = STATE_LABEL[s];
    badge.dataset.state = s;
    end.disabled = s === "none" || s === "exited";
    // Empty state: explain where Claude will run and offer to start it.
    const root = workspaceRoot();
    const idle = s === "none" || s === "exited";
    hint.hidden = !idle;
    // Hidden while "none": xterm must not be fitted until it is shown again.
    host.style.display = s === "none" ? "none" : "";
    hint.replaceChildren();
    if (!idle) {
      // The host just became visible: fit once layout has happened.
      if (ctl) requestAnimationFrame(() => ctl?.sync());
      return;
    }
    const msg = document.createElement("div");
    if (root) {
      msg.innerHTML = `Claude Code will run in <b></b>, using your installed CLI, sign-in and permission settings.`;
      msg.querySelector("b")!.textContent = root;
      const go = document.createElement("button");
      go.className = "primary";
      go.textContent = s === "exited" ? "Start a new session" : "Start Claude Code";
      go.onclick = () => (term?.reset(), void open());
      hint.append(msg, go);
    } else {
      msg.textContent = "Open a solution or folder first: Claude Code runs in the workspace directory.";
      hint.append(msg);
    }
  };
  let disposeBadge: (() => void) | undefined;

  const open = async (noHeadroom = false) => {
    if (!term || !ctl) return;
    const root = workspaceRoot();
    if (!root) return;
    const t = term;
    setClaudeState("starting"); // un-hides the host
    void host.offsetWidth; // force layout so the fit below sees the real size
    ctl.sync();
    const startedAt = Date.now();
    let wrapped = false;
    let asked = false;
    const onState = new Channel<{ state: ClaudeState; exitCode: number | null }>();
    onState.onmessage = (s) => {
      setClaudeState(s.state);
      // A wrapped session that dies quickly with an error: ask, never fall back silently.
      if (s.state === "exited" && wrapped && !asked && (s.exitCode ?? 0) !== 0 && Date.now() - startedAt < 10_000) {
        asked = true;
        void ask("Headroom failed to start. Launch Claude without Headroom?", {
          title: "Headroom",
          kind: "warning",
          okLabel: "Launch without Headroom",
          cancelLabel: "Cancel",
        }).then((yes) => {
          if (yes) {
            term?.reset();
            void open(true);
          }
        });
      }
    };
    try {
      const r = await invoke<{ session: number; attachment: number; headroom: boolean; headroomPort: number | null }>("claude_open", {
        workspace: root,
        cols: t.cols,
        rows: t.rows,
        onData: dataChannel(t),
        onState,
        headroom: headroomEnabled() && !noHeadroom,
      });
      wrapped = r.headroom;
      setHeadroomPort(r.headroom && claudeState() !== "exited" ? r.headroomPort : null);
      if (headroomEnabled() && !noHeadroom && !r.headroom) {
        t.write("\r\n\x1b[33mHeadroom was not found; started Claude without it.\x1b[0m\r\n");
      }
      claudeSession = r.session;
      if (disposed) {
        // Panel went away while the session was starting: detach right away.
        void invoke("term_detach", { attachment: r.attachment });
        return;
      }
      attachment = r.attachment;
      ctl.sync(); // size may have changed while starting; always tell the PTY
      t.focus();
    } catch (e) {
      setClaudeState("none");
      t.write(`\r\n\x1b[31m${e}\x1b[0m\r\n\x1b[2mInstall Claude Code (https://code.claude.com) and reopen this panel.\x1b[0m\r\n`);
    }
  };

  end.onclick = async () => {
    if (claudeSession === null) return;
    const s = claudeSession;
    claudeSession = null;
    await invoke("term_close", { session: s });
    setClaudeState("exited");
  };

  return {
    element,
    init(params) {
      disposeBadge = createRoot((dispose) => (createEffect(renderBadge), dispose));
      activeSub = focusOnActivate(element, params, () => term, () => () => ctl?.sync() ?? false);
      requestAnimationFrame(() => {
        if (disposed) return;
        const made = makeTerm(host);
        term = made.term;
        offTheme = made.offTheme;
        ctl = wire(made.term, made.fit, host, () => claudeSession);
        ctl.sync();
        // Re-attach to a live session; otherwise wait for "Start Claude Code".
        if (claudeSession !== null && claudeState() !== "exited") void open();
      });
    },
    dispose() {
      disposed = true;
      activeSub?.dispose();
      disposeBadge?.();
      ctl?.dispose();
      offTheme?.();
      // Detach only: Claude keeps working while the panel is closed.
      if (attachment !== null) void invoke("term_detach", { attachment });
      attachment = null;
      term?.dispose();
    },
  };
}
