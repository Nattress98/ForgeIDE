# Forge IDE — Proposed Architecture (DRAFT, pending approval)

Status: **PROPOSED**. Nothing here is committed until the decisions in `DECISIONS.md` are approved.
Evidence: `docs/research/01..05-*.md`. Date: 2026-11-30.

---

## 1. Summary

Forge is a **Tauri v2** desktop app. A **Rust core** owns the important state: documents, workspace, file sync, processes and protocol clients. A **web UI** inside the system webview renders it: SolidJS, the **Monaco** editor, **dockview** panels and **xterm.js** terminals.
Every heavyweight capability runs as an **external process** that Forge orchestrates:

| Capability | External process | Protocol | How Forge obtains it |
|---|---|---|---|
| C# IntelliSense | `roslyn-language-server` (Microsoft, MIT-labelled) | LSP over stdio | **Downloaded at runtime** from nuget.org via `dotnet tool install`, after the user accepts the licence |
| C# IntelliSense (fallback) | `csharp-ls` (MIT) | LSP over stdio | Downloaded at runtime |
| Build / run / test / new / NuGet | User's installed `dotnet` SDK | CLI + MSBuild binlog / file loggers | User-installed (never bundled) |
| Debugging (CoreCLR) | `netcoredbg` (Samsung, MIT) | DAP over stdio | **Bundled**: built and signed in Forge CI, pinned per OS/arch |
| Git | User's installed `git` | CLI (porcelain v2) | User-installed |
| Terminal / Claude Code | User's shell, `claude`, optional `headroom` | PTY | User-installed |

No backend, cloud service or account is needed. All telemetry, including Roslyn's (`--telemetryLevel off`) and Headroom's, is **off by default**.

## 2. Process & module layout

```
┌──────────────────────────── Forge (Tauri v2 process) ────────────────────────────┐
│  Web UI (webview: WebView2 / WKWebView / WebKitGTK)                               │
│   SolidJS shell · dockview panels · Monaco editors · xterm.js · Solution Explorer │
│        ▲  Tauri commands (request/response)   ▲  Tauri Channels (byte streams)    │
├────────┼──────────────────────────────────────┼───────────────────────────────────┤
│  Rust core                                                                        │
│   documents   — rope buffers, disk/saved/buffer state, versions, conflicts        │
│   workspace   — .sln/.slnx/.csproj model, folder discovery, SDK detection         │
│   fssync      — notify watcher + periodic reconciliation (hash/mtime)             │
│   lsp         — generic multi-server LSP client (language-agnostic)               │
│   dap         — generic DAP client + .NET launch logic (launchSettings, tests)    │
│   dotnet      — build/run/test/new/nuget runners, diagnostics parsing             │
│   term        — PTY manager (portable-pty), session profiles (shell, Claude)      │
│   git         — git CLI wrapper                                                   │
│   config      — TOML settings, layout persistence                                 │
└────────┬───────────┬───────────────┬──────────────┬──────────────┬────────────────┘
         │stdio LSP  │stdio DAP      │CLI           │PTY           │CLI
   roslyn-language-  netcoredbg     dotnet          shell/claude/  git
   server / csharp-ls                               headroom
```

**Crate structure (deliberately small):** `forge-app` (Tauri binary, command and IPC surface) and `forge-core` (all the modules above, testable without the UI). The front end is a single `ui/` package. More crates get added only when there's a demonstrated need.

## 3. Key design decisions (rationale)

### 3.1 The Rust core owns documents and the LSP client. Monaco is a view.
- The brief requires separate **disk / saved / unsaved-buffer** states, conflict detection and multiple language servers, with no C#-specific assumptions. That state must live somewhere that is independent of the UI and testable. That means the Rust core (`ropey` buffers).
- Monaco sends incremental edits to the core. The core keeps document versions and forwards `didChange` to whichever language servers claim the document.
- Monaco language features (completion, hover, signature help and so on) are thin TypeScript providers that call Tauri commands. **We do not use `monaco-languageclient`.** That avoids a ~30-package `@codingame` supply chain pinned to an older Monaco, and keeps a single LSP implementation for all languages (FORGE-001 risk 3).
- The cost is that we write our own provider glue, roughly 15 LSP features. That is bounded, well-specified work.

### 3.2 Language-agnostic by construction
`documents`, `workspace`, `lsp` and `fssync` know nothing about C#. C#/.NET lives in a `dotnet` module plus a *language integration descriptor*: file globs, server launch command, init options, custom notifications such as Roslyn's `solution/open` and project-restore messages. A TypeScript server later is just another descriptor. That is the whole extension mechanism for the MVP, with no plugin framework.

### 3.3 File synchronisation
- Uses the `notify` watcher, debounced. Every N seconds and on window focus, a **reconciliation pass** compares `(mtime, size, content-hash)` for open documents and project files, which catches missed events.
- Each open document tracks `disk_hash`, `saved_hash` and `buffer` + `dirty`:
  - disk changed and buffer clean → reload, preserving cursor, selections and folds via a diff-based position mapping
  - disk changed and buffer dirty → **conflict**: notify the user, who can reload, keep local changes, or open a diff (Monaco diff editor)
- Saves are atomic (write to a temp file, then rename). Forge's own writes are tagged so they don't echo back as external changes.
- Project and solution file changes → re-evaluate the workspace and notify the language server.

### 3.4 Solution model
- `.sln` and `.slnx` are parsed natively in Rust: simple formats, fast, no process spawn.
- Project details (TFMs, references, items, packages) come from `dotnet msbuild -getProperty/-getItem` (JSON), which is cached and refreshed on change.
- The Solution Explorer is shown from parsed data immediately; MSBuild evaluation enriches it asynchronously. Unsupported project types (vcxproj, sqlproj, etc.) still **appear**, marked "not supported by Forge on this OS". They are never hidden or rewritten.

### 3.5 Build and diagnostics
- `dotnet build` runs with `-bl` plus `-flp:errorsonly` / `-flp:warningsonly` log files. Canonical `file(line,col): error CODE: msg` lines are parsed for the Problems panel.
- The binlog is kept for "open build log" and future richer parsing.
- **The .NET SDK's MSBuild (`dotnet build` / `dotnet msbuild`) is the default and only required toolchain** (D8).
- **Optional Windows fallback:** if `vswhere` finds an already-installed VS / Build Tools MSBuild, Forge uses it only for .NET Framework projects or operations the SDK can't handle. A per-project "toolchain" resolver decides which to use and the UI shows the choice. Forge never asks the user to install VS.

### 3.6 Debugging
- A generic DAP client in Rust. The .NET launcher builds the project, resolves the program and arguments from `launchSettings.json`, launches `netcoredbg --interpreter=vscode` and maps breakpoints from Forge documents.
- Test debugging sets `VSTEST_HOST_DEBUG=1` and attaches to the printed PID.
- The debugger engine sits behind a trait, so a netcoredbg fork or a future .NET Framework engine can replace it (see D6).

### 3.7 Terminal and Claude Code
- `portable-pty` drives the PTY. On Windows Forge ships its own `conpty.dll` and `OpenConsole.exe` and uses a Job Object so the whole process tree is killed on close.
- Bytes go to xterm.js over a Tauri Channel with ack-based flow control. The DOM renderer is the default on Linux; WebGL is opt-in.
- **Claude Code** is a terminal *profile*: `claude` launched in the workspace folder with Forge-injected hooks via `--settings`. The hooks post to a loopback endpoint, which drives the running/awaiting-input badge, with fallbacks based on keystrokes and PTY quiet time.
- Closing the panel hides it; the PTY stays alive. After the process exits, the user can resume with `--resume <session-id>`.
- **Headroom** (optional, off by default) swaps the launch command for `headroom wrap claude`. Forge reads statistics from Headroom's local `/stats` endpoint and forces Headroom's telemetry off.
  - Headroom writes `.claude/settings.local.json`. Forge warns about this before the first enable.

## 4. .NET compatibility support matrix (proposed MVP commitment)

Legend: **S** Supported · **D** Degraded (works with stated caveat) · **U** Unsupported (shown, explained, not hidden) · **?** unverified (vertical-slice spike).
Cells assume the .NET SDK only. **"+VS"** marks where the optional fallback (D8) improves a cell, Windows only, when VS / Build Tools MSBuild is already installed.

### 4.1 Modern .NET (net8/9/10: console, ASP.NET Core, class library, xUnit/NUnit/MSTest)

| Capability | Windows x64/arm64 | Linux x64/arm64 | macOS arm64 | macOS x64 (Intel) |
|---|---|---|---|---|
| Load / IntelliSense | S | S | S | S |
| Build / run / test | S | S | S | S |
| Debug (netcoredbg) | S | S¹ | D² | U³ |

¹ We must build netcoredbg ourselves on an older glibc base; upstream 3.2.0 Linux binaries need glibc 2.38.
² Upstream labels macOS arm64 "community supported". It needs code signing and entitlements; to be verified in the spike.
³ There is no upstream osx-x64 binary. A from-source build may be possible; that is unverified and not committed.

### 4.2 .NET Framework 4.x — **your main concern**

| Project type | Capability | Windows | Linux / macOS |
|---|---|---|---|
| SDK-style net4x (lib/console) | IntelliSense | S | S |
| | Build | S (auto RefAsm package, network on first restore) | S (RefAsm package) |
| | Run | S | D (needs Mono; Mono is in maintenance under WineHQ) |
| | Debug | U (D6) | U (D6) |
| SDK-style net4x WinForms/WPF | IntelliSense / Build | S | ? / ? |
| | Run / Debug | S / U | U / U |
| Legacy (non-SDK) csproj/vbproj | IntelliSense | D (Roslyn's .NET Core build host); +VS → S | ? |
| | Build | D (Forge injects RefAsm via overlay props if no targeting pack); +VS → S | D (RefAsm) / ? |
| | Run / Debug | S / U | D (Mono) / U |
| packages.config | Restore | U (D7); +VS → D | U |
| ASP.NET (System.Web) Web App | Build / Run / Debug | U (needs VS-only `Microsoft.WebApplication.targets`); +VS → D (build only) | U |
| WCF service hosts, COM references | Build | U; +VS → D | U |
| Shared projects (.shproj/.projitems) | via referencing project | S | S |
| C++ / vcxproj and other non-.NET | any | U (shown, not built) | U |

**Bottom line:** across all three OSes, Forge edits, builds and runs most .NET Framework code using only the .NET SDK. Debugging .NET Framework is out of MVP scope (D6). Day-1 debugging covers .NET 8 and later (§4.1).

## 5. Non-goals for MVP
- Plugin marketplace or general plugin API.
- Razor/Blazor tooling beyond what the Roslyn server provides for free (Razor licensing and protocol unverified).
- XAML designers, WinForms designer, Hot Reload, profiling.
- Bundling any Microsoft binary.

## 6. Top risks

| # | Risk | Mitigation |
|---|---|---|
| R1 | Startup or memory targets missed (Monaco in a webview, unproven) | Measured in the vertical slice on all three OSes. Electron baseline for comparison. |
| R2 | Linux WebKitGTK rendering/performance problems | DOM renderers, spike on Ubuntu 24.04 (X11 and Wayland, NVIDIA and Intel). CodeMirror 6 as the editor fallback. |
| R3 | Roslyn server: custom protocol drift, VS-licensed DLLs inside an MIT-labelled package | Pin versions. Runtime download with licence acceptance. Legal review. csharp-ls fallback. |
| R4 | netcoredbg: one vendor, ~2 releases a year, platform gaps | Build from source in Forge CI. Engine behind a trait. Track the SharpDbg/DNCDbg forks. |
| R5 | .NET Framework debugging gap disappoints the target audience | State it clearly in the UI and docs (D6). Optional research spike. |
| R6 | Claude Code hook merge semantics, newer OSC status protocol | Spike S4 before relying on either. |
