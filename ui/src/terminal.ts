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
  const offTheme = onThemeChange((t) => (term.options.theme = xtermTheme(t)));
  return { term, fit, offTheme };
}

function dataChannel(term: Terminal) {
  const ch = new Channel<ArrayBuffer>();
  ch.onmessage = (buf) => term.write(new Uint8Array(buf));
  return ch;
}

/** Keystrokes -> PTY, and keep the PTY size equal to the fitted size. */
function wire(term: Terminal, fit: FitAddon, host: HTMLElement, session: () => number | null) {
  const input = term.onData((data) => {
    const s = session();
    if (s !== null) void invoke("term_write", { session: s, data });
  });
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
    },
  };
}

/** Focus xterm when the panel is clicked or becomes the active tab, and re-fit
 * (it may have been hidden or moved while inactive). */
function focusOnActivate(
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
        try {
          const r = await invoke<{ session: number; attachment: number }>("term_open_shell", {
            cwd: workspaceRoot() ?? ".",
            cols: made.term.cols,
            rows: made.term.rows,
            onData: dataChannel(made.term),
          });
          if (disposed) {
            void invoke("term_close", { session: r.session });
            return;
          }
          session = r.session;
          ctl.sync(); // the host may have been resized/hidden while the shell started
        } catch (e) {
          made.term.write(`\r\n\x1b[31mCould not start shell: ${e}\x1b[0m\r\n`);
        }
      });
    },
    dispose() {
      disposed = true;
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

  const open = async () => {
    if (!term || !ctl) return;
    const root = workspaceRoot();
    if (!root) return;
    const t = term;
    setClaudeState("starting"); // un-hides the host
    void host.offsetWidth; // force layout so the fit below sees the real size
    ctl.sync();
    const onState = new Channel<{ state: ClaudeState; exitCode: number | null }>();
    onState.onmessage = (s) => setClaudeState(s.state);
    try {
      const r = await invoke<{ session: number; attachment: number }>("claude_open", {
        workspace: root,
        cols: t.cols,
        rows: t.rows,
        onData: dataChannel(t),
        onState,
      });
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
