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
| SLICE-02 | Tauri shell + SolidJS + dockview layout + Monaco + startup/memory harness | lead | IN PROGRESS: app runs. **S1 Windows 11 (release):** startup to first editor frame 1.6–2.0 s; typing on a 10k-line file p50 16.6 / p95 17.5 ms (one frame); idle private memory 163 MB total (Forge 5 MB + WebView2 ~158 MB). The harness's `process_tree_mb` sums working set and overstates this (~370–550 MB). CI perf job gathers Linux/macOS numbers | S1 |
| SLICE-03 | Document model (rope, disk/saved/buffer) + watcher + reconciliation | agent (Sonnet) | REVIEW: merged with a lead fix (deletion no longer marks the buffer dirty); conflict UI comes with editor wiring | S5 |
| SLICE-04 | `.sln`/`.slnx` parser + MSBuild evaluation + support tiers (core) | agent (Sonnet) | REVIEW: merged; Solution Explorer UI next (lead) | — |
| SLICE-05 | Generic LSP client + Roslyn descriptor + acquisition/consent + Monaco providers; pin MSBuild to the SDK | lead | TODO | S2, S6 |
| SLICE-06 | Build runner + diagnostics parsing + Problems panel | agent (Sonnet) | TODO | — |
| SLICE-07 | DAP client + netcoredbg CI build (incl. osx-x64 attempt) + launch logic + debug UI | lead | TODO | S3 |
| SLICE-08 | PTY + xterm.js + Claude profile + state detection | agent (Sonnet), lead review | TODO | S4 |
| SLICE-09 | Cross-OS run, measurement report, matrix update → Phase 1 go/no-go | lead | TODO | all |
