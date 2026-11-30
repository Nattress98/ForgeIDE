# FORGE-004: Debugging research (DAP, licensing, legacy .NET Framework)

Date of research: 2026-11-30. Research only; no binaries downloaded or executed.
Convention: claims without a primary source I actually read are marked UNVERIFIED.

## 1. Recommendation

1. **Primary engine: netcoredbg (Samsung, MIT), over DAP, for all CoreCLR targets (.NET Core 3.1 / .NET 5+ including 8/9/10).** It is the only mature, MIT-licensed, DAP-speaking .NET debugger with prebuilt binaries for Windows, Linux x64/arm64 and macOS arm64.
2. **vsdbg is unusable** (licence restricted to Microsoft IDEs). Do not bundle, download, or auto-fetch it, and do not spoof VS Code to obtain it.
3. **.NET Framework 4.x (desktop CLR) has no off-the-shelf independently licensed DAP debugger.** State this explicitly in the product and docs:
   - Windows: **Degraded** at MVP. Forge builds and runs net4x projects but offers *no integrated debugging*. Offer "debug on a modern TFM" (multi-target) where the project has one, and "attach with an external tool" as documented escape hatches.
   - macOS/Linux: net4x debugging **Unsupported** except via Mono (see section 4), which is best-effort and only suits console/library/Mono-compatible apps. Do not claim it for WinForms/WPF/classic ASP.NET.
4. **Post-MVP spike (time-boxed) for a desktop-CLR adapter on Windows.** Candidate: SharpDbg (MIT, C#, DAP, built on the ICorDebug wrapper ICorDebugSharp) or a thin DAP adapter over ClrDebug (MIT). ICorDebug is the same API the desktop CLR exposes, so the technology could work, but I found no evidence that either project supports .NET Framework (UNVERIFIED). Treat as an open question, not a plan.
5. **Hedge on netcoredbg's slow maintenance:** keep the debug adapter behind a small abstraction (adapter path + launch/attach config) so that SharpDbg or DNCDbg (MIT fork of netcoredbg 3.1.3) could be swapped in. Pin and test the netcoredbg version in CI.
6. Forge owns the launch semantics. netcoredbg does not read `launchSettings.json`, build, or manage `VSTEST_HOST_DEBUG`. Forge must implement these in its own debug-configuration layer (section 5).

## 2. vsdbg: exact licence restriction

- Microsoft's own wiki page for the C# extension debugger: https://github.com/dotnet/vscode-csharp/blob/main/docs/debugger/Microsoft-.NET-Core-Debugger-licensing-and-Microsoft-Visual-Studio-Code.md
  - "vsdbg is not an open source product but rather is a proprietary part of Visual Studio."
  - "It is licensed to work only with IDEs from Microsoft -- Visual Studio Code, Visual Studio, or Visual Studio for Mac."
  - "the debugger is only licensed to work with the Microsoft-distributed version of Visual Studio Code."
- The licence clause itself, as quoted in https://github.com/dotnet/core/issues/4788 : "You may only use the Microsoft .NET Core Debugger (vsdbg) with Visual Studio Code, Visual Studio or Visual Studio for Mac software to help you develop and test your applications." (I read it via that issue's quotation, not from the shipped licence file; the vsdbg-specific licence file itself was not fetched.)
- The C# extension runtime licence (https://github.com/dotnet/vscode-csharp/blob/main/RuntimeLicenses/license.txt) says: "You may only use the C# Extension for Visual Studio Code with Visual Studio Code, Visual Studio or Xamarin Studio software to help you develop and test your applications." It also prohibits "share, publish, rent, or lease the software, or provide the software as a stand-alone offering for others to use."
- Status: the 2020 request to relax this (dotnet/core#4788) received no Microsoft reply on the page. I found no announcement that Microsoft has opened or relicensed vsdbg as of 2026-11-30 (negative search result, not proof).

**Conclusion: Forge IDE is not a Microsoft IDE, so Forge cannot use or redistribute vsdbg.** This is confirmed.

## 3. netcoredbg findings

**Source:** https://github.com/Samsung/netcoredbg ("managed code debugger with GDB/MI, VSCode DAP and CLI interfaces for CoreCLR").

**Licence:** MIT, Copyright Samsung Electronics Co., LTD (2017). https://raw.githubusercontent.com/Samsung/netcoredbg/master/LICENSE

**Releases** (from https://github.com/Samsung/netcoredbg/releases.atom):

| Version | Date |
|---|---|
| 3.2.0-1092 | 2026-06-25 |
| 3.1.3-1062 | 2025-12-12 |
| 3.1.2-1054 | 2024-11-02 |
| 3.1.1-1042 | 2024-09-05 |
| 3.1.0-1031 | 2024-03-22 |
| 3.0.0-1018 | 2023-12-15 |

**Maintenance:** Alive but slow: 2 releases in 2025-2026 (about every 6 months), last commit 2026-06-24 ("Bump to 3.2.0-1 version"), recent commits are bug fixes (Nullable<T> inspection, leak fixes, interop function breakpoints). 77 open issues and 16 open PRs at time of reading. A single vendor (Samsung) maintains it, so there is bus-factor risk. Issue triage appears thin (e.g. #263 has no maintainer response).

**Prebuilt assets, release 3.2.0-1092** (https://github.com/Samsung/netcoredbg/releases/expanded_assets/3.2.0-1092):
`netcoredbg-linux-amd64.tar.gz`, `netcoredbg-linux-arm64.tar.gz`, `netcoredbg-osx-arm64.zip`, `netcoredbg-win64.zip`.
- **osx-arm64: a prebuilt asset now exists** (the old gap is closed in the release list). README still says "the MacOS arm64 build (M1) is community supported and may not work as expected" (https://raw.githubusercontent.com/Samsung/netcoredbg/master/README.md). Open issue #256 (Oct 2026): macOS arm64 reports exit code 0 instead of 23.
- **osx-amd64 is missing from 3.2.0** (issue #235, opened 2026-07-07; maintainer said 2026-07-10 they will "try to include" x64 macOS in the next release). Earlier releases (e.g. 3.1.3) probably had osx-amd64 (UNVERIFIED). Minimum macOS was raised to 12 (commit "Specify the minimum supported version of macOS", 2026-06-11).
- **win-x64 only.** No win-arm64 or win-x86 asset in 3.2.0. The source builds for x86/ARM; building our own is possible.
- **Linux glibc regression:** 3.2.0 Linux assets need glibc 2.38 and GLIBCXX_3.4.32 (3.1.3 needed 2.34), breaking Debian 12 and Ubuntu 22.04 (issue #263, 2026-11-25, unanswered). Matters for our Linux installers: either build netcoredbg ourselves on an older base or pin 3.1.3 on Linux.

**dbgshim:** README does not mention dbgshim. Microsoft ships it as NuGet `Microsoft.Diagnostics.DbgShim` (+ per-RID packages for win-x64/x86/arm64, linux-x64/arm64/musl, osx-x64/arm64), licence **MIT**, latest 10.0.750501 (2026-10-07), 9.0.661903 (2026-01-06). Page says "Internal implementation package not meant for direct consumption." https://www.nuget.org/packages/Microsoft.Diagnostics.DbgShim
How the netcoredbg release zips obtain dbgshim (bundled vs resolved from installed runtime) was not verified (UNVERIFIED). Issue #158 ("Unable to load dbgshim.dll") shows it can fail. Check before packaging: unpack a release in a clean directory (do not run) and inspect contents and THIRD-PARTY notices.

**DAP feature coverage** (README plus issue list; I did not run it, so hands-on behaviour is UNVERIFIED):
- Launch and attach by PID (`--attach <pid>`), `--interpreter=vscode`, `--server[=4711]` for TCP, or stdio: `netcoredbg --interpreter=vscode -- dotnet app.dll`.
- Breakpoints (line, function; conditional and hit-count expected from the DAP surface: UNVERIFIED), step in/over/out, stack, locals, evaluate/watch, setVariable/setExpression, exception breakpoints and `exceptionInfo`.
- No hot reload (DNCDbg's comparison table also lists it as not supported by NetCoreDbg except partial; treat as unsupported).
- Interop (native/mixed) mode: Linux and Tizen only.

**Known issues** (open, https://github.com/Samsung/netcoredbg/issues):
- Async stepping: #265 `next` over `yield return` in async iterators does not stop in consumer; #264 `stepOut` fails with 0x80004005 in async iterators and ValueTask methods.
- Evaluation: #246 `.Length` on arrays and `.HasValue` on Nullable fail in evaluate; #241 indexer called without argument; #242 `DebuggerBrowsable(Never)` ignored on fields; #247/#248 setExpression/setVariable bugs; #252 static field read runs func-eval twice; no DebuggerDisplay/DebuggerTypeProxy support (per SharpDbg comparison table).
- Attach: #205 (0x80070057), #251, #261 fail at `configurationDone` (timing, debugger-disabled runtimes).
- #250 breakpoint skipped under Just-My-Code reports "no symbols loaded"; #188 breakpoints not hit with xunit.v3; #217 "3.1.3 fails on every run" (details not read).
- Gentoo/nixpkgs packaging data suggest the 3.1.x line builds against SDK 10 (weak signal).
- **.NET 8/9/10 support:** no issue found saying they are unsupported, and dbgshim 8/9/10 packages exist, but I found no official support statement (UNVERIFIED). Microsoft's own .NET 10.0.4 shipped a debugger regression on macOS (Arm64 especially) fixed in 10.0.5, per a Microsoft devblogs post surfaced in search (https://devblogs.microsoft.com/dotnet/?p=59714; not read in full). Add .NET 8/9/10 smoke tests per OS in CI.
- macOS code-signing/entitlements: no netcoredbg-specific documentation found (UNVERIFIED). Forge must sign and notarise the bundled binary with its own Developer ID. Whether the debuggee needs `com.apple.security.get-task-allow` or the debugger needs special rights was not established; test on a hardened-runtime build.

## 4. .NET Framework (desktop CLR) debugging

| Option | Licence | Verdict |
|---|---|---|
| vsdbg | Proprietary, Microsoft IDEs only | Out. |
| netcoredbg | MIT | CoreCLR only by design ("for CoreCLR"). No evidence of desktop CLR support; I found no issue claiming it works (UNVERIFIED). Only Mono/Godot-related issues (#115 closed, #173, #189) appear. Treat as unsupported for net4x. |
| dnSpyEx (https://github.com/dnSpyEx/dnSpy) | GPL-3.0 ("dnSpy is licensed under GPLv3") | Genuinely debugs .NET Framework and .NET (breakpoints, conditional, locals/watch, first-chance exceptions), v6.6.0 released 2026-06-20 (date year inferred, .NET 10 build). But it is a Windows WPF GUI with no DAP, and GPL conflicts with the MIT/Apache and permissive-only dependency goal. Do not link, embed, or bundle. Possible user-installed "open in external debugger" hand-off only. |
| ICorDebug-based wrappers | ClrDebug (https://github.com/lordmilko/ClrDebug) MIT; ICorDebugSharp (https://github.com/MattParkerDev/ICorDebugSharp) MIT | Building blocks, not debuggers. ClrDebug is tagged `net-framework` and `netcore`. Writing our own desktop-CLR DAP adapter is a multi-month project. |
| SharpDbg (https://github.com/MattParkerDev/sharpdbg, forks incl. lextudio) | MIT, 996 commits, no releases listed | New C# DAP debugger on ICorDebugSharp; installable as `dotnet tool`. Targets net10; .NET Framework not mentioned (UNVERIFIED). Lists async stepping and Source Link as still being worked on (per lextudio fork README search snippet). Watch and evaluate as netcoredbg's successor and possible net4x base. |
| MDbg / old ICorDebug samples | Unknown (UNVERIFIED) | Not investigated beyond noting they are CLI samples, not DAP. |
| Mono soft debugger | debugger-libs (https://github.com/mono/debugger-libs) MIT; vscode-mono-debug (https://github.com/Microsoft/vscode-mono-debug) MIT, Copyright Microsoft | Works for apps *run under Mono* on macOS/Linux/Windows. vscode-mono-debug was **archived by its owner on 2026-11-16**, so no maintenance; it is a VS Code extension, not a standalone DAP binary, though its adapter is Node-based DAP (UNVERIFIED packaging). Mono stewardship moved from Microsoft to WineHQ in Sept 2024 (https://winehq.org/news/2024091701); last Mono release reported as Feb 2024 (secondary source: https://betanews.com/2024/08/27/mono-project-stewardship-transition-winehq). Mono cannot faithfully run WinForms/WPF/WCF-hosted/classic ASP.NET workloads, so it is not a true net4x debug story. |
| JetBrains Rider debugger | Proprietary | Out. |

**Realistic fallbacks, in order of preference:**
1. **Multi-target for debugging:** if a project multi-targets (e.g. `net48;net8.0`), Forge debugs the modern TFM with netcoredbg. Forge UI must show which TFM is being debugged. Does not apply to single-target net4x projects.
2. **Build and run only** for net4x on Windows (run via `msbuild`/`dotnet build` plus launching the exe/IIS Express), clearly labelled "Debugging not available for .NET Framework in Forge".
3. **Documented external attach:** user attaches Visual Studio/dnSpyEx/WinDbg themselves. Forge only helps launch the process (e.g. "launch and wait", print PID). Do not call or bundle these.
4. **Mono (macOS/Linux, best-effort, post-MVP):** flagged experimental.
5. **Future:** SharpDbg or own ClrDebug adapter on Windows only (spike).

Note that legacy-project *building* on macOS/Linux also needs Mono/MSBuild or reference assemblies; that is out of scope here but affects the matrix below (see ticket on build/workspace).

## 5. Hot paths

All via DAP `launch`/`attach` requests built by Forge.

- **ASP.NET Core with launchSettings.json:** netcoredbg launches a program plus args and `env`; it does not interpret launch profiles. Forge should parse `Properties/launchSettings.json` (profile selection, `applicationUrl`, `environmentVariables`, `commandLineArgs`, `workingDirectory`), run `dotnet build`, then DAP-launch `dotnet <path>.dll` (or the apphost) with `ASPNETCORE_URLS`/`ASPNETCORE_ENVIRONMENT` set, mirroring what `dotnet run --launch-profile` does. Browser launch (`launchBrowser`) is done by Forge, not the debugger. Not tested here; UNVERIFIED in practice.
- **`dotnet test` under the debugger:** per https://raw.githubusercontent.com/microsoft/vstest/main/docs/diagnose.md, setting `VSTEST_HOST_DEBUG=1` makes the testhost "halt until debugger is attached" and prints its process ID (`VSTEST_RUNNER_DEBUG` does the same for the runner). Flow: Forge runs `dotnet test` with `VSTEST_HOST_DEBUG=1`, parses the printed PID from stdout, starts netcoredbg in `--attach <pid>`. Known risk: attach reliability issues #205/#251/#261 (`configurationDone` failures). Hence need integration tests for it.
- **Attach to process:** `--attach <pid>` supported. Forge needs a process picker (filter to dotnet processes). Debuggee must not be started with the debugger disabled (#251). On Linux, ptrace scope (`/proc/sys/kernel/yama/ptrace_scope`) and same-user constraints may block attach (UNVERIFIED but typical). On macOS, attach to other-user or hardened-runtime processes may fail (UNVERIFIED).

## 6. Debug support matrix

Legend: S = Supported, D = Degraded, U = Unsupported. Engine in brackets. "D" for netcoredbg-based cells means supported, but with the known issues above (async stepping, evaluation gaps, macOS arm64 community support).

| Runtime / project type | Windows x64 | macOS x64 | macOS arm64 | Linux x64 | Linux arm64 |
|---|---|---|---|---|---|
| .NET 8/9/10 console / library / test | S [netcoredbg 3.2.0] | D [netcoredbg; no 3.2.0 binary, use 3.1.3 or self-build] | D [netcoredbg osx-arm64, community-supported] | S [netcoredbg; glibc caveat] | S [netcoredbg; glibc caveat] |
| ASP.NET Core (launchSettings) | S [netcoredbg + Forge launch logic] | D | D | S | S |
| `dotnet test` (VSTEST_HOST_DEBUG attach) | D [netcoredbg attach] | D | D | D | D |
| Attach to running .NET Core process | D [netcoredbg; #205/#251/#261] | D | D | D [ptrace perms] | D |
| .NET Framework 4.x (WinForms/WPF/console/classic ASP.NET) | U at MVP (build/run only) [no engine; spike: SharpDbg/ClrDebug] | U | U | U | U |
| .NET Framework 4.x console/library under Mono | D, optional [Mono soft debugger; unmaintained adapter] | D, experimental | D, experimental (Mono arm64 UNVERIFIED) | D, experimental | D, experimental |
| Multi-target (net48 + net8.0), debugging the modern TFM | S [netcoredbg] | D | D | S | S |
| Hot reload | U | U | U | U | U |
| Mixed native/managed | U (interop mode is Linux/Tizen only) | U | U | D (interop mode, UNVERIFIED) | D (same) |
| Windows arm64 host | U for netcoredbg prebuilt (no asset); self-build UNVERIFIED | n/a | n/a | n/a | n/a |

The UI must display the "Unsupported"/"Degraded" reason in plain language (brief section 3 and 8 require explicit explanation).

## 7. Licence table

| Component | Licence | Compatible with MIT/Apache Forge? | Notes |
|---|---|---|---|
| vsdbg | Proprietary, Microsoft IDEs only | No | Never use. |
| netcoredbg | MIT | Yes | https://github.com/Samsung/netcoredbg |
| Microsoft.Diagnostics.DbgShim (NuGet) | MIT (per NuGet page) | Yes | Confirm exact LICENSE and third-party notices in the nupkg before shipping. |
| CoreCLR/dotnet-runtime code netcoredbg builds against | MIT (dotnet/runtime, UNVERIFIED here) | Yes | Include in third-party notices. |
| DNCDbg (netcoredbg fork) | MIT | Yes | Small project, 30 stars, no releases listed. |
| SharpDbg, ICorDebugSharp | MIT | Yes | Young; no tagged releases seen. |
| ClrDebug | MIT | Yes | |
| dnSpyEx | GPL-3.0 | No (do not bundle or link) | External user tool only. |
| Mono.Debugger.Soft / debugger-libs | MIT | Yes | Older distro packages show "GPL-2.0+ or LGPL-2.0+ or MIT" (SUSE) for the Mono debugger package; use the MIT source repo. |
| vscode-mono-debug | MIT (Microsoft) | Yes | Archived 2026-11-16. |
| .NET Framework ICorDebug (mscordbi) | Windows/.NET Framework component | Not redistributed | Already installed with .NET Framework; do not ship. |

## 8. Redistribution notes (bundle vs download-on-demand)

- netcoredbg is MIT, so bundling in installers is permitted with notice retention. **Recommended: bundle** a pinned netcoredbg per OS/arch in the installer (Windows x64, Linux x64/arm64, macOS arm64; macOS x64 built from source or older release), because offline-first and "no cloud service" are brief requirements, and users cannot be asked to hunt for debugger binaries.
- Alternative **download-on-demand** from GitHub releases at first debug with SHA-256 pinning: smaller installer and independent updates, but needs network and our own checksum list. Acceptable fallback for platforms where we do not self-build.
- **Build from source in our CI** on an old-glibc base (to avoid #263) and sign/notarise on macOS. This also fixes the missing osx-amd64 and gives Windows arm64 (UNVERIFIED). Requires clang on Unix and VS 2019+ on Windows per README.
- Resolve dbgshim consistently (bundle the MIT NuGet RID-specific binary matching the highest runtime we support, since dbgshim is generally forward-compatible; UNVERIFIED). Verify how netcoredbg finds it.
- Add to CI: licence inventory entries, third-party notices (Samsung copyright, Microsoft MIT notices), SBOM entry with exact version and SHA-256.
- Never ship, fetch, or reference vsdbg or the C# extension's `.debugger` folder. Never impersonate VS Code's identity to get it.

## 9. Risks

1. **Maintenance/bus factor:** netcoredbg has ~2 releases a year, one vendor, unanswered issues. Mitigation: abstraction layer, CI test matrix, fork readiness (DNCDbg, SharpDbg).
2. **Quality gaps vs vsdbg/VS:** async iterator stepping, evaluation, DebuggerDisplay missing. Users will compare against Visual Studio. Document limitations.
3. **macOS:** arm64 "community supported", Intel binary missing in latest release, .NET 10.0.4 debugger regression on macOS ARM64 fixed in 10.0.5 (secondary source). Signing/notarisation unknown.
4. **Linux glibc baseline** of 3.2.0 binaries excludes Debian 12/Ubuntu 22.04.
5. **.NET Framework debugging is absent on every OS.** Directly contradicts the owner's biggest concern; must be disclosed prominently. Pursue the spike early so the answer is known before Phase 5.
6. **launchSettings/test/attach logic is Forge's responsibility**; each is a test surface (brief section 19 asks for debugger integration tests).
7. **Vendor policy risk:** Microsoft could change dbgshim packaging ("internal implementation package") or runtime debugging protocol, breaking netcoredbg between .NET releases (the 10.0.4 regression shows this class of risk).
8. Project-licence risk if anyone proposes bundling dnSpyEx (GPL-3.0): reject.

## 10. Open questions

1. How does the netcoredbg Windows zip locate dbgshim: bundled copy or from the installed runtime? Inspect contents of the release zips (without running them).
2. Does netcoredbg 3.2.0 pass a .NET 10 smoke test on each OS (launch, breakpoint, locals, attach)? Need hands-on testing; no official support statement found.
3. Does SharpDbg or any ICorDebug-based adapter work against .NET Framework 4.8 on Windows? Does the owner accept a 1-2 week spike, and potentially funding a desktop-CLR DAP adapter?
4. Which share of the owner's real legacy projects multi-target or could be retargeted (WinForms/WPF/ASP.NET classic vs library/console)? That determines how often the fallback helps.
5. macOS: what entitlements/signing does a bundled debugger need on Apple Silicon with hardened runtime; does attach to hardened apps work?
6. Will Samsung ship osx-amd64 and an older-glibc Linux build in the next release (issues #235, #263)? Otherwise we self-build.
7. Is the Mono soft debugger worth supporting at all now that vscode-mono-debug is archived and Mono is minimally maintained by WineHQ? Recommend no for MVP.
8. Confirm the vsdbg-specific licence file text from a shipped vsdbg package (we only have the quotation in dotnet/core#4788 and Microsoft's wiki); legal review recommended for the final licence audit.
9. Windows arm64 host: self-build netcoredbg or ship x64 under emulation (UNVERIFIED viability).
