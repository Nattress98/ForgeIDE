# FORGE-002: Roslyn-based C# language server options

Date of research: 2026-11-30. Scope: research only. Not legal advice; the licence conclusions below should be confirmed by counsel before release.
Method: NuGet/Azure DevOps feed JSON APIs (nuspec metadata only, no binaries downloaded or executed), GitHub raw files, web pages. Items marked UNVERIFIED were not confirmed from a primary source.

## 1. Recommendation

1. **Primary: the `roslyn-language-server` .NET tool, published by Microsoft on nuget.org.** Latest 5.13.0-1.26514.10 (published 2026-10-15). It is a dotnet tool, with RID-specific packages (`roslyn-language-server.win-x64`, `.linux-x64`, `.osx-arm64`, and others), and it wraps Microsoft.CodeAnalysis.LanguageServer.
   - nuspec licence is `MIT` (SPDX expression), built from github.com/dotnet/roslyn (MIT).
   - Its README documents use from clients other than VS Code: stdio or pipe, `--autoLoadProjects`, and `--telemetryLevel off`.
   - Forge should NOT bundle it. At first run (or in the installer's post-step) Forge should run `dotnet tool install --tool-path <forge-data-dir>/roslyn-ls roslyn-language-server --prerelease --version <pinned>`, so it comes straight from nuget.org. This also sidesteps the redistribution question.
   - The tool needs a .NET 10 runtime or later. The user already needs the SDK for build/run, so this is acceptable.
2. **Fallback / second option: csharp-ls** (MIT, `dotnet tool install csharp-ls`, v0.29.0 on 2026-11-18). It is independently maintained and built on Roslyn libraries, with no Microsoft binaries or EULA involved. The cost is that it needs the .NET 11 SDK as of 0.29.0, and it has no Razor/Dev-Kit-level features beyond its own.
3. **Do not use**: the VS Code C# extension VSIX or anything extracted from it (EULA, see section 3); anything from C# Dev Kit; vsdbg; the XAML/Copilot components.
4. **OmniSharp-roslyn** is not recommended for a new product. It is maintained at a low level and 2.0.0 dropped the .NET Framework and Mono code paths.

Highest-impact open item: confirm that the proprietary-licensed Microsoft.VisualStudio.Telemetry-family assemblies are (or are not) inside the tool package, and that Microsoft considers third-party IDE use of the MIT-labelled package fine (section 7).

## 2. Comparison table

| | roslyn-language-server (MS) | csharp-ls | OmniSharp-roslyn |
|---|---|---|---|
| Source licence | MIT (dotnet/roslyn License.txt) | MIT | MIT |
| Binary licence (nuspec) | MIT, requireLicenseAcceptance=true | MIT | MIT (UNVERIFIED for release artifacts) |
| Acquisition | nuget.org dotnet tool, 5.13.0-1.26514.10 (2026-10-15) | nuget.org dotnet tool, 0.29.0 (2026-11-18) | GitHub releases (not checked) |
| Maintainer / activity | Microsoft; 12 package versions published Jul-Oct 2026 | One maintainer; releases 2026-04-16, 06-11, 07-15, 08-24, 09-13, 11-18 | 2.0.0 and 1.40.0 both dated 2026-09-17 in CHANGELOG; before that 1.39.15 on 2025-11-13 (low activity) |
| Runtime need | .NET 10+ runtime | .NET 11 SDK (0.29.0), loads net10.0 and older projects | .NET runtime; Mono dropped in 2.0.0 |
| Completion, hover, signature help, definition, references, rename, code actions, formatting, diagnostics | All (same server as VS Code C# extension / Dev Kit) | Completion, diagnostics, refactoring listed in README; the rest UNVERIFIED in detail | Yes, but less complete than the Roslyn server |
| Razor/cshtml | Yes, in the tool (README says "C# and Razor") | Optional, needs .NET SDK 9+ for semantic tokens; hover/definition/references/tag helper completion | Not a focus |
| Legacy non-SDK csproj | Via BuildHost (section 5) | Claims .NET Framework 4.8 and .NET Core 3 "and potentially earlier"; mechanism UNVERIFIED | 2.0.0 removed Framework/Mono code; relies on Roslyn BuildHost (1.40.0) |
| Custom protocol | Several (section 4) | Fewer; standard LSP mostly | Mostly standard |
| Telemetry | `--telemetryLevel off` supported | None known | None known |
| Risk | Prerelease-only versions, flags may change | Single maintainer; SDK requirement jumps | Dead-end trajectory |

## 3. Licence table

| Component | Version | SPDX | Source URL | Redistribution allowed? |
|---|---|---|---|---|
| dotnet/roslyn source | main | MIT | https://raw.githubusercontent.com/dotnet/roslyn/main/License.txt | Yes (MIT) |
| roslyn-language-server (tool) | 5.13.0-1.26514.10 | MIT (nuspec `license type=expression`) | https://api.nuget.org/v3-flatcontainer/roslyn-language-server/5.13.0-1.26514.10/roslyn-language-server.nuspec | MIT permits it. Not recommended anyway: download at runtime. Contents of the nupkg were not inspected (UNVERIFIED) |
| roslyn-language-server.win-x64 (and other RID packages) | 5.13.0-1.26514.10 | MIT | https://api.nuget.org/v3-flatcontainer/roslyn-language-server.win-x64/5.13.0-1.26514.10/roslyn-language-server.win-x64.nuspec | As above |
| Microsoft.CodeAnalysis.LanguageServer.{win-x64,...,neutral} on nuget.org | 5.0.0-1.25277.114 (only version; published 2025-06-06) | MIT | https://api.nuget.org/v3-flatcontainer/microsoft.codeanalysis.languageserver.win-x64/5.0.0-1.25277.114/microsoft.codeanalysis.languageserver.win-x64.nuspec | Same. Stale; newer builds are on the Azure DevOps feeds only |
| Microsoft.CodeAnalysis.LanguageServer.* on vs-impl feed | 5.4.0-2.26179.14 (newest on that feed, ~2026-03) | MIT | https://pkgs.dev.azure.com/azure-public/vside/_packaging/vs-impl/nuget/v3/index.json | Public anonymous feed; MIT metadata |
| Microsoft.VisualStudio.Telemetry (declared dependency of the LS package up to 5.0.0; present in 17.14.18 and 18.4.16) | 17.14.8 as referenced | NOT an SPDX licence: "Microsoft Software License Terms" (Visual Studio Telemetry), nuspec uses licenseUrl only | https://visualstudio.microsoft.com/license-terms/mt736442/ | No general grant: licensed "to develop and test your applications", no "share, publish, rent or lease". Treat as NO |
| Microsoft.VisualStudio.RemoteControl | 16.3.52 | Same Microsoft VS licence (mt736442) | https://api.nuget.org/v3-flatcontainer/microsoft.visualstudio.remotecontrol/16.3.52/microsoft.visualstudio.remotecontrol.nuspec | Treat as NO |
| Microsoft.VisualStudio.Utilities.Internal | 16.3.90 | Microsoft VS licence (mt736439, not fetched) | https://api.nuget.org/v3-flatcontainer/microsoft.visualstudio.utilities.internal/16.3.90/microsoft.visualstudio.utilities.internal.nuspec | Treat as NO (UNVERIFIED text) |
| Microsoft.TestPlatform.TranslationLayer | 17.5.0 | `license type=file` LICENSE_NET.txt, not SPDX | https://api.nuget.org/v3-flatcontainer/microsoft.testplatform.translationlayer/17.5.0/microsoft.testplatform.translationlayer.nuspec | UNVERIFIED (file not read) |
| Other LS dependencies (StreamJsonRpc, ServiceHub.Framework, VS.Composition, VS.Threading, Nerdbank.Streams, ICSharpCode.Decompiler, Microsoft.Build, Humanizer.Core, Elfie, DiaSymReader) | as in nuspec | MIT | nuspecs on api.nuget.org | Yes |
| SQLitePCLRaw (bundle_green, core, provider) | 2.1.0 | Apache-2.0 | https://api.nuget.org/v3-flatcontainer/sqlitepclraw.bundle_green/2.1.0/sqlitepclraw.bundle_green.nuspec | Yes |
| ExternalAccess.Copilot / LanguageServer.ExternalAccess.Copilot | 5.0.0-1.25277.114 | MIT (metadata) | nuget.org nuspec | Metadata says yes, but these hook into Copilot, a separate service. Not needed |
| Razor source (dotnet/razor) | main | MIT | https://raw.githubusercontent.com/dotnet/razor/main/LICENSE.txt | Yes |
| Microsoft.VisualStudioCode.RazorExtension / ExternalAccess.Razor.Features | 10.0.0-preview.26228.1 / 4.14.0-3.25176.5 | MIT (nuspec) | vs-impl feed nuspec | Metadata says yes |
| dotnet/vscode-csharp source | main | MIT | https://raw.githubusercontent.com/dotnet/vscode-csharp/main/LICENSE.txt | Yes (source only) |
| C# extension VSIX (built artifact) | any | Proprietary Microsoft EULA (package.json: `SEE LICENSE IN RuntimeLicenses/license.txt`) | https://raw.githubusercontent.com/dotnet/vscode-csharp/main/RuntimeLicenses/license.txt | NO. "only use ... with Visual Studio Code, Visual Studio or Xamarin Studio"; no "share, publish, rent, or lease" |
| vsdbg (.NET Core debugger) | n/a | Proprietary | https://github.com/dotnet/vscode-csharp/blob/main/docs/debugger/Microsoft-.NET-Core-Debugger-licensing-and-Microsoft-Visual-Studio-Code.md | NO: "licensed to work only with IDEs from Microsoft". Use netcoredbg (separate ticket) |
| C# Dev Kit, IntelliCode, XAML tools, RoslynCopilot, VSWebAssemblyBridge | n/a | Proprietary (Dev Kit / IntelliCode not fetched; the last three are runtimeDependencies in vscode-csharp package.json) | https://raw.githubusercontent.com/dotnet/vscode-csharp/main/package.json | NO / do not touch |
| csharp-ls | 0.29.0 | MIT | https://api.nuget.org/v3-flatcontainer/csharp-ls/0.29.0/csharp-ls.nuspec ; https://github.com/razzmatazz/csharp-language-server | Yes |
| OmniSharp-roslyn | 2.0.0 (per CHANGELOG) | MIT | https://github.com/OmniSharp/omnisharp-roslyn | Yes |

### Reading of the licence picture
- Source and NuGet packages for the Roslyn LS are MIT-labelled. There is no EULA on the nuget packages themselves, though the nuspec has `requireLicenseAcceptance=true` (acceptance is the MIT text; `dotnet tool install` does not prompt).
- The proprietary EULA attaches to the C# extension VSIX, not to the NuGet packages. The fact that the same server binaries ship inside that VSIX does not, on the metadata alone, change the NuGet licence, but this is the most likely place for a dispute. UNVERIFIED: no Microsoft statement found that explicitly blesses non-Microsoft IDEs. The README of `roslyn-language-server` and a deprecated third-party wrapper (SofusA/csharp-language-server README) both describe Microsoft officially supporting the tool outside VS Code; this is supportive but not a legal grant.
- Telemetry-related assemblies carry the VS "Microsoft Software License Terms". They were declared dependencies of the old LS package (5.0.0 nuspec: Microsoft.VisualStudio.Telemetry, RemoteControl, Utilities.Internal). Whether they sit inside the current tool nupkg is UNVERIFIED because the tool nuspec lists no dependencies and I did not open the nupkg. If they do, then downloading from nuget.org at runtime (user-side acquisition under Microsoft's published terms) is far safer than shipping them in a Forge installer.

## 4. Custom (non-standard) protocol extensions a client must or may implement

Source: https://raw.githubusercontent.com/dotnet/vscode-csharp/main/src/lsptoolshost/server/roslynProtocol.ts (the client-side definitions; accessed 2026-11-30). Full list of custom methods found there:

Needed for a minimal functional client:
- `solution/open` (client to server notification) and `project/open`: tell the server what to load. The README of `roslyn-language-server` documents an alternative: `--autoLoadProjects` or `autoLoadProjects` in `initializationOptions`. Picks: `dotnet.defaultSolution` from `.vscode/settings.json`, else a single .sln/.slnx at a workspace folder root, else all csproj (cap 500). Open issue dotnet/roslyn#85794 (opened 2026-09-26, still open) discusses a `solutionPath` initializationOption. For Forge, which controls solution selection, sending `solution/open` is simple and deterministic.
- `workspace/projectInitializationComplete` (server to client notification): signal that project load finished. Useful to gate diagnostics/UI; not required.
- `workspace/_roslyn_restore` and `workspace/_roslyn_restorableProjects` (requests) plus the server's "project needs restore" notification (method string not confirmed; `ProjectNeedsRestoreName` exists in the file): the server does not restore automatically. Forge can instead run `dotnet restore` itself, and should, before opening.

Optional / feature-specific:
- `workspace/debugConfiguration`, `workspace/attachDebugger`, `textDocument/runTests`: debug/test integration. Skip.
- `textDocument/_vs_onAutoInsert`: auto-insert behaviour (XML doc comments, braces). Nice-to-have.
- `textDocument/_vs_getProjectContexts`, `workspace/projectContext/_vs_refresh`: multi-targeting project context switcher.
- `workspace/_vs_registerSolutionSnapshot`, `workspace/featureProviders/_vs_refresh`.
- `workspace/buildOnlyDiagnosticIds`: lets the client suppress build-only diagnostics.
- `codeAction/resolveFixAll`: fix-all code actions.
- `workspace/_roslyn_refreshSourceGenerators`: refresh generated source.
- `window/_roslyn_showToast`, `workspace/projectConfigurationTelemetry`: ignorable.
- Source-generated documents and decompiled/metadata sources are served via custom handling in the VS Code client (UNVERIFIED which methods; csharp-ls uses `csharp:/` URIs). Needed for go-to-definition into libraries and generated code.
- Razor: the VS Code extension runs a Razor language-service layer on top (`razor/*`, UNVERIFIED which methods); a client supporting .razor/.cshtml would need to replicate that. Recommend deferring Razor to post-MVP.

Standard LSP surface used: pull diagnostics (`textDocument/diagnostic`, `workspace/diagnostic`), `workspace/configuration`, semantic tokens, inlay hints, etc. The server also stays in step with workspace file events, so Forge must forward `workspace/didChangeWatchedFiles` correctly (relevant to FORGE external-sync requirement).

Protocol stability: no stability promise found. The tool is published as prerelease only and its README states "Command-line options may change in future versions." Pin versions and run contract tests in CI.

Other facts from the server's command line (source: LanguageServerCommandLine.cs): `--stdio`, `--pipe`, `--clientProcessId`, `--logLevel`, `--telemetryLevel all|crash|error|off` (default `all`, so Forge must pass `off`), `--extensionLogDirectory`, `--autoLoadProjects [n]`, `--sourceGeneratorExecutionPreference`, `--daemon`/`--daemonKeepAlive` (README says one shared background process per user and tool version).

## 5. Project loading model and legacy-project support

Source: https://raw.githubusercontent.com/dotnet/roslyn/main/src/Workspaces/MSBuild/Core/MSBuild/BuildHostProcessManager.cs

- The server loads projects with Roslyn's `MSBuildWorkspace`, out of process via **BuildHost** processes (`BuildHost-netcore`, run with the `dotnet` executable, and `BuildHost-net472`). Per project it picks:
  - SDK-style (root or Import `Sdk` attribute, `Sdk` element, or `TargetFramework(s)` property): **NetCore** BuildHost. It finds the best SDK/MSBuild via MSBuildLocator-style discovery and relaunches under that SDK's `dotnet`, with `DOTNET_ROOT` and `DOTNET_HOST_PATH` set (vscode-csharp changelog 11.1.x also mentions forwarding these).
  - Anything else (legacy non-SDK csproj): **NetFramework** host on Windows, **Mono** host on other OSes.
- Fallbacks: Framework host without a usable Visual Studio/Build Tools MSBuild falls back to the NetCore host, with a logged warning (MSBuildLocator on the Framework host only finds VS instances). Mono host without Mono MSBuild falls back to NetCore.
- Which MSBuild: the SDK's MSBuild (via NetCore host) for SDK projects; the **Visual Studio / Build Tools** MSBuild for legacy projects on Windows; Mono's MSBuild on Linux/macOS.

| OS | SDK-style projects (net8+/netstandard, and SDK-style net48) | Legacy non-SDK csproj (.NET Framework) |
|---|---|---|
| Windows | Works (SDK MSBuild) | Works with a VS or VS Build Tools MSBuild installed (host: net472). Build Tools is free but is itself a Microsoft licensed product; Forge must not require it. Without it: falls back to the NetCore host. Whether the .NET SDK's MSBuild loads a non-SDK csproj enough for IntelliSense is UNVERIFIED (likely degraded: missing VS-specific targets, e.g. web application/WCF/WinForms designers). |
| Linux | Works | Mono host if Mono's MSBuild is installed (code path exists in main as of 2026-11-30). Otherwise NetCore host fallback, with degraded results (UNVERIFIED how bad). Whether the BuildHost-net472 binary ships in the Linux/macOS packages: UNVERIFIED |
| macOS | Works | Same as Linux. UNVERIFIED |

Facts on regressions:
- dotnet/roslyn#82931 (opened 2026-03-25, closed after 5.9 shipped to nuget.org 2026-08-17): old-style projects failed in the NetFramework BuildHost against VS 2026 (18.4.2) MSBuild; fixed via PR #83477. Fix reportedly in 5.9 and later; so pin to >= 5.9 (current tool 5.13).
- Mono is a stale platform (Wine-project fixes only per the MissionPlanner discussion, secondary source). Treat Linux/macOS legacy-project IntelliSense as best-effort, and explain it in the UI, as the brief requires.
- csharp-ls claims .NET Framework 4.8 support; mechanism UNVERIFIED; it also runs `dotnet restore` itself when a solution loads unrestored (0.29.0).
- OmniSharp 2.0.0 removed .NET Framework/Mono code (CHANGELOG, dated 2026-09-17 in the file).
- Forge-side mitigation worth testing in a spike: fixed-path MSBuild override, reference-assembly packages (`Microsoft.NETFramework.ReferenceAssemblies`) for net4x on Linux/macOS.

## 6. Razor/cshtml

- Source: dotnet/razor is MIT (https://raw.githubusercontent.com/dotnet/razor/main/LICENSE.txt).
- The Roslyn LS packages have ExternalAccess.Razor* assemblies with MIT metadata. `Microsoft.VisualStudioCode.RazorExtension` (10.0.0-preview.26228.1) is MIT-labelled in nuspec.
- The `roslyn-language-server` README advertises Razor, but the client-side Razor integration (HTML/CSS/JS embedded language servers, `razor/*` protocol) lives in vscode-csharp client code; UNVERIFIED what a bare client gets. csharp-ls 0.29.0 gives Razor hover/definition/references via the SDK source generator and requires .NET SDK 10.0.400+ for generator compatibility (0.27.0 release note). Treat as post-MVP.

## 7. Risks

1. **Licence ambiguity of third-party IDE use**: MIT labels everywhere, but VS-licensed telemetry assemblies and the VSIX EULA surround it. Mitigation: runtime download from nuget.org, `--telemetryLevel off`, written confirmation (GitHub issue/discussion on dotnet/roslyn) and a counsel review.
2. **Prerelease-only, unstable CLI and protocol**: pin versions; contract tests; keep csharp-ls as swap-in via the LSP abstraction.
3. **Telemetry default is `all`**: must pass `off` (and keep a Forge setting). Brief section 18 requires opt-in only.
4. **Legacy .NET Framework projects**: weakest area on Linux/macOS (Mono), and on Windows needs VS/Build Tools MSBuild or degrades. Violates "never claim compatibility silently"; show a status in the UI.
5. **No auto-restore**: Forge must run `dotnet restore` and notify the server (or call `_roslyn_restore`).
6. **Daemon mode / process lifetime**: use `--clientProcessId`; avoid shared daemon unless wanted.
7. **Runtime requirements**: roslyn-language-server needs .NET 10+; csharp-ls 0.29.0 needs .NET 11 SDK. Users on older SDKs need guidance.
8. **Bus factor**: csharp-ls is one maintainer; OmniSharp has dwindling activity.
9. **Packaging pitfalls**: older MS docs and web results reference vs-impl / dotnet-tools feeds. The newest LS packages on those feeds stop at 5.4.0-2.26179.14 for anonymous listing, while vscode-csharp main references 5.15.0-1.26570.2 (from `package.json` defaults, via a summarising fetch; not confirmed against the feed) on `msft_consumption`, which was not anonymously downloadable for the versions I probed. Use the nuget.org tool instead.

## 8. Open questions

1. Does the `roslyn-language-server` RID nupkg contain `Microsoft.VisualStudio.Telemetry`, `RemoteControl`, `Utilities.Internal`? (Needs a package listing; I did not download binaries.)
2. Is there an official Microsoft statement that third-party IDEs may use the tool commercially? Ask on dotnet/roslyn.
3. Is `BuildHost-net472` present for non-Windows RIDs, and what is the real behaviour on Linux/macOS with and without Mono (spike with a real legacy solution)?
4. What does the server do on Windows legacy projects with no VS/Build Tools: how degraded is IntelliSense? (Spike.)
5. Exact method name and shape of the project-needs-restore notification; Razor protocol requirements.
6. Whether `dotnet tool install` from nuget.org should be Forge's job or the user's (offline/enterprise proxies; consider an on-disk mirror setting).
7. Whether `requireLicenseAcceptance=true` obliges Forge to show the MIT text at install time (show it in the first-run dialog to be safe).

## Sources
- https://raw.githubusercontent.com/dotnet/roslyn/main/License.txt
- https://raw.githubusercontent.com/dotnet/vscode-csharp/main/LICENSE.txt
- https://raw.githubusercontent.com/dotnet/vscode-csharp/main/RuntimeLicenses/license.txt
- https://raw.githubusercontent.com/dotnet/vscode-csharp/main/package.json
- https://raw.githubusercontent.com/dotnet/vscode-csharp/main/NuGet.config
- https://raw.githubusercontent.com/dotnet/vscode-csharp/main/src/lsptoolshost/server/roslynProtocol.ts
- https://raw.githubusercontent.com/dotnet/vscode-csharp/main/CHANGELOG.md
- https://github.com/dotnet/vscode-csharp/blob/main/docs/debugger/Microsoft-.NET-Core-Debugger-licensing-and-Microsoft-Visual-Studio-Code.md
- https://www.nuget.org/packages/roslyn-language-server
- https://api.nuget.org/v3-flatcontainer/roslyn-language-server/index.json (and nuspecs)
- https://pkgs.dev.azure.com/azure-public/vside/_packaging/vs-impl/nuget/v3/index.json
- https://pkgs.dev.azure.com/azure-public/vside/_packaging/msft_consumption/nuget/v3/index.json
- https://raw.githubusercontent.com/dotnet/roslyn/main/src/LanguageServer/Microsoft.CodeAnalysis.LanguageServer/LanguageServerCommandLine.cs
- https://raw.githubusercontent.com/dotnet/roslyn/main/src/Workspaces/MSBuild/Core/MSBuild/BuildHostProcessManager.cs
- https://github.com/dotnet/roslyn/issues/85794 and https://github.com/dotnet/roslyn/issues/82931
- https://github.com/razzmatazz/csharp-language-server (README, releases)
- https://github.com/SofusA/csharp-language-server (deprecated wrapper; README)
- https://raw.githubusercontent.com/OmniSharp/omnisharp-roslyn/master/CHANGELOG.md
- https://visualstudio.microsoft.com/license-terms/mt736442/
- https://raw.githubusercontent.com/dotnet/razor/main/LICENSE.txt

---

## Lead verification (2026-11-30, main session)

Checked directly against nuget.org (package file listing only; nothing extracted or executed):

- `roslyn-language-server` 5.13.0-1.26514.10: nuspec `<license type="expression">MIT</license>`, **`<requireLicenseAcceptance>true</requireLicenseAcceptance>`**, built from dotnet/roslyn commit d82b7f7. It is a stub DotnetTool package; binaries live in per-RID packages (win-x64, win-arm64, linux-x64/arm64, linux-musl-x64/arm64, osx-x64, osx-arm64). **CONFIRMED.**
- `roslyn-language-server.win-x64` (63.7 MB, 511 entries) **does bundle** `Microsoft.VisualStudio.Telemetry.dll`, `Microsoft.VisualStudio.RemoteControl.dll`, `Microsoft.VisualStudio.Utilities.Internal.dll`, plus ServiceHub, VS Composition/Threading/Validation, SolutionPersistence, TestPlatform and Razor assemblies.
- `ThirdPartyNotices.rtf` covers **only** Roslyn (MIT). It does not mention the VS-branded assemblies.
- Standalone licence of those assemblies on nuget.org:
  - Microsoft.VisualStudio.Telemetry 18.4.16: no SPDX expression, licenceUrl → visualstudio.com/legal/mt736442 (VS terms)
  - Microsoft.VisualStudio.RemoteControl 16.3.52: same, mt736442
  - Microsoft.VisualStudio.Utilities.Internal 16.3.170: mt736439
  - Microsoft.ServiceHub.Framework 4.11.183: MIT

**Implications**
1. Forge **must not bundle or mirror** the Roslyn server. Acquire it at runtime from nuget.org via `dotnet tool install`, so the user obtains it directly from Microsoft.
2. Because the package requires licence acceptance, Forge must show the licence and record the user's consent before the first download.
3. Always launch with `--telemetryLevel off`. Verify with a network capture during the spike that no telemetry is sent.
4. **Legal review item:** whether an MIT-labelled package containing VS-licensed assemblies is clean for commercial use by third-party-IDE users. Keep csharp-ls (MIT, single repo) as the fallback if counsel objects.
