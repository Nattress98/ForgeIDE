# FORGE-005: Integrated Terminal, Claude Code Hosting, Headroom

Research only. Date of research: 2026-11-30. Brief refs: project_brief.md sections 11 and 16.
Local facts: `claude --version` returned `2.1.332 (Claude Code)`; `claude --help` reviewed. Claude Code docs now live at `code.claude.com/docs` (the old docs.anthropic.com paths redirect there).
Convention: claims I could not confirm from a primary source are marked **UNVERIFIED**. Several pages were read through a summarising fetch tool, so version numbers and quoted details should be re-checked at implementation time.

---

## 1. Recommendation (summary)

| Concern | Choice |
|---|---|
| PTY layer | `portable-pty` 0.9.0 (MIT, wezterm), with a **sideloaded `conpty.dll` + `OpenConsole.exe`** shipped next to the Windows binary. portable-pty already prefers a sideloaded copy. |
| Renderer | `@xterm/xterm` 6.0.0 (MIT) + `addon-fit`, `addon-unicode11`, `addon-search`, `addon-serialize`, and `addon-webgl` as **opt-in with automatic fallback to the DOM renderer**. |
| Transport | Tauri v2 `Channel<InvokeResponseBody>` sending **raw bytes** (arrives as `ArrayBuffer`). Do not use Tauri events. Ack-based flow control. Keystrokes go back through a normal `invoke` command. |
| Claude session | A managed terminal **profile** (`kind = claude`) on the same `TerminalSession` machinery. The session lives in Rust and views attach and detach, so closing or hiding the panel does not have to kill it. |
| Awaiting-input detection | Forge-injected **hooks** (`claude --settings <json>`): `UserPromptSubmit` means running, `Stop` / `StopFailure` / `PermissionRequest` mean awaiting input, plus PTY-activity heuristics to cover the documented gaps. See section 5. |
| Headroom | Optional, off by default. Launch `headroom wrap claude` instead of `claude` when enabled. Detect with `headroom --version`. Read savings from the proxy's `GET /stats`. Force Headroom telemetry off. |
| Custom Rust terminal (alacritty_terminal / wezterm-term + own renderer) | Rejected for v1. Possible later use as a headless Rust-side screen model. |

---

## 2. PTY layer

### 2.1 Candidates

| Crate | Version / date | Licence | Platforms | Notes |
|---|---|---|---|---|
| `portable-pty` | 0.9.0, crates.io updated 2025-02-11 (~33M total downloads) | MIT | Unix + Windows ConPTY | Lives in the wezterm repo (https://github.com/wezterm/wezterm). Sync reader/writer API. Used by a production terminal. Source: https://crates.io/crates/portable-pty |
| `pty-process` | 0.5.4, 2026-10-19 | MIT | Unix; Windows support not stated on docs.rs (**UNVERIFIED**, likely Unix-only) | Wraps `std`/`tokio` `Command`. Optional `async` feature. https://docs.rs/pty-process |
| `conpty` | 0.7.0, 2024-09-23 | MIT | Windows only | Thin ConPTY binding, stale. https://crates.io/crates/conpty |
| `conpty-oxide` | 0.1.x | UNVERIFIED | Windows only | Newer, checks that a matching conpty.dll/OpenConsole.exe pair is loaded. Immature. https://docs.rs/conpty-oxide |

Decision: **portable-pty**. It is the only maintained crate covering all three OSes with one API. The crate's last release is about 21 months old as of today (**check wezterm repo commit activity before committing**). The code is small enough to vendor or fork if it stalls.

### 2.2 Windows ConPTY facts (from portable-pty source and node-pty)

Source: https://docs.rs/crate/portable-pty/latest/source/src/win/psuedocon.rs

- Minimum OS: portable-pty panics with "Windows 10 October 2018 or newer is required" when `kernel32` has no ConPTY. That is Windows 10 1809. node-pty's README says "Windows 10 version 1809 (build 18309) or later is now required" and that winpty support was removed (https://github.com/microsoft/node-pty). The build number there looks inconsistent with 1809, which is build 17763 (**flag, not verified**). Forge should state Windows 10 1809+ as the floor, and realistically target Windows 10 22H2 / Windows 11.
- Sideloading: `load_conpty()` tries a sideloaded `conpty.dll` first, with the code comment "We prefer to use a sideloaded conpty.dll and openconsole.exe host deployed alongside the application", then falls back to the inbox `kernel32` functions. It opens the bare filename, so the exact search path is not shown. Place both files beside the Forge executable.
- Flags passed to `CreatePseudoConsole`: `INHERIT_CURSOR | RESIZE_QUIRK | WIN32_INPUT_MODE`. `PSEUDOCONSOLE_PASSTHROUGH_MODE (0x8)` is defined but unused (`#[allow(dead_code)]`). Passthrough mode would reduce ConPTY re-rendering of full-screen TUIs, which is relevant to Claude Code. It could be tried in a fork, but it needs a recent OpenConsole. **UNVERIFIED** whether it is stable enough.
- Resize: `MasterPty::resize` calls `ResizePseudoConsole` with cols/rows only (pixel size is ignored). `take_writer` succeeds once. The master and slave share one mutex, so a slow `spawn_command` blocks `resize` (source: https://raw.githubusercontent.com/wezterm/wezterm/main/pty/src/win/conpty.rs).
- Resize and reflow: a microsoft/terminal issue reports that growing the buffer makes ConPTY re-emit reflowed content that overwrites the screen. A newer conpty.dll with `RESIZE_QUIRK` helped, but a Microsoft maintainer cautions the host terminal must reflow identically (https://github.com/microsoft/terminal/issues/16911). xterm.js exposes a `windowsPty` option (`backend: 'conpty'`, `buildNumber`) so it can adjust its own reflow to match (https://xtermjs.org/docs/api/terminal/interfaces/iwindowspty/). Its exact behaviour is not documented on that page. Set it on Windows. Debounce `fit()` and send resize only after the size settles.
- Ctrl+C: write byte `0x03` to the PTY input. ConPTY turns it into a console control event for line-mode programs. Claude Code receives it as a key (it handles Ctrl+C itself: interrupt, then clear, then exit on second press: https://code.claude.com/docs/en/interactive-mode). Press-twice-to-exit semantics matter for the "close panel" UX. I found no portable-pty-specific Ctrl+C bug (**UNVERIFIED**, needs a test).
- Process-tree kill: portable-pty `Child::kill` terminates the direct child. Whether descendants are reaped is **UNVERIFIED**. Use a Windows Job Object (`KILL_ON_JOB_CLOSE`) per session on Windows, and `killpg` on the session's process group on Unix. Exception: Headroom's proxy is deliberately detached (see section 6).

### 2.3 How VS Code (node-pty) handles the same issues

- node-pty is MIT, ConPTY-only on Windows (winpty removed), requires 1809+. The repo contains `third_party/conpty/<version>` (a vendored ConPTY build) and a build diff shows `conpty.dll` and `OpenConsole.exe` copied into a `conpty` folder. A VS Code issue references a setting `terminal.integrated.windowsUseConptyDll` for using the bundled DLL (https://github.com/microsoft/vscode/issues/311370, https://github.com/microsoft/vscode/issues/293524). This confirms the sideload pattern is what VS Code does, but I could not confirm which is the VS Code default (**UNVERIFIED**).
- Claude Code's own docs say that in the VS Code integrated terminal `/terminal-setup` sets `terminal.integrated.gpuAcceleration` to `"off"` "to prevent garbled text" (https://code.claude.com/docs/en/terminal-config). That is direct evidence that **the xterm.js WebGL renderer has produced garbled Claude Code output**, so Forge must not hard-depend on WebGL.
- macOS / Linux: plain `openpty`/`forkpty`; Forge must set `TERM`, `COLORTERM`, a UTF-8 locale and the controlling terminal correctly. portable-pty does the latter. On macOS, GUI-launched apps do not inherit the shell PATH, so resolve `claude` using a login-shell PATH probe (see section 4).

### 2.4 Windows distribution detail

OpenConsole.exe/conpty.dll come from the Windows Terminal / "Microsoft.Windows.Console.ConPTY" NuGet package (MIT; **UNVERIFIED**, not fetched). Pin a version, check signatures in the installer, and add to the licence/NOTICE file.

---

## 3. Terminal renderer

### 3.1 xterm.js

- `@xterm/xterm` 6.0.0, MIT (npm registry, publish timestamp implies ~2025-12-22). Addons are separate `@xterm/addon-*` packages. `@xterm/addon-webgl` is 0.19.0, MIT. Source: https://github.com/xtermjs/xterm.js. The addon list on the repo includes fit, webgl, unicode11, unicode-graphemes (experimental), search, serialize, clipboard, image, web-links, ligatures, plus attach, progress, web-fonts, and a **program-status** addon (see section 5.3). `addon-canvas` is not listed on the repo page. It appears to be removed or deprecated in 6.x (**UNVERIFIED**), so the fallback is the built-in DOM renderer.
- Throughput: xterm.js buffers writes and parses in under-16 ms slices, at roughly 5-35 MB/s. The internal buffer is capped at about 50 MB and data beyond that is dropped. The guide recommends watermark flow control (HIGH 100000 / LOW 10000 in its example; HIGH should not exceed about 500K for snappy keystrokes) (https://xtermjs.org/docs/guides/flowcontrol/).
- Claude Code behaviour on an xterm.js host: the docs treat "VS Code and similar xterm.js-based terminals" as supported hosts (link handling deferred to the terminal; Shift+Enter needs a keybinding).

### 3.2 WebView matrix

| Platform | WebView | WebGL | Plan |
|---|---|---|---|
| Windows | WebView2 (Chromium) | WebGL2 normally available (ANGLE/D3D11). UNVERIFIED for locked-down VMs / RDP. | Auto-detect, WebGL on by default only if self-test passes. |
| macOS | WKWebView | WebGL2 expected on current macOS. UNVERIFIED in this research. | Same. |
| Linux | WebKitGTK | Risky. Tauri docs: on some setups (NVIDIA, some AMD/Wayland) the DMABUF renderer yields blank windows; WebGL2 context creation can **succeed while backed by a software rasteriser**, and `WEBGL_debug_renderer_info` is not trustworthy, so the frontend cannot tell. Tauri recommends a non-WebGL fallback and a user setting. https://v2.tauri.app/develop/debug/linux-graphics/ | **DOM renderer by default on Linux**, WebGL as an opt-in setting. |

Rule for all platforms: handle `webglcontextlost` by disposing the addon and falling back to DOM. Offer a "Terminal GPU acceleration: auto / on / off" setting. Given the VS Code/Claude garbling report, ship Claude-panel default = `auto` with a documented off switch, and run a visual smoke test (screenshot diff of a canned Claude-style TUI frame) in CI for both renderers.

### 3.3 Custom Rust renderer (alacritty_terminal / wezterm-term)

- `alacritty_terminal` 0.26.0, Apache-2.0, updated 2026-04-06 (https://crates.io/crates/alacritty_terminal). `wezterm-term` is in the wezterm repo (MIT; I did not verify whether it is published on crates.io).
- Both give a Rust-side VT state machine, not a renderer. A custom renderer inside a webview means shipping grid diffs to a canvas: re-implementing selection, IME, accessibility, ligatures, links, search, font fallback. Large cost, no user-visible win over xterm.js. **Rejected for v1.**
- Useful later: a headless Rust-side screen model per session would give exact screen snapshots for reattach and cheap "is the prompt visible" heuristics. xterm.js `addon-serialize` covers the reattach need for now.

### 3.4 Transport from Rust to the webview

Tauri v2 findings:
- Events: JSON strings, "not designed for low latency or high throughput", "not suitable for bigger messages", async listeners can reorder. Channels are recommended for ordered high-throughput data (https://v2.tauri.app/develop/calling-frontend/).
- Commands are JSON-RPC-like, JSON-serialised (https://v2.tauri.app/concept/inter-process-communication/). Fine for keystrokes and resize.
- Channels can carry **raw bytes**: send `InvokeResponseBody::Raw(Vec<u8>)` through a `Channel<InvokeResponseBody>` and JS receives an `ArrayBuffer` (tauri 2.13.0 docs, https://docs.rs/tauri/latest/tauri/ipc/struct.Channel.html). A `Channel<Vec<u8>>` would serialise as a JSON array of numbers, so do not use it. This avoids base64 (about 33% overhead plus decode cost). Feed `new Uint8Array(buf)` directly into `term.write`.
- No published throughput numbers. **Benchmark early**: `yes`, `cat` of a 100 MB file, and a recorded Claude Code session replay, on all three OSes.

Design:
1. PTY reader thread reads up to 32-64 KB, appends to a per-session coalescing buffer, and flushes every ~4-8 ms or at 64 KB, whichever comes first, via the channel.
2. Flow control: the frontend counts bytes passed to `term.write(chunk, cb)` and, per the xterm guide, sends a small `ack(bytes)` command when the callback batch completes. The Rust side tracks unacked bytes. Above HIGH (about 256-500 KB) the reader thread stops reading, so the OS pty buffer fills and applies back-pressure to the child. It resumes below LOW. Test with `yes` + Ctrl+C.
3. Keep a bounded Rust-side scrollback ring (for example 1-2 MB) per session for late attach and for logging.
4. Input: `term.onData` and `onBinary` go to a `terminal_write(id, bytes)` command. Resize: debounced `terminal_resize(id, cols, rows)`.

---

## 4. Architecture sketch

```
                    Rust (Tauri core)                                   Webview
 +--------------------------------------------------------+   +-----------------------------+
 | TerminalManager                                        |   | TerminalView (xterm.js)     |
 |  sessions: Map<SessionId, TerminalSession>             |   |  Terminal + Fit + Unicode11 |
 |                                                        |   |  + Search + Serialize       |
 | TerminalSession                                        |   |  (+ WebGL, optional)        |
 |  - profile: ShellProfile | ClaudeProfile               |   |  attach(sessionId, Channel) |
 |  - pty: portable-pty (master, child, JobObject)        |<--+  onData -> write cmd         |
 |  - reader thread -> coalescer -> ring buffer           |   |  fit -> resize cmd (debounced)
 |  - flow-control counter (acks)                         |-->+  Channel<ArrayBuffer>       |
 |  - state: Starting|Running|AwaitingInput|               |   +-----------------------------+
 |           AwaitingPermission|Exited                      |
 |  - views: 0..n attached channels                       |   StatusBar / Panel header
 |                                                        |    shows Claude state + Headroom
 | ClaudeSessionController (only for ClaudeProfile)       |    savings; close/reopen buttons
 |  - resolves `claude`, builds argv/env                  |
 |  - HookReceiver: 127.0.0.1:<ephemeral>/hook/<token>    |
 |  - StateMachine: hooks + PTY activity + input events   |
 |  - optional HeadroomIntegration                        |
 +--------------------------------------------------------+
```

Key points:
- **Session and view are decoupled.** `TerminalSession` owns the PTY and survives view detach. A panel close can be "hide" (session continues, state indicator remains in the status bar) or "end session" (kill). Both are separate commands.
- **Claude as a profile.** Same code path as any shell. The profile only adds: command resolution, argv, env, cwd = workspace root, and the `ClaudeSessionController`.
- **Command resolution for `claude`:** search PATH, then `~/.local/bin/claude(.exe)` (the installed location here is `%USERPROFILE%\.local\bin\claude.exe`), then login-shell PATH on macOS/Linux, plus a user override setting. On Windows spawn the `.exe` directly. If it resolves to an npm `claude.cmd`, spawn via `cmd.exe /c`. Show an "install Claude Code" empty state if not found. Forge never bundles or redistributes Claude Code.
- **Env for the Claude PTY:** `TERM=xterm-256color`, `COLORTERM=truecolor`, UTF-8 locale. Do **not** set `CLAUDE_CODE_DISABLE_TERMINAL_TITLE` (it also disables status reporting and title updates). On Windows set `CLAUDE_CODE_ALT_SCREEN_FULL_REPAINT=1`, because the docs say ConPTY-backed hosts can leave stale text in fullscreen mode (https://code.claude.com/docs/en/fullscreen). If Forge itself was launched from inside Claude Code, scrub `CLAUDECODE` / `CLAUDE_CODE_CHILD_SESSION` so the child is not misdetected as nested (https://code.claude.com/docs/en/env-vars).
- **TUI feature requirements** (all supported by xterm.js 6.x unless noted):
  - 256 colour and truecolor: yes. Alternate screen: Claude Code fullscreen mode uses it and is now the default for many setups (https://code.claude.com/docs/en/fullscreen). Mouse reporting: fullscreen mode captures mouse events (click, drag, wheel, hover) via standard mouse tracking. Provide a setting that sets `CLAUDE_CODE_DISABLE_MOUSE=1` (keeps native selection) or `CLAUDE_CODE_DISABLE_MOUSE_CLICKS=1`.
  - Synchronized output (DEC 2026): Claude Code probes at startup and uses it if reported. Whether xterm.js 6.0 answers the probe is **UNVERIFIED**. Fallback env var `CLAUDE_CODE_FORCE_SYNC_OUTPUT=1` exists but only helps if xterm.js implements the mode.
  - Bracketed paste: xterm.js supports it. Claude Code collapses pastes over 800 chars or three lines and warns that VS Code's terminal can drop characters from very large pastes (https://code.claude.com/docs/en/terminal-config). Chunk large pastes into the PTY writer.
  - **Shift+Enter:** Claude Code supports it in terminals with the kitty keyboard protocol or via a keybinding; "VS Code ... run `/terminal-setup` once". xterm.js does not implement the kitty protocol (**UNVERIFIED for 6.0**). Plan: use `attachCustomKeyEventHandler` to translate Shift+Enter to the sequence that `/terminal-setup` configures for VS Code. That sequence is **UNVERIFIED** (likely ESC+CR). Ctrl+J and `\`+Enter work everywhere, per the same docs page, so there is a safe fallback.
  - Backspace on Windows: Claude Code treats `^H` as Ctrl+Backspace on Windows (word delete). xterm.js sends `0x7f` for Backspace, which should be fine, but test. Env fix is `CLAUDE_CODE_BS_AS_CTRL_BACKSPACE=0`.
  - Option-as-Meta on macOS: set xterm.js `macOptionIsMeta: true` for the Claude profile (docs require Option-as-Meta for Alt shortcuts).
  - OSC: titles (OSC 0/2) are handled by xterm.js (`onTitleChange`). OSC 9 / 777 / 99 desktop notifications are not rendered by xterm.js and need a custom OSC handler if desired (see 5.3). OSC 52 clipboard needs `addon-clipboard` and is used over SSH fallback only. Locally Claude Code calls native clipboard tools (`pbcopy`, `wl-copy`/`xclip`, PowerShell `Set-Clipboard`).
  - Images, hyperlinks (OSC 8): `addon-web-links` and the Claude docs say it defers to the host terminal's link handler in xterm.js terminals.

---

## 5. Claude Code state detection ("running" vs "awaiting input")

### 5.1 Documented mechanisms found

Hooks reference: https://code.claude.com/docs/en/hooks (fetched 2026-11-30, Claude Code docs, version-agnostic page; local CLI is 2.1.332).

- Events relevant here: `SessionStart` (sources `startup`, `resume`, `clear`, `compact`, `fork`), `UserPromptSubmit`, `Stop`, `StopFailure`, `PermissionRequest`, `PermissionDenied`, `Notification`, `SessionEnd`, `PreToolUse`, `PostToolUse`, `SubagentStart/Stop`, `Elicitation`.
- `Stop`: "Fires when the main agent finishes responding. **Does not run if the stoppage occurred due to a user interrupt.** API errors fire `StopFailure` instead." Its input includes `last_assistant_message` and `background_tasks`.
- `Notification` types include `permission_prompt`, `idle_prompt`, `agent_needs_input`, `agent_completed`, `elicitation_dialog`, and others. Timing: `permission_prompt` fires only after the prompt "has waited about six seconds"; `idle_prompt` fires when Claude "finished responding about 60 seconds ago and you haven't typed since". So Notification is **too slow** for a live indicator.
- `PermissionRequest` fires "when Claude Code is about to ask you for permission to use a tool" (immediately, no delay), with `tool_name` and `tool_input`. Hooks can return `decision.behavior`, but Forge must **not** auto-answer permissions (see section 6.4); use it as an observe-only signal and return nothing. It does not fire for sandboxed network requests, which only surface as `permission_prompt` notifications.
- Hook handler types: `command`, `http` (POSTs the JSON input to a URL), `mcp_tool`, `prompt`, `agent`. Common input fields: `session_id`, `transcript_path`, `cwd`, `hook_event_name`, `permission_mode`.
- `SessionEnd` default timeout is 1.5 s. Exit reasons include `clear`, `resume`, `logout`, `prompt_input_exit`, `other`.
- Hook-driven terminal sequences: hooks may return `terminalSequence` (OSC 0/1/2, 9, 99, 777, BEL only). That is for output toward the terminal, not a state signal for us.
- CLI flags (verified from local `claude --help`): `--settings <file-or-json>` ("Settings file or JSON string to load more settings from"), `--session-id <uuid>`, `-n/--name`, `-c/--continue`, `-r/--resume [value]`, `--fork-session`, `--bare` (skips hooks, so never use it for the managed session).
- Terminal status protocol: Claude Code v2.1.295+ reports per-session "working / waiting on you / done" to terminals that implement the **OSC 7501 Program Status Protocol**, and omits the status glyph from the title in such terminals (https://code.claude.com/docs/en/terminal-config). xterm.js's repo lists a `program-status` addon. I did not read its docs or the protocol spec (**UNVERIFIED**: how a terminal advertises support, the exact payload, and whether xterm.js 6.0's addon is what Claude Code detects). **This is the most promising zero-config, documented signal, so it is open question #1 to prototype.**
- Title: Claude Code sets the terminal title (and puts a status glyph in it for terminals that do not support OSC 7501). The glyph set is **UNVERIFIED**, undocumented, and may change. Use only as a tertiary heuristic.

### 5.2 Proposed state machine

States: `Starting`, `Working`, `AwaitingInput`, `AwaitingPermission` (a flavour of awaiting input), `Exited`. UI collapses the middle ones to "Running" vs "Awaiting input" (with a distinct "needs approval" badge).

Signal priority (highest first):
1. **Hooks via local HTTP receiver** (primary). Forge starts a loopback HTTP listener on an ephemeral port with a random per-session token in the URL path, and launches Claude with `--settings '<json>'` registering `http` hooks for:
   - `UserPromptSubmit` and `PreToolUse` / `PostToolUse` -> `Working`
   - `Stop`, `StopFailure` -> `AwaitingInput`
   - `PermissionRequest`, `Elicitation` -> `AwaitingPermission`
   - `SessionStart` -> record `session_id` and `transcript_path`; `SessionEnd` -> hint only
   - Hooks must return empty/neutral output (no decisions) and fast (HTTP, no process spawn per event, which matters on Windows).
   - Forge does **not** edit the user's `~/.claude/settings.json` or the project's `.claude/settings*.json`. The injected `--settings` JSON is per-launch and invisible to the repo. Whether `--settings` hooks are **merged with** or **replace** the user's hooks is **UNVERIFIED**. The docs say hooks from several locations combine, but the CLI help only says "load more settings". Test this before shipping. If they do not merge, fall back to command hooks written to a temp settings file or tell the user.
2. **PTY-input observation** to close the documented gaps:
   - `Stop` does not fire on user interrupt. When Forge writes Esc or Ctrl+C while state is `Working`, start a short timer (about 1-2 s); if PTY output goes quiet, set `AwaitingInput`.
   - Pre-`SessionStart` prompts (trust-this-folder dialog, login, first-run) produce no hook. While no `SessionStart` has arrived, show "Awaiting input (startup)" once the PTY goes quiet for >1.5 s.
3. **PTY output activity** (fallback if hooks unavailable): quiet >2 s after a prompt-like screen means awaiting input. Low confidence (spinners animate; Claude can legitimately pause). Always mark state source in the debug view.
4. **OSC 7501 / title** (tertiary or primary pending prototype, see 5.1).
5. Process exit -> `Exited` (authoritative).

Edge cases: background subagents (`Stop` has `background_tasks`; the main agent can be "finished" while subagents run: surface "idle, N background tasks"), `agent_needs_input` notifications, compaction (`SessionStart` source `compact`), and `Stop` hooks that continue the turn (up to 8 times) which would flicker states, so debounce about 300 ms.

Failure behaviour: if no hook event arrives within the session's first minute but the PTY is clearly active, degrade to heuristics and show the indicator in a muted "approximate" style.

### 5.3 Notifications

Surface `permission_prompt`/`agent_needs_input` as an IDE toast or taskbar flash when the panel is hidden. For terminals, Claude Code's own default is "Ghostty, Kitty, iTerm2 desktop notification; otherwise nothing/bell". `preferredNotifChannel: "terminal_bell"` makes it always send BEL. Forge can pass that via the injected `--settings` JSON and handle BEL in xterm.js (`onBell`) as an extra hint. Optional: register OSC 9/777 handlers.

### 5.4 Preserving session state across panel close / reopen

1. **Hide, not kill (default):** keep the PTY and `claude` process alive while the panel is closed. On reopen, attach a new view. Replay options:
   - Preferred: keep the xterm.js `Terminal` instance alive (detached DOM node reparented on reopen; do not use `display:none` for the fit/WebGL measurement, use an offscreen container) so the buffer is intact.
   - Else: `addon-serialize` snapshot on hide, restore on show, then send Ctrl+L, which Claude Code documents as "redraw the screen... keeps the conversation and your input" (https://code.claude.com/docs/en/fullscreen).
   - Raw replay of the Rust ring buffer into a fresh xterm is unreliable for alternate-screen TUIs. Use it only for plain shells.
2. **Explicit end session:** graceful exit (send Ctrl+D twice within 800 ms, or Ctrl+C twice, per the interactive-mode docs, then hard kill after a timeout). Caution: the double-press shortcuts are behaviour that could change.
3. **Reopen after end / IDE restart:** resume the conversation.
   - Generate a UUID per workspace on first launch, start with `claude --session-id <uuid>`, persist it, and relaunch later with `claude --resume <uuid>`. This is more deterministic than `claude --continue`, which resumes "the most recent conversation in the current directory" (https://code.claude.com/docs/en/common-workflows) and can pick a session the user started in an external terminal. Whether `--session-id` can be reused with an existing ID is **UNVERIFIED**, so branch on whether a transcript exists for the id (the hook `SessionStart` gives `transcript_path`) and provide `--continue` as a user option.
   - Resumed sessions restore the conversation, not in-flight work. Background tasks and unanswered permission prompts are lost on process end. Tell the user.
4. Do not rely on `claude --bg` / `claude attach` background sessions for v1. They exist in the local CLI help, but they are a different execution model with their own always-fullscreen renderer (https://code.claude.com/docs/en/fullscreen), and I did not evaluate them. They are interesting for "keep running when the IDE exits" later.

---

## 6. Headroom integration

Sources: https://github.com/headroomlabs-ai/headroom (README, `headroom/cli/wrap.py`, releases), https://headroomlabs-ai.github.io/headroom/metrics/. Read 2026-11-30 through a summarising fetch tool. The `wrap.py` file is 427K characters and only the first 100K were read, so code-level claims are partial.

### 6.1 What it is

- Licence: **Apache-2.0** ("Everything in this repo stays open source under Apache 2.0").
- A **context-compression layer** between an agent and the LLM provider, packaged as a Python library, a local HTTP **proxy**, an MCP server, and an agent-wrapping CLI. Compression is local, with originals retrievable on demand (CCR).
- Latest release seen: **v0.45.0, 2026-11-22** (a 0.x project that moves fast; releases roughly every 1-2 weeks).
- Install: `uv tool install --python 3.13 "headroom-ai[all]"` (or `pip install "headroom-ai[all]"`); the `headroom` CLI exists only in the PyPI package. The npm `headroom-ai` is a TypeScript SDK with no CLI. Docker image on ghcr. Requires Python 3.11+; ONNX features want AVX2 on x86; wheels for Windows, Linux and Apple Silicon; Intel macOS needs manual ONNX Runtime.

### 6.2 Official way to wrap Claude Code

- `headroom wrap claude [-- <claude args>]`. It starts a local proxy and launches Claude Code routed through it. Flags: `--memory`, `--code-graph`, `--1m`, `--tool-search`, `--mode cache|token`, `--port N`. `headroom unwrap claude` undoes it. A separate `headroom wrap vscode-claude` exists for the VS Code extension.
- Mechanism (from `wrap.py`): sets `ANTHROPIC_BASE_URL=http://127.0.0.1:<port>` for the child (default port 8787 inferred, scans upward if busy), defaults `ENABLE_TOOL_SEARCH=true`, optionally `ANTHROPIC_MODEL` with `[1m]`, quiet-CLI defaults (`GIT_PAGER=cat`, `DO_NOT_TRACK=1`). Starts the proxy detached (`python -m headroom.cli proxy --port N --workers 1`; logs in `~/.headroom/logs/proxy-<port>.log`), waits for a TCP connect (45 s timeout, 90 s if torch/spacy installed, override `HEADROOM_WRAP_PROXY_TIMEOUT`). The proxy stops itself via an orphan watchdog when no wrap clients remain. Arguments after `--` go to `claude`.
- **Side effects on the user's project (important):** wrap writes to `.claude/settings.local.json` in the cwd (proxy URL persisted only with `--project-settings` / `HEADROOM_CLAUDE_PROJECT_SETTINGS=1`), installs a `SessionStart` hook (matcher `startup|resume`) that clears a stale proxy URL left by a dead proxy, keeps sidecar files (`.headroom_wrap_marker.json`, `.headroom_wrap_owners.json`, a lock), registers a Headroom MCP "retrieve" tool if Claude Code is detected, and cleans up leftover rtk/lean-ctx artifacts. Forge should show this to the user in the opt-in dialog and add the sidecar files to a suggested `.gitignore`.
- Interaction with Forge's injected hooks: Forge uses `--settings` while Headroom uses `settings.local.json`. They should coexist, but verify (UNVERIFIED), and Headroom warns if the user passes `--settings` that would override its Bedrock override. Forge must pass `--settings` after `--`, as a Claude argument.
- Claude Code docs note that when `ANTHROPIC_BASE_URL` points away from `api.anthropic.com`, **Remote Control is disabled** (v2.1.196+) (https://code.claude.com/docs/en/env-vars). Tell the user.

### 6.3 Detection and statistics

- Installed: run `headroom --version` (documented as the PATH check). Search PATH, then the `uv tool` bin dir (`~/.local/bin`, `%USERPROFILE%\.local\bin`) and pipx locations, plus a user-configured path. `headroom doctor` is the documented health check (`--network` for upstream TLS). Version-gate to a tested minimum.
- Stats (best source): the running proxy's **`GET /stats`** (documented: `tokens.{input,output,saved,savings_percent}`, `requests.*`, `cost.{total_cost_usd,total_savings_usd}`, `persistent_savings.lifetime`), `GET /stats-history` (schema_version 2, JSON or CSV), `GET /health` (`status`, `version`, `uptime_seconds`), `GET /metrics` (Prometheus). Source: https://headroomlabs-ai.github.io/headroom/metrics/. Note `litellm_available:false` makes USD fields read 0 (Python 3.14+).
- Forge should launch with an explicit `--port <free port Forge picked>` and poll `http://127.0.0.1:<port>/stats` every few seconds while the session is running. If a `HEADROOM_PROXY_TOKEN` is set, send header `X-Headroom-Proxy-Token`.
- Persistent file: `~/.headroom/proxy_savings.json` (override `HEADROOM_SAVINGS_PATH` or `HEADROOM_WORKSPACE_DIR`). The internal schema is not documented, so treat it as private. Use `/stats-history` instead. After the proxy exits, only this file and `headroom savings` / `headroom perf` give numbers (CLI output format not documented; do not parse it).
- CLI: `headroom savings`, `headroom perf`, `headroom dashboard` (needs a live proxy), `headroom output-savings`.

### 6.4 Auth and permissions: does it bypass them?

- Headroom is a **transport-level proxy**. Claude Code still performs its own authentication and still decides permissions (permission prompts, hooks, allow/deny rules) client-side. I found nothing in the docs or `wrap.py` excerpt showing Headroom writes credentials or changes permission settings. `wrap` aborts if it detects conflicting auth across settings layers, and for Claude Code in VS Code the README says "Your Anthropic authentication and selected model are preserved".
- Caveats Forge must disclose: the proxy **sees Claude's Authorization header and all prompt/response traffic** on loopback. Whether OAuth subscription tokens are forwarded unchanged and accepted by Anthropic through a proxy is **UNVERIFIED** (README says forwarded for Kimi, and preserved for VS Code Claude). Test with API-key and subscription logins. Loopback-only by default, optional token header.
- **Telemetry:** an anonymous beacon is **on by default** (compression ratios, counters, provider/model IDs, OS/arch; not prompts or paths). Disable with `HEADROOM_TELEMETRY=off`, `HEADROOM_BEACON=off`, `DO_NOT_TRACK=1`, or `HEADROOM_OFFLINE=1`. Forge brief section 18 (privacy) implies Forge should set `HEADROOM_TELEMETRY=off` and `HEADROOM_BEACON=off` in the environment by default and expose a toggle.
- Forge must never pass flags or env that skip permission prompts (for example never add `--dangerously-skip-permissions`), and must not use `PermissionRequest` hooks to auto-approve.

### 6.5 Failure modes (documented or observed in code)

- Not installed / Python missing or <3.11 -> hide or grey the toggle with an install hint (do not install automatically).
- Proxy start failure or timeout (45-90 s; first start on Windows may be slow: **UNVERIFIED**): wrap raises with log path. The `wrap.py` comment refers to an older bug where it silently launched Claude unwrapped. Current behaviour of the caller after the error was not seen (UNVERIFIED). **Forge should detect launch failure (process exits quickly with non-zero) and offer "Launch Claude without Headroom"**, never auto-fall-back silently.
- TLS inspection networks: `CERTIFICATE_VERIFY_FAILED` (workarounds `HEADROOM_CA_BUNDLE`, `HEADROOM_TLS_STRICT=0`).
- Stale `ANTHROPIC_BASE_URL` left behind in settings after a dead proxy (Headroom added a SessionStart hook to clear it). Forge should check for it when headroom is disabled and warn.
- Process tree: the wrapped `claude` is a child of the `headroom` Python entry point, and the proxy is intentionally detached. Closing the Forge panel kills the wrapper tree (Job Object) but not the proxy; the watchdog stops it. Verify no orphan proxies on Windows.
- Small prompts and prose see little or no savings. State this in the UI to set expectations.
- Fast release cadence at 0.x: pin a tested range and show the version in the settings page.

### 6.6 Integration approach

- Plugin entry (brief section 15): "Headroom" plugin, **disabled by default**, with a consent dialog listing: what is installed or needs to be installed, project side effects, telemetry default, and the proxy-sees-traffic note.
- Enabled + installed + version OK: Claude profile argv becomes `headroom wrap claude --port <p> -- <claude args incl. --settings ...>`; otherwise plain `claude <args>`. Same PTY machinery and same state detection (the hooks come from Claude Code itself, so they work unchanged).
- Status bar item: "Headroom: 41% saved this session" from `/stats` (poll while the proxy is up), "off", "not installed", or "proxy error".
- Alternative (less official, fewer surprises): Forge manages the proxy and sets `ANTHROPIC_BASE_URL` itself (the README documents this manual route via search results only, UNVERIFIED). Rejected for v1 because the brief asks for the official wrapper.

---

## 7. Licence table

| Component | Licence | Source / status |
|---|---|---|
| portable-pty 0.9.0 (wezterm repo) | MIT | https://crates.io/crates/portable-pty |
| xterm.js `@xterm/xterm` 6.0.0 | MIT | npm registry |
| `@xterm/addon-webgl` 0.19.0 and other `@xterm/addon-*` | MIT (webgl verified; others assumed same repo licence) | https://github.com/xtermjs/xterm.js |
| node-pty (reference only, not used) | MIT | https://github.com/microsoft/node-pty |
| alacritty_terminal 0.26.0 (not used) | Apache-2.0 | https://crates.io/crates/alacritty_terminal |
| wezterm-term (not used) | MIT (repo licence, UNVERIFIED for the crate) | wezterm repo |
| pty-process 0.5.4 (not used) | MIT | https://crates.io/crates/pty-process |
| conpty 0.7.0 (not used) | MIT | https://crates.io/crates/conpty |
| conpty.dll / OpenConsole.exe (Windows Terminal) | MIT (**UNVERIFIED**, not fetched) | Microsoft.Windows.Console.ConPTY / microsoft/terminal |
| Tauri v2 | MIT / Apache-2.0 (**UNVERIFIED**, not fetched this session) | https://v2.tauri.app |
| Headroom (`headroom-ai`) | Apache-2.0 | https://github.com/headroomlabs-ai/headroom. External optional tool, **not bundled** |
| Claude Code CLI | Proprietary, Anthropic terms. User-installed, **not bundled or redistributed** by Forge | https://code.claude.com/docs |

All planned bundled code is MIT or Apache-2.0, compatible with the brief's section 16 requirement for MIT/Apache-2.0 distribution. Add NOTICE entries for conpty/OpenConsole and each npm/crate dependency via an automated licence scan (cargo-deny, license-checker) in CI.

---

## 8. Risks

| # | Risk | Severity | Mitigation |
|---|---|---|---|
| 1 | xterm.js WebGL garbles Claude TUI (Anthropic itself turns GPU acceleration off for VS Code) / WebKitGTK GL failures | High | DOM renderer default on Linux; auto-fallback; user setting; visual CI test. |
| 2 | ConPTY resize/reflow corruption and stale cells with full-screen TUIs on Windows | High | Sideload recent OpenConsole; `windowsPty` option; debounce resize; `CLAUDE_CODE_ALT_SCREEN_FULL_REPAINT=1`; Ctrl+L redraw action in panel menu. |
| 3 | State detection is wrong in gaps (interrupt, startup dialogs, subagents) because `Stop` is not fired on interrupt and Notification is delayed 6-60 s | Medium | Layered signals (5.2); show "approximate" mode; prototype OSC 7501. |
| 4 | Hook injection via `--settings` may not merge with user hooks / may change across versions | Medium | Test matrix against several Claude versions; capability probe at launch; degrade to heuristics. |
| 5 | portable-pty low release cadence | Medium | Vendor/fork-ready; small API surface; watch wezterm repo. |
| 6 | Tauri channel throughput unmeasured; large output freezes UI | Medium | Early benchmark; coalescing + ack flow control; ring buffer cap. |
| 7 | Headroom 0.x churn, Python dependency, project-file side effects, traffic interception, default telemetry | Medium | Opt-in, pinned range, consent dialog, telemetry off by default, show version, never silent fallback. |
| 8 | Shift+Enter / Option / Backspace key-mapping differences vs real terminals | Low-Med | Custom key handler, documented fallbacks (Ctrl+J), key test checklist. |
| 9 | Orphaned child processes on close (Windows) | Medium | Job Object, `killpg`, shutdown hook, startup orphan sweep. |
| 10 | Claude Code CLI changes (flags, rendering modes, hook schema) | Medium | Capability detection via `claude --version` and `--help`; keep Forge free of hard dependencies on undocumented behaviour. |
| 11 | Drop in output of very large pastes in xterm.js | Low | Chunk paste writes. |

---

## 9. Open questions

1. **OSC 7501 / `addon-program-status`:** how does a terminal advertise support, what are the payloads, and does Claude Code 2.1.332 emit status to xterm.js with this addon? If it works, it could replace most heuristics (needs a prototype and reading the protocol spec).
2. Do hooks injected via `--settings` merge with user and project hooks, and are they honoured before the folder-trust dialog is accepted?
3. Is `--session-id <uuid>` safe to reuse for an existing session, or must resume use `--resume <uuid>`? (Plan assumes the latter.)
4. Product decision: should the panel's close button hide (session continues) or end the session? Proposed: hide by default, with an explicit "End Claude session" action and a setting.
5. Does xterm.js 6.0 answer DEC 2026 (synchronized output) and kitty keyboard queries? What does Claude Code fall back to?
6. Which byte sequence does `/terminal-setup` bind to Shift+Enter in VS Code, so Forge can reproduce it?
7. portable-pty on current Windows 11: Ctrl+C, resize, and process-tree behaviour; is `PSEUDOCONSOLE_PASSTHROUGH_MODE` usable and beneficial with a bundled OpenConsole?
8. Tauri channel real throughput on WebView2 vs WKWebView vs WebKitGTK (MB/s, latency under `yes`).
9. Does Headroom pass through OAuth subscription auth correctly via `ANTHROPIC_BASE_URL`? What is the stable `wrap` behaviour on proxy failure, and can the port be pinned reliably? Is there a machine-readable port/PID discovery file (`port_discovery.py` exists in the CLI)?
10. Should Forge later implement Claude Code's IDE integration (`/ide`, `--ide`, `CLAUDE_CODE_AUTO_CONNECT_IDE`) so that file diffs/selection show in the editor? That is out of scope for FORGE-005 but affects section 6 of the brief (external file sync).
11. Are `claude --bg` / `claude attach` background sessions a better long-term model for "Claude keeps running when the panel or IDE closes"?
12. Windows `claude` launch: when installed via npm (`claude.cmd`) vs native installer, and whether Claude Code requires Git Bash on Windows (`CLAUDE_CODE_GIT_BASH_PATH` exists in env vars docs). Surface a clear error if it is missing.

---

## 10. Primary sources

- Claude Code hooks: https://code.claude.com/docs/en/hooks
- Terminal configuration: https://code.claude.com/docs/en/terminal-config
- Fullscreen rendering: https://code.claude.com/docs/en/fullscreen
- Interactive mode: https://code.claude.com/docs/en/interactive-mode
- Environment variables: https://code.claude.com/docs/en/env-vars
- Common workflows (resume): https://code.claude.com/docs/en/common-workflows
- Headroom: https://github.com/headroomlabs-ai/headroom, metrics docs https://headroomlabs-ai.github.io/headroom/metrics/, wrap source https://raw.githubusercontent.com/headroomlabs-ai/headroom/main/headroom/cli/wrap.py, releases https://github.com/headroomlabs-ai/headroom/releases
- portable-pty: https://crates.io/crates/portable-pty, https://docs.rs/crate/portable-pty/latest/source/src/win/psuedocon.rs
- node-pty: https://github.com/microsoft/node-pty
- microsoft/terminal resize issue: https://github.com/microsoft/terminal/issues/16911
- xterm.js: https://github.com/xtermjs/xterm.js, flow control https://xtermjs.org/docs/guides/flowcontrol/
- Tauri: https://v2.tauri.app/develop/calling-frontend/, https://v2.tauri.app/concept/inter-process-communication/, https://docs.rs/tauri/latest/tauri/ipc/struct.Channel.html, https://v2.tauri.app/develop/debug/linux-graphics/

---

## Live verification (2026-12-01, lead, Claude Code 2.1.333 on Windows 11)

Run with `cargo run -p forge-core --example claude_probe` in a throwaway temp workspace (never `~/.claude`). Real `claude` launched exactly as Forge does: PTY, `--session-id`, Forge `--settings` with `http` hooks to a token-protected `127.0.0.1` receiver.

| Question | Result |
|---|---|
| `http` hooks to `http://127.0.0.1:<port>/hook/<token>` fire? | **Yes.** Received `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `Stop`, `PermissionRequest`. |
| `--settings` hooks merge with other settings levels? | **Yes.** Claude reported "running UserPromptSubmit hooks… 1/2" / "Ran 2 stop hooks" with a project-level hook also present. |
| Permission prompt detection | **`PermissionRequest` fires immediately** (0.1 s after the tool request), so Forge goes to AwaitingInput. Verified with `--permission-mode manual`; the prompt was denied with Esc and the file was not written. |
| `notification_type` | Not observed (`Notification` fires after a delay; the prompt was answered first). Not needed: `PermissionRequest` is the primary signal. |
| `SessionStart` via `http` | **Never delivered** (the project-level `SessionStart` command hook did run). Startup relies on the quiet-output fallback, which worked (~4–5 s after launch). |
| After denying a permission | No `Stop` fires; Forge correctly stays AwaitingInput. |

Other findings:
- **Use `http` hooks, not `command` hooks.** On Windows, Claude Code runs `command` hooks via Git Bash (`bash.exe`). `http` hooks need no shell.
- **Folder trust:** in a new folder that declares hooks, Claude's trust dialog defaults to **"No, exit"**. Forge must leave that decision to the user in the terminal and never auto-answer it. The probe answers it only for its own scratch folder.
- **The user's own permission mode is respected.** With the owner's config, the write was "Allowed by auto mode". Forge passes no permission flags, so the user's settings apply unchanged.
- Killing Claude during fullscreen-renderer start-up makes it fall back to the classic renderer on the next launch (self-healing). Forge should stop sessions gracefully (Ctrl+C twice, then kill after a timeout).
