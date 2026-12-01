# Forge IDE — Ticket Board

Local tracker. Status: `TODO` · `IN PROGRESS` · `BLOCKED` · `REVIEW` · `DONE`.
Owner: `lead` (main session) or `agent:<name>` (delegated subagent).

> **Gate:** No foundational technology is committed (no scaffolding, no dependency
> added) until **FORGE-010 (Architecture approval)** is signed off by the project owner.

---

## Phase 0 — Technical Feasibility

| ID | Title | Owner | Status | Output |
|----|-------|-------|--------|--------|
| FORGE-001 | Editor component + desktop shell assessment | agent:research-editor (Sonnet) | DONE | `docs/research/01-editor-and-shell.md` |
| FORGE-002 | Roslyn language server licensing & acquisition | agent:research-roslyn (Sonnet) + lead verification | DONE | `docs/research/02-roslyn-lsp.md` |
| FORGE-003 | Cross-platform MSBuild & legacy .NET Framework compatibility (Windows hands-on) | agent:research-msbuild (Sonnet) | DONE | `docs/research/03-msbuild-legacy.md`, `spikes/msbuild/` |
| FORGE-004 | DAP debugger assessment | agent:research-debug (Sonnet) | DONE | `docs/research/04-debugging.md` |
| FORGE-005 | Terminal embedding & Claude Code / Headroom hosting | agent:research-terminal (Sonnet) | DONE | `docs/research/05-terminal.md` |
| FORGE-006 | Proposed architecture | lead | DONE (draft) | `docs/ARCHITECTURE.md` |
| FORGE-007 | Dependency & licence inventory | lead | DONE (draft) | `docs/LICENCE-INVENTORY.md` |
| FORGE-008 | .NET compatibility support matrix | lead | DONE (draft) | `docs/ARCHITECTURE.md` §4 |
| FORGE-009 | Vertical-slice plan | lead | DONE (draft) | `docs/VERTICAL-SLICE.md` |
| FORGE-010 | Architecture approval by project owner | owner | DONE (2026-11-30; D6, D8 revised) | `docs/DECISIONS.md` |

### Follow-ups raised in Phase 0

| ID | Title | Owner | Status |
|----|-------|-------|--------|
| FORGE-011 | Legal review list (`LICENCE-INVENTORY.md`, "Legal-review list") | owner / counsel | TODO |
| FORGE-012 | Confirm `notify` crate licence, conpty/OpenConsole redistribution, nuget.exe terms | lead | TODO |
| FORGE-013 | Run the FORGE-003 matrix on macOS + Linux (replace `?` cells) | lead | BLOCKED (needs machines / CI) |

### Notes
- This machine has **Visual Studio 18 Community** installed, so FORGE-003 simulated "SDK-only" via the `TargetFrameworkRootPath` environment variable. No system files were modified (verified by the lead).

---

## Phase 1 — Vertical slice

Spec: `docs/VERTICAL-SLICE.md`. "Proposed owner" = intended delegation once started.

| ID | Title | Proposed owner | Status | Spike |
|----|-------|----------------|--------|-------|
| SLICE-01 | Repo, Rust toolchain, CI matrix (Win/Linux/macOS), licence gate, SBOM | lead | DONE: CI green on all 4 OSes (run 46528583190); local Rust 1.100.1 + MSVC verified | — |
| SLICE-01b | SDK-only proof on Windows: GitHub's hosted Windows images include VS, so add a Windows-container job (`mcr.microsoft.com/dotnet/sdk` Server Core) for fixture build tests | lead | TODO (with SLICE-05/06) | S6 |
| SLICE-02 | Tauri shell + SolidJS + dockview layout + Monaco + startup/memory harness | lead | IN PROGRESS: app runs. **Correction (2026-12-01):** the first Windows S1 numbers (startup 1.6–2.0 s, 163 MB private) are **invalid**. `cargo build --release` lacked Tauri's `custom-protocol` feature, so the binary loaded the Vite dev server (which happened to be running) instead of the embedded bundle. Fixed (now a default feature). **Valid Windows 11 numbers (embedded bundle, busy dev machine):** startup 2.4–3.2 s (**over the 2 s target**; ~1.8 s is before navigation starts, i.e. WebView2 start-up); typing p50 2.9–4.2 / p95 5–11 ms; idle private memory 200 MB including WebView2 (**at the limit**). **CI baselines (run 46624279212):** Windows 2025 6.3 s truly cold, then 0.65–0.82 s; Ubuntu 24.04 (Xvfb, no GPU) 1.0–1.7 s; macOS 15 VM 2.6–4.4 s (**over target**; 2 of 3 runs lost frame rendering, so treat as suspect until measured on real hardware or with the app activated). Typing p50 ~16–17 ms on all CI runners (one frame). Next: startup work (early lightweight shell, lazy-load the 4 MB Monaco bundle) and Windows private-memory reporting. The harness records the page origin; `process_tree_mb` (summed working set) overstates private memory | S1 |
| SLICE-03 | Document model (rope, disk/saved/buffer) + watcher + reconciliation | agent (Sonnet) + lead | DONE: core plus UI wiring. Monaco edits go to the Rust buffer in per-document order with drift detection; disk reloads arrive as line-diff edits (cursor kept); conflict banner (Compare / Reload / Keep); delete/restore; dirty-close prompt. **E2E smoke test** (`ui/tests/smoke.mjs`, CI on Windows) covers reload, conflict, keep+save and delete | S5 |
| SLICE-04 | `.sln`/`.slnx` parser + MSBuild evaluation + support tiers | agent (Sonnet) + lead | DONE: core plus Solution Explorer (solution folders, projects with support badges/tooltips, lazy file listing refreshed on fs events, Open Folder/Solution); toolchain detection cached at start-up | — |
| SLICE-05 | Generic LSP client + Roslyn descriptor + acquisition/consent + Monaco providers | agent (Sonnet, core) + lead (app/UI) | DONE on Windows: licence consent bar, runtime install from nuget.org, restore, solution load, completion (itemDefaults merged; using-insertion via resolve), hover, signature help, go to definition/type/implementation, references, highlights, rename, code actions, formatting, document symbols, pull diagnostics with server refresh, VS-style semantic colouring (decorations; Monaco 0.58's semantic pipeline rendered every token alike), auto-restart on server crash. **E2E** `ui/tests/intellisense.mjs` 6/6. Open: Linux/macOS run, Razor, which MSBuild loaded each project (D8 reporting) | S2 |
| SLICE-06 | Build runner + diagnostics parsing + run + launch settings (core) | agent (Sonnet) | DONE: core (lead fix: SolutionDir for VS MSBuild packages.config restore) plus UI: Build/Run/Stop toolbar, Debug/Release, startup project (click in Solution Explorer), Output panel (streamed, capped), Problems panel with click-to-source, build errors as editor markers. Covered by the e2e smoke test (build, run output, CS0029 location and marker). Gap: solutions always build with the SDK (per-project VS fallback inside a .sln not yet) | — |
| SLICE-07 | DAP client + netcoredbg CI build (incl. osx-x64 attempt) + launch logic + debug UI | lead | TODO | S3 |
| SLICE-08 | PTY + xterm.js + Claude profile + state detection | agent (Sonnet), lead review | IN PROGRESS: core merged (PTY sessions with replay, Claude launch, native `http` hooks to a token-protected 127.0.0.1 receiver, interrupt/quiet fallbacks). **S4 verified live 2026-12-01 with real Claude Code 2.1.333:** http hooks to loopback fire; `--settings` hooks merge; `PermissionRequest` detects permission prompts immediately; `SessionStart` isn't delivered over http (fallback covers it); graceful `stop()` added. Details in research/05 "Live verification". **UI done:** integrated shell terminal (xterm.js over PTY, raw-byte channel, resize) and Claude panel (state badge, explicit start, detach-on-close with replay, graceful End session); Claude TUI verified rendering in-app | S4 |
| UI-01 | Visual design pass (owner reference): warm dark + light themes, activity bar, top bar (project chip, Build, run/stop, theme, Claude), status bar (breadcrumbs, Ln/Col, language, EOL, encoding, indent, toolchain), Lucide icons, file-type badges, start page, Solution Explorer search, VS-style shortcuts. Screenshots via `ui/tests/screenshot.mjs` | lead | DONE (iterating with owner feedback) | — |
| SLICE-09 | Cross-OS run, measurement report, matrix update → Phase 1 go/no-go | lead | TODO | all |
