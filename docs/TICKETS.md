# Forge IDE — Ticket Board

Local tracker. Status: `TODO` · `IN PROGRESS` · `BLOCKED` · `REVIEW` · `DONE`.
Owner: `lead` (main session) or `agent:<name>` (delegated subagent).

> **Gate:** No foundational technology is committed (no scaffolding, no dependency
> added) until **FORGE-010 (Architecture approval)** is signed off by the project owner.

---

## Phase 0 — Technical Feasibility (current)

| ID | Title | Owner | Status | Output |
|----|-------|-------|--------|--------|
| FORGE-001 | Editor component assessment (Monaco vs CodeMirror 6 vs Rust-native) + desktop shell (Tauri v2 vs alternatives) | agent:research-editor | IN PROGRESS | `docs/research/01-editor-and-shell.md` |
| FORGE-002 | Roslyn language server licensing & acquisition (Microsoft.CodeAnalysis.LanguageServer, csharp-ls, OmniSharp) | agent:research-roslyn | IN PROGRESS | `docs/research/02-roslyn-lsp.md` |
| FORGE-003 | Cross-platform MSBuild & legacy .NET Framework project compatibility matrix | agent:research-msbuild | IN PROGRESS | `docs/research/03-msbuild-legacy.md` |
| FORGE-004 | DAP debugger assessment (netcoredbg, vsdbg restrictions, .NET Framework debugging options) | agent:research-debug | IN PROGRESS | `docs/research/04-debugging.md` |
| FORGE-005 | Terminal embedding (PTY crate + terminal renderer) & Claude Code / Headroom hosting | agent:research-terminal | IN PROGRESS | `docs/research/05-terminal.md` |
| FORGE-006 | Proposed architecture document | lead | TODO (after 001–005) | `docs/ARCHITECTURE.md` |
| FORGE-007 | Dependency & licence inventory | lead | TODO (after 001–005) | `docs/LICENCE-INVENTORY.md` |
| FORGE-008 | .NET compatibility support matrix (per OS × project type × capability) | lead | TODO (after 002–004) | in `docs/ARCHITECTURE.md` |
| FORGE-009 | Vertical-slice plan | lead | TODO (after 006) | `docs/VERTICAL-SLICE.md` |
| FORGE-010 | **Architecture approval by project owner** | owner | BLOCKED (on 006–009) | decision log in `docs/DECISIONS.md` |

### Acceptance criteria — Phase 0
- Every external component has: licence (SPDX), source URL, redistribution permitted? (Y/N/conditions), how acquired (bundled / downloaded at runtime / user-installed).
- Every licence claim cites a primary source (LICENSE file, NuGet licence metadata, EULA text).
- Legacy .NET Framework support stated per OS explicitly as **Supported / Degraded / Unsupported**, never implied.
- Hands-on checks run locally where possible (Windows 11, .NET SDK 10.0.x present; Rust not yet installed).

---

## Phase 1 — Vertical slice (pending FORGE-010 approval)

Placeholder — tickets will be generated from `docs/VERTICAL-SLICE.md` once approved.
