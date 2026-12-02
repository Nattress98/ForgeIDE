# SLICE-09 — Cross-OS measurement report (DRAFT)

Status: evidence-gathering, 2026-12-01. Source: GitHub Actions on `main` (read-only `gh` queries), `docs/TICKETS.md`, commit messages. Nothing here was re-run for this report.
Anything not directly seen in a CI log, artifact or ticket is marked **unverified**. Numbers are quoted as recorded, not rounded.

Primary evidence runs:
- **R-latest = 46757230011** (commit 2bd92cb, 2026-12-01): test x4 green, perf Windows/Ubuntu 24.04 green, perf macOS cancelled, e2e smoke failed (informational). The run as a whole is reported as `failure`; the cause is unverified (the failing job is the `continue-on-error` e2e, and the cancelled macOS perf job).
- **R-perf-mac = 46624279212** (ae00e86): the only run with macOS perf artifacts (3 runs).
- **R-01 = 46528583190**: first all-green CI (SLICE-01).
- **R-bad = 46669514443** (f43137a): Linux/macOS tests failed on `cancelling_a_build_kills_the_tree`; later green in R-latest.
- Local = Windows 11 dev machine measurements recorded in `docs/TICKETS.md` (SLICE-02, SLICE-08) and `docs/research/05-terminal.md`. Not independently re-checked here.

Caveat on CI hosts: perf numbers on hosted runners are VMs (Windows/macOS) or Xvfb with no GPU (Linux). The macOS and Windows hosted images are not representative of target hardware. macOS arm64 hardware and a real Linux desktop have not been measured at all.

## 1. Criteria and spikes

Legend: PASS / FAIL / UNMEASURED / PARTIAL. "CI" cells cite run IDs.

### S1 Shell and editor performance
Target: cold start < 2 s, idle RSS < 200 MB (excluding servers), smooth typing on 10k lines incl. WebKitGTK, on Win 11 / macOS arm64 / Ubuntu 24.04.

| Metric | Windows | Linux (Ubuntu 24.04) | macOS (arm64) | Verdict |
|---|---|---|---|---|
| Cold start | Local (real Win 11, embedded bundle, busy machine): 2.4–3.2 s. CI R-latest runs 1/2/3: 16201.7 ms (true cold, first launch), 1503.7 ms, 782.1 ms | CI R-latest: 2506.8, 1117.6, 1114.8 ms. Earlier CI 46624279212: 1.0–1.7 s (per ticket; not re-read) | CI R-perf-mac: 4376.7, 2617.4, 2687.3 ms. R-latest: no data (job cancelled) | Windows: **FAIL** on real hardware (over 2 s), CI warm runs pass but the true-cold run fails. Linux: **PARTIAL** (1 of 3 over 2 s, cold-first). macOS: **FAIL** on VM, suspect (see frames) |
| Idle RSS | Local: 200 MB private incl. WebView2 (at the limit). CI `process_tree_mb` 533.5–571.9 MB (overstates; counts shared pages). CI `main_process_mb` 40.2–40.7 MB (main process only) | CI `main_process_mb` 147.7–148.6 MB; `process_tree_mb` 552.5–554.5 MB (overstates) | CI R-perf-mac `main_process_mb`=`process_tree_mb`: 79.8–82.1 MB, process_count not checked, so child processes are likely not counted: **unverified** | Windows: **PARTIAL** (200 MB at the limit; no clean private-memory metric in CI). Linux: **UNMEASURED** in a comparable metric (no private/PSS figure). macOS: **UNMEASURED** |
| Typing latency (200 keystrokes, 10k-line model) | CI p50 15.6 ms, p95 16.5–16.8 ms. Local: p50 2.9–4.2 ms, p95 5–11 ms | CI p50 16.0 ms, p95 17–18 ms (WebKitGTK under Xvfb, no GPU) | CI p50 17.0 ms, p95 20–58 ms (R-perf-mac) | **PASS** on Windows. Linux: **PASS** (one-frame latency, includes WebKitGTK; no CodeMirror comparison needed). macOS: **PARTIAL** (p95 58 ms in one run; VM) |
| frames_rendered | true x3 | true x3 | true in 1 of 3 (runs 2 and 3 false) | macOS render result **unreliable**; treat as suspect |

Overall S1: **FAIL** on Windows start-up (real hardware) and macOS start-up (VM); memory unverified on Linux/macOS. SLICE-02 notes ~1.8 s of the Windows local start-up is before navigation begins (WebView2 start-up), so the 2 s target may not be reachable without a different approach (early lightweight shell, lazy-loading the 4 MB Monaco bundle are the planned work).

### S2 Roslyn server
Target: cross-project completion and definition on all three OSes; legacy-project behaviour per OS recorded in the matrix; no telemetry with `--telemetryLevel off`.

| Item | Windows | Linux | macOS | Verdict |
|---|---|---|---|---|
| `roslyn_end_to_end` integration test (cross-project completion/definition; multi-project solution) | PASS, R-latest, 12.16 s | PASS ubuntu-22.04 (6.26 s) and 24.04 (8.79 s), R-latest | PASS, R-latest, 9.80 s | **PASS** on all four runners (assertions not re-read here; "cross-project definition" scope per ticket SLICE-05) |
| UI-level IntelliSense e2e (`ui/tests/intellisense.mjs`, 6/6) | Local only (ticket SLICE-05); not run in CI | not run | not run | Windows local PASS; Linux/macOS **UNMEASURED** |
| Legacy (non-SDK, net472) behaviour per OS, matrix `?` cells | Windows per FORGE-003 | not recorded | not recorded | **UNMEASURED** on Linux/macOS (FORGE-013 BLOCKED) |
| No telemetry network capture | not done | not done | not done | **UNMEASURED**. Test only sets `DOTNET_CLI_TELEMETRY_OPTOUT=1`; no network capture exists |

### S3 Debugging (netcoredbg, .NET 10)
Target: breakpoint, step, locals, call stack on Win x64, Linux x64 (Ubuntu 22.04 glibc), macOS arm64 (signed).

| Item | Windows | Linux | macOS | Verdict |
|---|---|---|---|---|
| `debug_session_end_to_end` (real netcoredbg against a net10 app) | PASS R-latest 3.78 s | PASS ubuntu-22.04 (2.01 s) and 24.04 (2.44 s) | PASS 2.79 s | **PASS** on all four runners. Durations suggest the test really ran (it self-skips when no netcoredbg build); the skip is not visible in passing-test output, so confirm with `--nocapture`: **unverified** |
| Linux binary on glibc 2.34 base | n/a | netcoredbg 3.1.3 pinned (upstream 3.2.0 needs glibc 2.38); 22.04 passes | n/a | PASS |
| macOS signing/entitlements | n/a | n/a | not verified (CI VM runs unsigned dev flow) | **UNMEASURED** |
| macOS x64 | n/a | n/a | no build | Matrix says U; consistent |
| UI debug e2e (`ui/tests/debug.mjs`) | Local only (commit 16a05de); not in CI | not run | not run | **UNMEASURED** outside Windows |

### S4 Claude terminal
Target: `--settings` hooks coexist with user hooks; badge correct for prompt, permission, finish, Esc; close/reopen keeps session.
- Windows (local, real Claude Code 2.1.333, 2026-12-01 per ticket SLICE-08 and `docs/research/05-terminal.md`): http hooks to loopback fire, `--settings` hooks merge, `PermissionRequest` detected immediately, `SessionStart` not delivered over http (fallback covers it). Detach-on-close with replay implemented. Verdict: **PASS (Windows, local)**. The ticket still shows SLICE-08 IN PROGRESS.
- CI: `claude_hook_relay` integration test passes on all four runners in R-latest (test counts not itemised here). It needs no real Claude.
- Linux/macOS with real Claude: **UNMEASURED**. Full badge matrix (prompt, permission, finish, Esc) on each OS: **unverified** (the ticket reports the permission and hook cases only).

### S5 File sync
Target: 1,000 randomised external writes/renames/deletes while editing; zero silent overwrites, zero missed reloads.
- `crates/forge-core/tests/fs_sync_stress.rs` uses `OPS = 1000`. It runs in `cargo test` on all four runners and passed in R-latest (6 passed on Windows, 5 on Linux/macOS in the first test binary; exact test-to-binary mapping not verified). Verdict: **PASS** on Windows, Linux (x2) and macOS, subject to that mapping check.
- UI-level reload/conflict e2e (`ui/tests/smoke.mjs`): passes locally on Windows; **fails in CI** (see gap 4).

### S6 No-VS guarantee (D8)
Target: slice journey passes on runners with no Visual Studio or Build Tools; Roslyn server confirmed not to load VS MSBuild.
- Linux and macOS runners inherently have no VS: `cargo test` (build/run, evaluate, Roslyn, debug) green on both in R-latest. Verdict: **PASS** for the tested core paths (not the UI journey).
- Windows: hosted images contain VS, so the CI proves nothing. SLICE-01b (SDK-only Windows container job) is **TODO**. FORGE-003 simulated SDK-only locally via `TargetFrameworkRootPath` (SDK-only runs on a VS machine; not a true SDK-only test). Verdict: **UNMEASURED**.
- "Which MSBuild was loaded per project" reporting: listed open in SLICE-05. **UNMEASURED**.

### Engineering baseline (VERTICAL-SLICE.md)
| Gate | Result |
|---|---|
| CI matrix windows-2025, ubuntu-22.04, ubuntu-24.04, macos-15 | PASS (R-latest, R-01) |
| fmt + clippy + typecheck | PASS (R-latest) |
| cargo-deny licence + advisories, npm licence gate | PASS (R-latest) |
| SBOM (CycloneDX) | PASS, artifact `sbom-cyclonedx` in R-latest |
| Startup/memory benchmark recorded per run | PARTIAL: Windows and Linux in R-latest; macOS cancelled in R-latest, last good in 46624279212 |
| Fixtures promoted to `tests/fixtures/solutions/` | **unverified** (not checked) |

CI stability note (from the run list): of the 15 most recent `main` runs, 12 ended `failure`, 3 `cancelled`, 0 `success`. Causes seen: `cancelling_a_build_kills_the_tree` failed on Linux and macOS in R-bad (assertion `!outcome.success` at `build_run.rs:231`), later fixed or flaky (unverified which); e2e smoke failures; some runs cancelled by `concurrency: cancel-in-progress`. Individual causes for runs other than R-latest, R-bad were not examined.

## 2. Matrix update status (ARCHITECTURE.md §4)

I have **not** edited the matrix; the evidence does not justify replacing `?` cells.
- §4.1 Debug row: Linux **S¹** and macOS arm64 **D²** are supported by CI evidence only for headless DAP on hosted runners (S3). Signing remains open, so keep `D²`.
- §4.2 `?` cells (SDK-style WinForms/WPF on Linux/macOS, legacy csproj IntelliSense and Build on Linux/macOS): **UNMEASURED**. Needs FORGE-013.

## 3. Gaps blocking go/no-go

| # | Gap | Blocks | Concrete next action |
|---|---|---|---|
| 1 | Windows start-up over 2 s on real hardware (local 2.4–3.2 s; ~1.8 s before navigation; first CI cold launch 16.2 s) | S1 | Profile WebView2 start-up; ship a lightweight first-paint shell; lazy-load Monaco (4 MB). Re-measure on a clean Windows 11 machine, after reboot, with p50/p95 over >= 10 cold launches. Decide whether to restate the target as "time to interactive shell" vs "editor ready" |
| 2 | macOS: only VM data, start-up 2.6–4.4 s, 2 of 3 runs `frames_rendered: false`; perf job cancelled in R-latest and R-bad-era runs | S1, S3 | Find why `perf S1 (macos-15)` is cancelled (job logs, timeouts); activate the app window before measuring; obtain a real arm64 Mac measurement (owner machine or paid arm64 runner) |
| 3 | Idle memory has no comparable metric across OSes (`process_tree_mb` overstates; macOS metric shows main process only) | S1 | Add per-OS private/PSS (Windows private bytes, Linux PSS, macOS footprint) to the harness; re-run on all three |
| 4 | e2e smoke is Windows-only and informational; on hosted runners the WebView2 DevTools port never opens (R-latest: "Forge page did not appear on the DevTools port") | S5 (UI), S4, S2 UI | Capture runner diagnostics (WebView2 runtime version, `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` / `--remote-debugging-port` plumbing, user-data-folder); alternatively a WebDriver runner (tauri-driver, WebKitWebDriver on Linux). Once green, remove `continue-on-error` and add `intellisense.mjs` and `debug.mjs` |
| 5 | LSP and debug UI journeys never run on Linux/macOS; only core integration tests do | S2, S3 | Cross-OS UI e2e (gap 4); until then run the journey by hand on Ubuntu 24.04 and a Mac and record results |
| 6 | SLICE-01b: SDK-only Windows container job not built; hosted Windows has VS | S6 | Add a `mcr.microsoft.com/dotnet/sdk` Windows Server Core container job running the fixture build/evaluate/Roslyn tests; assert VS MSBuild not loaded |
| 7 | FORGE-013: FORGE-003 matrix not run on macOS/Linux; legacy-project behaviour `?` cells open | S2, matrix | Run `spikes/msbuild` fixtures in CI on ubuntu and macos with result capture (JSON artifact); edit §4 cells from the results |
| 8 | No telemetry network capture for the Roslyn server (`--telemetryLevel off`) | S2 | Capture on one OS (e.g. Linux `strace`/`tcpdump` or Windows ETW/Fiddler) during the e2e; record destinations; add an automated check if possible |
| 9 | macOS arm64 debugger signing/entitlements unverified; osx-x64 has no build | S3 | Test a signed netcoredbg on real arm64 hardware; record outcome in matrix footnote ² |
| 10 | S4 verified only on Windows; full badge matrix (finish, Esc) not itemised; SLICE-08 still IN PROGRESS | S4 | Run the four-case checklist (prompt, permission, finish, Esc) on Linux and macOS with real Claude; add results to research/05 |
| 11 | CI reliability: 0 of the last 15 `main` runs were fully green (R-latest `failure` overall); Linux/macOS flake on `cancelling_a_build_kills_the_tree` in R-bad | all | Determine why R-latest is `failure` (e2e job conclusion should not fail the run); stabilise or quarantine flaky tests; get one fully green run on main as the evidence baseline |
| 12 | Open owner-level items: FORGE-011 (legal review), FORGE-012 (`notify`, conpty/OpenConsole, nuget.exe terms) | Phase 1 exit | Owner/counsel decisions; not CI-measurable |

## 4. Draft recommendation

**Conditional / no-go until blockers 1, 2, 4 and 6 are resolved.** This is a draft for the owner; no decision has been made.

Reasoning:
- Strong: the architecture holds. Roslyn (S2), netcoredbg (S3), file sync stress (S5) and the build/run core pass on Windows, Ubuntu 22.04/24.04 and macOS 15 in CI. Typing latency is fine everywhere measured. Licence, SBOM and lint gates are green.
- Not proven: S1 start-up fails on real Windows (2.4–3.2 s against < 2 s) and is worse on the macOS VM; memory is at the 200 MB limit on Windows and unmeasured elsewhere; S6's Windows half and the telemetry check are not done; every UI-level journey outside Windows is unrun.
- None of the failures looks like a shell/editor rejection. The spec's fallback (CodeMirror 6) is gated on Linux typing failure, which did not occur. Start-up is attributed mostly to WebView2 init and bundle size, both addressable.

Suggested path: (a) fix gaps 1, 3, 4, 6, 7 (mostly CI and harness work, no new technology); (b) get one fully green main run including cross-OS e2e; (c) take one real Mac measurement; (d) then re-issue this report with the remaining `UNMEASURED` cells filled and ask the owner for a go. If start-up cannot get under 2 s after the planned work, ask the owner to restate the S1 target (e.g. time to usable shell) instead of treating it as a stack failure.
