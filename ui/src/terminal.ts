// Terminal panels (xterm.js over Rust PTY sessions) and the Claude Code panel.
//
// Shell terminal: closing the tab ends the shell. Claude panel: closing it only
// detaches (the session keeps running and replays when reopened); "End
// session" stops Claude gracefully.
import { Channel, invoke } from "@tauri-apps/api/core";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import type { IContentRenderer } from "dockview-core";
import { createEffect, createRoot, createSignal } from "solid-js";
import { onThemeChange, theme, xtermTheme } from "./theme";

export type ClaudeState = "none" | "starting" | "running" | "awaitingInput" | "exited";
export const [claudeState, setClaudeState] = createSignal<ClaudeState>("none");
let claudeSession: number | null = null;

let workspaceRoot: () => string | undefined = () => undefined;
export function setTerminalWorkspace(f: () => string | undefined) {
  workspaceRoot = f;
}

const FONT = '"JetBrains Mono", "Cascadia Mono", "Cascadia Code", "SF Mono", Menlo, Consolas, monospace';

function makeTerm(host: HTMLElement) {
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
  onThemeChange((t) => (term.options.theme = xtermTheme(t)));
  return { term, fit };
}

function dataChannel(term: Terminal) {
  const ch = new Channel<ArrayBuffer>();
  ch.onmessage = (buf) => term.write(new Uint8Array(buf));
  return ch;
}

function wire(term: Terminal, fit: FitAddon, host: HTMLElement, session: () => number | null) {
  term.onData((data) => {
    const s = session();
    if (s !== null) void invoke("term_write", { session: s, data });
  });
  const ro = new ResizeObserver(() => {
    if (!host.isConnected || host.clientWidth === 0) return;
    fit.fit();
    const s = session();
    if (s !== null) void invoke("term_resize", { session: s, cols: term.cols, rows: term.rows });
  });
  ro.observe(host);
  return ro;
}

export function shellPanel(): IContentRenderer {
  const element = document.createElement("div");
  element.className = "term-panel";
  const host = document.createElement("div");
  host.className = "term-host";
  element.append(host);
  let session: number | null = null;
  let ro: ResizeObserver | undefined;
  let term: Terminal | undefined;
  return {
    element,
    init() {
      requestAnimationFrame(async () => {
        const made = makeTerm(host);
        term = made.term;
        made.fit.fit();
        ro = wire(made.term, made.fit, host, () => session);
        try {
          const r = await invoke<{ session: number; attachment: number }>("term_open_shell", {
            cwd: workspaceRoot() ?? ".",
            cols: made.term.cols,
            rows: made.term.rows,
            onData: dataChannel(made.term),
          });
          session = r.session;
        } catch (e) {
          made.term.write(`\r\n\x1b[31mCould not start shell: ${e}\x1b[0m\r\n`);
        }
      });
    },
    dispose() {
      ro?.disconnect();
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
  const start = document.createElement("button");
  start.className = "ghost";
  start.textContent = "New session";
  start.hidden = true;
  header.append(title, badge, document.createElement("span"), end);
  const hint = document.createElement("div");
  hint.className = "claude-hint";
  const host = document.createElement("div");
  host.className = "term-host";
  element.append(header, hint, host);

  let attachment: number | null = null;
  let ro: ResizeObserver | undefined;
  let term: Terminal | undefined;
  let fitAddon: FitAddon | undefined;
  const renderBadge = () => {
    const s = claudeState();
    badge.textContent = STATE_LABEL[s];
    badge.dataset.state = s;
    end.disabled = s === "none" || s === "exited";
    start.hidden = true; // the empty-state hint has the start button
    // Empty state: explain where Claude will run and offer to start it.
    const root = workspaceRoot();
    const idle = s === "none" || s === "exited";
    hint.hidden = !idle;
    host.style.display = s === "none" ? "none" : "";
    hint.replaceChildren();
    if (!idle) return;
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

  const open = async () => {
    if (!term || !fitAddon) return;
    const root = workspaceRoot();
    if (!root) return;
    setClaudeState("starting");
    const onState = new Channel<{ state: ClaudeState; exitCode: number | null }>();
    onState.onmessage = (s) => setClaudeState(s.state);
    try {
      const r = await invoke<{ session: number; attachment: number }>("claude_open", {
        workspace: root,
        cols: term.cols,
        rows: term.rows,
        onData: dataChannel(term),
        onState,
      });
      claudeSession = r.session;
      attachment = r.attachment;
    } catch (e) {
      setClaudeState("none");
      term.write(`\r\n\x1b[31m${e}\x1b[0m\r\n\x1b[2mInstall Claude Code (https://code.claude.com) and reopen this panel.\x1b[0m\r\n`);
    }
  };

  end.onclick = async () => {
    if (claudeSession === null) return;
    const s = claudeSession;
    claudeSession = null;
    await invoke("term_close", { session: s });
    setClaudeState("exited");
  };
  start.onclick = () => {
    term?.reset();
    void open();
  };

  return {
    element,
    init() {
      disposeBadge = createRoot((dispose) => (createEffect(renderBadge), dispose));
      requestAnimationFrame(() => {
        const made = makeTerm(host);
        term = made.term;
        fitAddon = made.fit;
        made.fit.fit();
        ro = wire(made.term, made.fit, host, () => claudeSession);
        // Re-attach to a live session; otherwise wait for "Start Claude Code".
        if (claudeSession !== null && claudeState() !== "exited") void open();
      });
    },
    dispose() {
      disposeBadge?.();
      ro?.disconnect();
      // Detach only: Claude keeps working while the panel is closed.
      if (attachment !== null) void invoke("term_detach", { attachment });
      term?.dispose();
    },
  };
}
