# Forge IDE — Vertical-Slice Plan (DRAFT, pending approval)

## Purpose
Prove the risky parts end to end, on all three OSes, **before** building out features.
The slice is throwaway-tolerant but is written as the real `forge-core` / `forge-app` skeleton, so the good parts carry forward.

## The slice: one user journey

> Open `Sample.slnx` (console app + class library + a SDK-style `net48` library + a legacy non-SDK `net472` library + an unsupported `vcxproj`) →
> Solution Explorer shows the tree (vcxproj marked unsupported) →
> open `Program.cs` in Monaco → completion, hover and diagnostics for a type defined in the class library → go to definition jumps across projects →
> in the Claude Code panel, ask Claude to edit `Library.cs` → the open editor reloads (clean buffer) or shows a conflict (dirty buffer), and diagnostics refresh →
> Build → an error appears in Problems → click it to navigate →
> set a breakpoint → Debug → stops, shows locals and call stack, step over, continue →
> Forge clearly reports "debugging not available for .NET Framework" on the net48 project.

Feature scope is intentionally narrow: a single editor group (no split), a minimal docking layout, one theme, no Git, NuGet, tests or Headroom.

## Spikes inside the slice (each has a measurable exit criterion)

| Spike | Question | Exit criterion |
|---|---|---|
| S1 Shell and editor performance | Tauri + Monaco meets targets? | Cold start < 2 s and idle RSS < 200 MB (excluding servers) on Win 11, macOS arm64, Ubuntu 24.04. Typing latency is smooth on a 10k-line file, including on WebKitGTK. If Linux fails, run a CodeMirror 6 comparison. |
| S2 Roslyn server | Loads multi-project solutions incl. legacy, with a minimal client? | Cross-project completion and definition on all three OSes. Record legacy-project behaviour per OS in the matrix (replace the `?` cells). Network capture shows no telemetry with `--telemetryLevel off`. |
| S3 Debugging | netcoredbg on .NET 10 on each OS? | Breakpoint, step, locals and call stack on Win x64, Linux x64 (Ubuntu 22.04 glibc), macOS arm64 (signed). |
| S4 Claude terminal | Hook-based state detection reliable? | `--settings` hooks coexist with the user's own hooks. The running/awaiting badge is correct for prompt, permission request, finish and Esc interrupt. Panel close/reopen keeps the session. |
| S5 File sync | No lost or overwritten edits? | Automated test: 1,000 randomised external writes, renames and deletes while editing. Zero silent overwrites, zero missed reloads. |
| S6 No-VS guarantee (D8) | Does everything work with the .NET SDK alone? | The slice journey passes on CI runners with no Visual Studio or Build Tools. Roslyn server confirmed not to load VS MSBuild. |

## Engineering baseline set up in the slice
- Cargo workspace (`forge-core`, `forge-app`), `ui/` (SolidJS + Vite + TypeScript).
- CI: GitHub Actions or Azure DevOps matrix on windows-latest, ubuntu-22.04/24.04, macos-14 (arm64).
- CI gates: build, unit and integration tests, `cargo-deny` licence check, SBOM generation, a startup/memory benchmark recorded per run.
- Test fixtures: the `spikes/msbuild` projects from FORGE-003, promoted to `tests/fixtures/solutions/`.

## Proposed ticket breakdown (created after approval)
1. SLICE-01: Repo, toolchain, CI matrix, licence gate (Rust toolchain install needed on this machine)
2. SLICE-02: Tauri shell + SolidJS + dockview minimal layout + Monaco (S1 measurement harness)
3. SLICE-03: Document model (rope, three states) + FS watcher + reconciliation + conflict UI (S5)
4. SLICE-04: `.sln`/`.slnx` parser + MSBuild evaluation + Solution Explorer
5. SLICE-05: Generic LSP client + Roslyn descriptor + acquisition/consent flow + Monaco providers (S2)
6. SLICE-06: Build runner + diagnostics parsing + Problems panel
7. SLICE-07: DAP client + netcoredbg packaging + launch logic + debug UI (S3)
8. SLICE-08: PTY + xterm.js + Claude profile + state detection (S4)
9. SLICE-09: Cross-OS run, measurement report, update support matrix → go/no-go for Phase 1

Delegation plan: SLICE-03, 04 and 06 are well-specified and suit lower-cost agents with tests as the acceptance gate. SLICE-02, 05 and 07 are integration-heavy and stay with the lead or are closely reviewed.

## Prerequisites from the owner
- Access to macOS (arm64) and Linux machines **or** approval to use hosted CI runners (S1–S3 can't be validated on this Windows machine).
- Rust toolchain installation on this machine (rustup, user-level).
