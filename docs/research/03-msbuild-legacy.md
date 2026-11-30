# FORGE-003: MSBuild / .NET SDK / legacy .NET Framework compatibility

Date: 2026-11-30. Author: research agent. Status: draft for review.

## 0. How to read this document

Evidence grades used throughout:

- **TESTED** = run on the dev machine (Windows 11, .NET SDK 10.0.303/10.0.401/10.0.404, `dotnet` selected 10.0.404, MSBuild 18.9.15 inside the SDK). Commands and outputs are in section 3. Test projects are in `%USERPROFILE%\Documents\ForgeIDE\spikes\msbuild\`.
- **DOCUMENTED** = stated by a primary source (URL given).
- **UNVERIFIED** = inferred or from secondary sources, not tested here. macOS and Linux were NOT available, so every macOS/Linux cell is DOCUMENTED or UNVERIFIED, never TESTED.

Rating key: **S** = Supported, **D** = Degraded (works with caveats or a workaround), **U** = Unsupported.
Cell order is always: Load/design-time evaluate | Restore | Build | Run.

### Important limitation of the Windows tests

The machine is NOT a clean "SDK only" box. `vswhere` reports Visual Studio 18 Community (`C:\Program Files\Microsoft Visual Studio\18\Community`, 18.10.12224.181) and SSMS 22. No Build Tools-only instance exists. Consequences:

1. `dotnet build` never consults Visual Studio, so results for the "SDK only" column are valid for everything that goes through `dotnet`. The only contamination is the machine-wide .NET Framework targeting packs in `C:\Program Files (x86)\Reference Assemblies\Microsoft\Framework\.NETFramework`, which I neutralised by setting the environment variable `TargetFrameworkRootPath` to an empty directory (see 3.2). Note: passing it as `-p:` (global property) is NOT a valid simulation because it also overrides the NuGet package's own root and produces a spurious MSB3644.
2. The "Windows with VS Build Tools" column was tested using VS Community's `MSBuild.exe` as a proxy. It is the same engine and targets as Build Tools but Build Tools has fewer optional components (e.g. whether Web targets are included is UNVERIFIED).

## 1. Compatibility matrix

Columns: **Win-SDK** = Windows, .NET SDK only (no VS, no Build Tools). **Win-BT** = Windows + VS Build Tools (or any VS; tested with VS Community MSBuild). **macOS**, **Linux**.
Notes: "RefAsm" = `Microsoft.NETFramework.ReferenceAssemblies` NuGet package (implicitly added by the SDK for SDK-style projects, see 3.1). "Mono" = Mono runtime, needed on macOS/Linux to run .NET Framework binaries (status in section 5).

| Project type | Win-SDK (L / R / B / Run) | Win-BT | macOS | Linux |
|---|---|---|---|---|
| SDK-style modern net8/9/10 console, ASP.NET Core, class lib | S/S/S/S (TESTED console net10: `dotnet run` ok) | S/S/S/S | S/S/S/S (DOCUMENTED, standard SDK) | S/S/S/S (DOCUMENTED) |
| SDK-style targeting net48 (class lib, console) | S/S/S/S (TESTED lib build; RefAsm auto-restored from nuget.org, needs network or populated cache; console run is Windows-only anyway) | S/S/S/S | L:S R:S B:D (builds via RefAsm, no Mono needed, DOCUMENTED [3][4]) Run:D (needs Mono, see 5; no `dotnet run` for net48 on non-Windows, UNVERIFIED) | same as macOS |
| Legacy non-SDK csproj net4x class lib / console | L:S R:S(no-op) B:D(see note A) Run:S (TESTED build net472 lib OK with installed targeting packs; with targeting packs hidden: MSB3644) | S/S/S/S (TESTED build via VS MSBuild) | L:S R:S B:D(note A) Run:D(Mono) | same as macOS |
| Legacy with packages.config | L:S R:**U** (`dotnet restore` does nothing, TESTED) B:U until restored; D with workaround (note B) Run:S after restore | L:S R:D (`msbuild -restore -p:RestorePackagesConfig=true -p:SolutionDir=...` TESTED OK) B:S Run:S | R:D via nuget.exe under Mono (UNVERIFIED; nuget.exe Mono support is not guaranteed) or convert to PackageReference B:D | same as macOS |
| Legacy non-SDK with `PackageReference` | L:S R:S B:**U** (TESTED: restore succeeds but compile-time `lib/` assemblies are NOT resolved; only package `build/` targets are imported, so CS0103/CS0246) | S/S/S/S (TESTED with VS MSBuild) | B:U (same cause, UNVERIFIED but follows from the missing `Microsoft.NuGet.targets`, see 3.5) | same as macOS |
| WinForms: SDK-style net48 | S/S/S/S (TESTED build, with and without installed targeting packs; `dotnet run` launched exe) | S/S/S/S | L:S R:S B:D (UNVERIFIED: net48 is not `-windows`, so NETSDK1100 should not apply, but WinForms designer-generated resources not tested) Run:D(Mono; Mono WinForms is incomplete, UNVERIFIED) | same |
| WinForms: SDK-style `net8.0-windows` | S/S/S/S (TESTED WPF net8 analogue builds) | S/S/S/S | L:S R:D B:D (needs `EnableWindowsTargeting=true`, DOCUMENTED [5]) Run:**U** (Windows-only UI stack) | same as macOS |
| WPF: SDK-style net48 and net8.0-windows | S/S/S/S (TESTED both build; XAML compile uses `Microsoft.WinFX.targets` inside the SDK) | S/S/S/S | net48: B:D (UNVERIFIED), net8-windows: B:D with EnableWindowsTargeting; Run:**U** | same |
| WinForms/WPF legacy non-SDK (net4x) | L:S R:S B:D (WinForms: likely S as plain Compile + resx; WPF: needs `Microsoft.WinFX.targets` from the .NET Framework dir or VS; UNVERIFIED, not tested) Run:S | S/S/S/S | B:**U/D** UNVERIFIED (WPF/XAML `PresentationBuildTasks` is a .NET Framework tool, not in the Linux/macOS SDK) Run:U (WPF), D (WinForms under Mono, incomplete) | same |
| ASP.NET (System.Web) Web Application project (`Microsoft.WebApplication.targets`) | L:**U** (TESTED: MSB4019, file not in SDK; present only under VS at `MSBuild\Microsoft\VisualStudio\v18.0\WebApplications`) R:S/D B:**U** Run:U | L:S R:D(packages.config) B:S if "web build tools" component installed (UNVERIFIED which Build Tools workload ships these targets) Run:D (needs IIS Express or IIS; IIS Express is a separate download, UNVERIFIED licence) | **U** / **U** / **U** / **U** for build via dotnet; Mono xsp/`mod_mono` run is unmaintained (UNVERIFIED) | same as macOS |
| ASP.NET SDK-style net48 web (rare, `Microsoft.NET.Sdk.Web` is not net48-capable) | n/a: not applicable; classic System.Web needs the legacy web targets above | | | |
| WCF: client in SDK-style or legacy lib | S/S/S/S (it is a framework reference, same as class lib) | S | D (build via RefAsm; run under Mono, WCF coverage in Mono partial, UNVERIFIED) | same |
| WCF: service / host (`.svc`, IIS-hosted) | as web app row | S/D/S/D | U | U |
| WCF: `dotnet-svcutil` / Connected Services codegen | S (UNVERIFIED not tested) | S | D (UNVERIFIED) | D |
| VB.NET `.vbproj` legacy | S/S/S/S (TESTED: legacy vbproj class lib net472 builds with `dotnet build`) | S | B:D Run:D(Mono) (UNVERIFIED; the VB targets ship in the SDK so build is likely S) | same |
| VB.NET SDK-style | S (same engine as C#, UNVERIFIED not tested) | S | S build, Run per target | same |
| `.sln` parsing | S (TESTED `dotnet build` on `.sln`; Forge should still parse itself) | S | S | S |
| `.slnx` parsing | S (TESTED SDK 10.0.404: `dotnet sln a.slnx list` and `dotnet build a.slnx` both OK) | S (VS 17.12+; MSBuild docs [10]) | S (CLI since SDK 9.0.200 [6]) | S |
| Shared projects `.shproj` / `.projitems` | L:D R:S B:D (TESTED: an SDK-style app that imports `Shared.projitems` builds; `dotnet build Shared.shproj` ALONE fails because `Microsoft.CodeSharing.*.targets` are VS components) Run:S | S | D (same: consume projitems, never build the shproj itself) | D |
| Mixed solution with C++ `.vcxproj` | L:S(parse by Forge) R:D (NU1503 warning, skipped) B:**U** (TESTED: `MSB4278 ... $(VCTargetsPath)\Microsoft.Cpp.Default.props ... may fail to build in the dotnet CLI`; `dotnet sln add` also throws an unhandled exception) Run:U | L:S R:S B:D (only if "Desktop development with C++" workload is installed; VS Community proxy without C++ workload failed with MSB4019 `Microsoft.Cpp.Default.props` not found, TESTED) | **U** (MSVC toolchain is Windows-only) | **U** |
| Other unsupported types (`.sqlproj`, `.wixproj`, `.vdproj`, `.dtproj`, SSDT, `.wapproj` UWP packaging, Azure Functions legacy) | U (UNVERIFIED not tested; all depend on VS-supplied targets) | D to S depending on workload | U | U |

Notes:

- **A (legacy non-SDK build on dotnet CLI):** `dotnet build` can build a non-SDK csproj that imports `Microsoft.CSharp.targets` (TESTED, section 3). It needs .NET Framework reference assemblies from either the machine-wide targeting pack/Developer Pack, or the RefAsm package added as a `PackageReference` (TESTED, 3.3). Without either: `MSB3644` (TESTED). The .NET Core build of MSBuild cannot run some tasks: `ResolveComReference` fails with `MSB4803` [7], `AxImp`/`GenerateResource` features that use `BinaryFormatter`, `RegisterAssembly`/COM interop, `LC.exe` licensing, ClickOnce, etc. (the first is DOCUMENTED; the rest UNVERIFIED). Any project using COM references or `.NET Framework`-only tasks becomes Unsupported with `dotnet build` and needs `MSBuild.exe` (Windows only).
- **B (packages.config):** `dotnet restore` and `dotnet msbuild -t:restore -p:RestorePackagesConfig=true` both print "Nothing to do. None of the projects specify packages to restore." for a packages.config project (TESTED). Workarounds: (1) `nuget.exe restore` (Windows native; Mono on macOS/Linux UNVERIFIED), (2) VS/Build Tools `MSBuild.exe -restore -p:RestorePackagesConfig=true -p:SolutionDir=<dir>` (TESTED OK; without `SolutionDir` it fails: `NuGet.targets(201,5): error : No solution found. Restore against a solution or pass in /p:SolutionDir`), (3) migrate to PackageReference (but see the legacy PackageReference row: that only works with VS MSBuild). Forge must NOT silently download and run `nuget.exe`; I tried to fetch it during this spike and the tool sandbox correctly refused. It is therefore UNTESTED here. NuGet.exe is Apache-2.0 per the NuGet.Client repo (UNVERIFIED, not read in this spike).
- Forge does not need to avoid showing these projects. Load/design-time evaluation (`dotnet msbuild -getProperty/-getItem`) works for legacy csproj on the SDK (TESTED) as long as imports resolve; it fails with `MSB4019` for web/VS-only imports, which Forge should surface as "this project needs Visual Studio components".

## 2. Per-OS summary of what is Unsupported (explicit statements)

**Windows, SDK only (no VS/Build Tools):**
- Unsupported: System.Web Web Application projects (missing `Microsoft.WebApplication.targets`); legacy non-SDK projects using PackageReference (compile references not resolved); packages.config restore (no `nuget.exe`); C++/vcxproj, `.shproj` as a build target, SSDT/WiX/setup projects; any COM-reference project (`MSB4803`); ClickOnce.
- Degraded: legacy non-SDK csproj needs targeting packs (a Developer Pack, or RefAsm injected by Forge via `Directory.Build.props`/`-p`); IIS-hosted WCF/web running.

**Windows + Build Tools (or any VS):** nearly everything builds via `MSBuild.exe`; C++ only with the C++ workload; web targets depend on the "web development build tools" component (UNVERIFIED). Licence caveat in 4.

**macOS and Linux:**
- Unsupported: WinForms/WPF (net8.0-windows) running; WPF/WinForms/ASP.NET System.Web/WCF-host/IIS projects building or running natively; vcxproj/C++; COM interop; SSDT/WiX/setup projects; legacy PackageReference-in-non-SDK projects; `.shproj` alone.
- Degraded: net4x projects can usually be BUILT via `dotnet build` with the reference assemblies package (no Mono needed, DOCUMENTED [3]), but RUNNING and DEBUGGING need Mono (status in 5), and `netcoredbg` targets .NET Core, not Mono/.NET Framework (DOCUMENTED project description [11]; Mono has its own soft debugger [12]); so .NET Framework debugging on macOS/Linux is Unsupported by Forge's DAP plan unless a Mono debug adapter is added (open question).
- Windows-targeted `net8.0-windows` projects need `EnableWindowsTargeting=true` to be built, otherwise `NETSDK1100: To build a project targeting Windows on this operating system, set the EnableWindowsTargeting property to true.` [5].

## 3. Hands-on results (Windows 11, all TESTED)

Environment: `dotnet --list-sdks` = 10.0.303, 10.0.401, 10.0.404. Runtimes: NETCore.App 8.0.31, 10.0.11/12/15; WindowsDesktop.App same versions. `msbuild`, `mono`, `nuget` not on PATH. `vswhere` exists at `C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe` and reports VS 18 Community 18.10 and SSMS 22 (the SSMS instance is a Visual Studio Shell product and not a build instance).

### 3.1 SDK-style net48 class lib (`spikes\msbuild\sdk-net48-lib`)
```
dotnet restore ; dotnet build
-> Restored ... ; sdk-net48-lib -> ...\bin\Debug\net48\sdk-net48-lib.dll ; Build succeeded. 0 Warning(s) 0 Error(s)
```
The first restore created `~\.nuget\packages\microsoft.netframework.referenceassemblies` and `...net48` at 22:03 (i.e. restore downloaded them), and `obj\project.assets.json` lists `Microsoft.NETFramework.ReferenceAssemblies/1.0.3`. So the SDK implicitly uses the package; this is why SDK-style net48 works without VS or Developer Pack. Network (or a pre-populated NuGet cache) is required for the first restore.

### 3.2 Hiding machine targeting packs
- Wrong simulation: `dotnet build -p:TargetFrameworkRootPath=<empty dir>` -> `error MSB3644: The reference assemblies for .NETFramework,Version=v4.8 were not found. To resolve this, install the Developer Pack (SDK/Targeting Pack) ...` (global property overrides the package's own setting; not representative).
- Correct simulation: environment variable `TargetFrameworkRootPath=<empty dir>`, then `dotnet build` -> Build succeeded for the SDK-style net48 lib, and for the SDK-style WinForms net48 project (RefAsm package used).

### 3.3 Hand-written legacy non-SDK csproj net472 class lib (`legacy-net472-lib`)
- `dotnet build` (targeting packs present): `Nothing to do. None of the projects specified contain packages to restore.` then `legacy -> ...\bin\Debug\X.dll  Build succeeded.`
- Same with `TargetFrameworkRootPath` env pointing to an empty dir: `Microsoft.Common.CurrentVersion.targets(1259,5): error MSB3644: The reference assemblies for .NETFramework,Version=v4.7.2 were not found. ...`
- Legacy + `PackageReference` to `Microsoft.NETFramework.ReferenceAssemblies 1.0.3` (`legacy-pkgref-refasm`): `dotnet restore` succeeds; with targeting packs hidden the MSB3644 disappears (the RefAsm package's `build\*.targets` is imported via `obj\legacy.csproj.nuget.g.targets`). So injecting RefAsm into legacy projects is a viable workaround for the missing Developer Pack (Forge would do it via an overlay `Directory.Build.props` or `-p:`/response file; not yet tested as an overlay).
- Same project also references `Newtonsoft.Json 13.0.3` via PackageReference: `dotnet build` -> `error CS0103: The name 'Newtonsoft' does not exist in the current context`. The assets file contains only the RefAsm target for `.NETFramework,Version=v4.7.2`; non-`build/` assets are not resolved. Cause: the SDK does not ship `Microsoft.NuGet.targets` (only `Current\SolutionFile\ImportAfter\Microsoft.NuGet.ImportAfter.targets` found by search), whereas VS ships `MSBuild\Microsoft\NuGet\18.0\Microsoft.NuGet.targets`. Using VS's MSBuild.exe: `MSBuild.exe -restore` -> `legacy -> ...\bin\Debug\X.dll` (success).

### 3.4 packages.config (`legacy-pkgconfig`)
- `dotnet restore` -> `Nothing to do. None of the projects specified contain packages to restore.`
- `dotnet build` -> `warning MSB3245: Could not resolve this reference. Could not locate the assembly "Newtonsoft.Json, Version=13.0.0.0 ..."` and `error CS0103: The name 'Newtonsoft' does not exist in the current context`.
- `dotnet msbuild -t:restore -p:RestorePackagesConfig=true` -> same "Nothing to do"; no `packages\` folder created.
- VS `MSBuild.exe -restore -p:RestorePackagesConfig=true -nologo -v:m` -> `error : No solution found. Restore against a solution or pass in /p:SolutionDir`.
- VS `MSBuild.exe -restore -p:RestorePackagesConfig=true -p:SolutionDir=<projdir>\` -> `Restoring NuGet package Newtonsoft.Json.13.0.3. Added package ... legacy -> ...\bin\Debug\X.dll`; `packages\Newtonsoft.Json.13.0.3` exists.
- `nuget.exe restore`: NOT tested (download+execute of an unverified binary was blocked by the sandbox).

### 3.5 WinForms / WPF
- SDK-style `net48` + `UseWindowsForms`: `Build succeeded.` (also with targeting packs hidden). `dotnet run` started the exe.
- SDK-style `net48` + `UseWPF` + App.xaml: `Build succeeded.`
- SDK-style `net8.0-windows` + `UseWPF`: `Build succeeded.` on Windows (no workload needed). `Microsoft.WinFX.targets` is in `sdk\10.0.404\Sdks\Microsoft.NET.Sdk.WindowsDesktop\targets`.
- Legacy non-SDK WinForms/WPF: not tested.

### 3.6 Web Application targets (`legacy-web`)
Added `<Import Project="$(VSToolsPath)\WebApplications\Microsoft.WebApplication.targets" />` (the standard line). `dotnet build` -> `error MSB4019: The imported project "C:\WebApplications\Microsoft.WebApplication.targets" was not found ... evaluated to "\WebApplications\Microsoft.WebApplication.targets"`. Note `VSToolsPath` is undefined under dotnet CLI. A search of the SDK for `Microsoft.WebApplication.targets` finds nothing. The file does exist in VS: `...\18\Community\MSBuild\Microsoft\VisualStudio\v18.0\WebApplications\`. (Build with VS MSBuild not run for this project.)

### 3.7 VB.NET legacy (`legacy-vb`)
Hand-written vbproj importing `Microsoft.VisualBasic.targets`: `dotnet build` -> `Build succeeded.`

### 3.8 .slnx (`slnx\a.slnx`)
`dotnet sln a.slnx list` -> lists `..\sdk-net48-lib\sdk-net48-lib.csproj`. `dotnet build a.slnx` -> `Build succeeded.`

### 3.9 Mixed solution with vcxproj (`mixed`)
- `dotnet sln m.sln add native.vcxproj` -> `Unhandled exception: The imported file "$(VCTargetsPath)\Microsoft.Cpp.Default.props" does not exist and appears to be part of a Visual Studio component. This file may require MSBuild.exe in order to be imported successfully, and so may fail to build in the dotnet CLI.` (an uncaught crash, not a clean error; Forge must not call `dotnet sln add` for C++ projects)
- `dotnet build m2.sln` (hand-written sln with csproj + vcxproj) -> `warning NU1503: Skipping restore for project ...native.vcxproj` then `error MSB4278: The imported file "$(VCTargetsPath)\Microsoft.Cpp.Default.props" does not exist ...`; the csproj in the same solution builds first. Build FAILED overall.
- VS Community MSBuild on same sln (no C++ workload on this machine): csproj builds; vcxproj: `error MSB4019 ... ...\MSBuild\Microsoft\VC\v180\Microsoft.Cpp.Default.props was not found`.

### 3.10 Shared projects (`shared`)
- SDK-style app with `<Import Project="..\Shared\Shared.projitems" Label="Shared" />`: `Build succeeded.` (0 errors).
- `dotnet build Shared.shproj` (imports `Microsoft.CodeSharing.*` from `$(MSBuildExtensionsPath32)\Microsoft\VisualStudio\v$(VisualStudioVersion)\CodeSharing`): 1 error (import of VS component not found; full text not captured, UNVERIFIED wording).

### 3.11 Structured output (see 6)
- `dotnet build -bl:..\out.binlog` produced a 366,273-byte binlog.
- `dotnet build "-flp:logfile=..\err.log;errorsonly;verbosity=quiet"` produced a file containing exactly one line per error: `C:\...\C.cs(1,53): error CS0029: Cannot implicitly convert type 'int' to 'string' [C:\...\sdk-net48-lib.csproj]`.
- `dotnet msbuild -getProperty:TargetFramework,OutputType -getItem:Compile` printed JSON (Properties, Items with Identity/FullPath/etc.) for both SDK-style net48 and legacy csproj. Works as a design-time evaluation channel.

## 4. Licensing: "Build Tools for Visual Studio"

**Conclusion: Forge must NOT list Build Tools as a recommended or required prerequisite for users who have no Visual Studio licence, except in narrow cases. It may mention it as an optional tool "for users already licensed for Visual Studio", with the licence caveat shown.**

Evidence (the actual licence page `https://visualstudio.microsoft.com/license-terms/vs2022-ga-diagnosticbuildtools/` is a JavaScript-rendered page whose body I could not retrieve; only its title "License Terms | Microsoft Diagnostic Build Tools for Visual Studio 2022", date 2024-03-04 was returned. The licence text itself is therefore NOT quoted from the primary page; the quotes below come from Microsoft's licensing guidance page, fetched through a summarising tool, so wording should be re-verified by a human reading the page directly):

1. Microsoft Visual Studio licensing guidance (https://www.microsoft.com/licensing/guidance/Visual-Studio, redirected from https://aka.ms/vslicensing), section "Visual Studio Build Tools":
   - "Visual Studio Build Tools are licensed as a supplement to the user's Visual Studio license." (as returned by fetch)
   - A Visual Studio-licensed user, "and others in the organization", may use Build Tools on build devices to build projects created with Visual Studio. Example in the doc: a build engineer without a subscription "may install and use" Build Tools for a component built with VS; but "may not use the Build Tools to build the C++ library because it was not developed by using Visual Studio."
   - Unlicensed users may use Build Tools only to compile open-source C++ dependencies under OSI-approved licences; "The user cannot develop and test the Open Source Dependencies themselves."
   - "may not be installed and used on shared servers"; "may be installed and used on dedicated servers" if hosting provider is not a Listed Provider.
2. Microsoft C++ team blog, 2022 (https://devblogs.microsoft.com/cppblog/updates-to-visual-studio-build-tools-license-for-c-and-cpp-open-source-projects/): Build Tools "can now be used for compiling open-source C++ dependencies from source without requiring a Visual Studio license" and "a Visual Studio license will still be required" for proprietary C++ development with VS. In a comment the author said developers eligible for Community can use Build Tools under it.
3. Microsoft Q&A, accepted answer by Microsoft staff, 2022-03-03 (https://learn.microsoft.com/en-us/answers/a/757679): "Use of the Build Tools require a valid Visual Studio license. If you can use the Visual Studio Community for free, you can also use the Build Tools with a valid free licence." (older than item 1, user comments there are not authoritative).
4. Rust internals thread quoting the old terms: "You may install and use any number of copies of the software to use solely with Visual Studio Community, Professional, and Visual Studio Enterprise, to develop and test your applications." (https://internals.rust-lang.org/t/visual-studio-build-tools-licensing/17097).

Interpretation (not legal advice, needs legal review): building a .NET Framework app that was not "developed by using Visual Studio" by someone with no VS licence is not covered. Free-tier eligibility (Community) is the only no-cost path, and Community has its own organisation-size/revenue limits (DOCUMENTED elsewhere, not re-verified here). This directly conflicts with brief section 16 ("usable commercially ... without requiring paid Microsoft IDE licences"). Recommended policy: Forge's primary path is `dotnet` CLI + RefAsm; Build Tools appears only as "optional, if your organisation already licenses Visual Studio". Open question for legal.

Related licences found:
- vswhere: MIT, "designed to be a redistributable, single-file executable" (https://github.com/microsoft/vswhere). Present at `%ProgramFiles(x86)%\Microsoft Visual Studio\Installer\vswhere.exe` after VS 15.2+ installs (TESTED present here; the README does not guarantee the location).
- Microsoft.VisualStudio.SolutionPersistence: MIT (https://github.com/microsoft/vs-solutionpersistence); package of same name on NuGet.
- MSBuildStructuredLog / MSBuild.StructuredLogger: MIT (https://github.com/KirillOsenkov/MSBuildStructuredLog).
- MSBuildLocator: MIT as I recall; the fetched page did not show the licence text, so UNVERIFIED (https://github.com/microsoft/MSBuildLocator).
- Mono: README names no licence type; points to LICENSE and PATENTS.TXT (https://github.com/mono/mono). The runtime is historically MIT/LGPL mix, UNVERIFIED.
- Targeting-pack reference assemblies (`Microsoft.NETFramework.ReferenceAssemblies*` NuGet packages): licence not read in this spike; UNVERIFIED (check nuget.org page for licence before Forge auto-downloads/ships them).

## 5. Mono status (2025 to 2026)

- Mono's README says "the last major release of the Mono Project was in July 2019, with minor patch releases since that time" and "The last patch release was February 2024"; WineHQ "will be taking over as the stewards of the Mono Project upstream"; "Binaries will remain available for up to four years"; Microsoft recommends migrating to .NET (https://github.com/mono/mono).
- WineHQ officially took over hosting in September 2024 (https://winehq.org/news/2024091701; also https://betanews.com/2024/08/27/mono-project-stewardship-transition-winehq).
- Debian packages still track Mono: 6.12.0.199 (accepted 2025-08-10), 6.14.1+ds2-2 accepted into unstable 2026-02-20, in testing 2026-02-24 (https://tracker.debian.org/pkg/src:mono). So Mono is maintained at low velocity; "best effort" is the honest label. I did not verify the status of the official mono-project.com apt/brew packages.
- Forge position: Mono is an optional third-party prerequisite for running/debugging .NET Framework apps on macOS/Linux; never bundled; its current packaging on each OS must be checked at implementation time. UNVERIFIED: whether current macOS (Apple Silicon) Mono installers work on macOS 15/26.

## 6. Detection approach

Recommended for a Rust host (no .NET code in the host):

1. **SDKs/runtimes:** run `dotnet --list-sdks` and `dotnet --list-runtimes` (TESTED output format: `10.0.404 [C:\Program Files\dotnet\sdk]`, `Microsoft.NETCore.App 10.0.15 [path]`); `dotnet --info` for RID and base path. Locate `dotnet` via `DOTNET_ROOT`, then PATH, then default install dirs (`C:\Program Files\dotnet`, `/usr/share/dotnet`, `/usr/lib/dotnet`, `/usr/local/share/dotnet`; defaults UNVERIFIED), consistent with MSBuildLocator's documented order (DOTNET_ROOT, DOTNET_HOST_PATH, PATH) [8]. Respect `global.json` by running `dotnet --version` in the workspace dir; warn if it requests an SDK that is not installed (`rollForward`).
2. **MSBuild instances:** Primary = the SDK's own MSBuild via `dotnet msbuild` (TESTED: MSBuild 18.9.15 for SDK 10.0.404). Secondary (Windows only, optional) = `vswhere.exe -all -prerelease -products * -format json` (TESTED: returns installation path, version, productId; filter `-requires Microsoft.Component.MSBuild`; Build Tools instances have productId `Microsoft.VisualStudio.Product.BuildTools`, UNVERIFIED). Then `<installationPath>\MSBuild\Current\Bin\MSBuild.exe`. Also check `C:\Windows\Microsoft.NET\Framework64\v4.0.30319\MSBuild.exe` exists (TESTED here: it exists but is the old 4.x MSBuild without Roslyn/VS targets; do not rely on it, UNVERIFIED for builds).
3. **Do not embed MSBuildLocator** (it is a .NET API [8]); Forge launches the CLI. If Forge later ships a .NET helper (Roslyn host), the helper can use MSBuildLocator/`Microsoft.Build.Locator`.
4. **Targeting packs:** detect `C:\Program Files (x86)\Reference Assemblies\Microsoft\Framework\.NETFramework\v4.x` (TESTED exists here) and, on non-Windows, the NuGet cache `~/.nuget/packages/microsoft.netframework.referenceassemblies*`.
5. **Mono:** `mono --version` / `which mono` on macOS/Linux; absent -> mark run/debug of net4x as Unavailable with explanatory message.
6. **Project capability probe:** evaluate each project with `dotnet msbuild <proj> -getProperty:TargetFramework,TargetFrameworks,TargetFrameworkVersion,OutputType,UsingMicrosoftNETSdk,ProjectTypeGuids -getItem:Compile` (JSON; TESTED). Classify: SDK-style = `UsingMicrosoftNETSdk=true`; legacy = otherwise; packages.config = file exists next to the project; web = `ProjectTypeGuids` contains `{349C5851-65DF-11DA-9384-00065B846F21}` (well-known GUID, UNVERIFIED) or an import of `Microsoft.WebApplication.targets`. Evaluation failures `MSB4019`/`MSB4278` map to "requires Visual Studio components" rather than a generic error.
7. **.slnx/.sln:** parse in Rust (see 7) and use the SDK for build.

## 7. .slnx status

- `.slnx` is the XML solution format; `dotnet` CLI support began with .NET SDK 9.0.200: "Starting in .NET SDK 9.0.200, the `dotnet` CLI supports building and interacting with these files"; includes `dotnet build`, `dotnet sln add/list/remove`, and `dotnet sln migrate` (https://devblogs.microsoft.com/dotnet/introducing-slnx-support-dotnet-cli/, 2025-03-13). TESTED on 10.0.404: `dotnet sln a.slnx list` and `dotnet build a.slnx` work.
- MSBuild docs: "In Visual Studio 17.12 and later, the `.slnx` solution file format is supported, as well as the `.sln` format. Both ... can be present ... if both are present, you must explicitly specify one" (https://learn.microsoft.com/en-us/visualstudio/msbuild/msbuild-command-line-reference).
- Parser library: **Microsoft.VisualStudio.SolutionPersistence**, MIT, serializers and object model for `.sln` and `.slnx` (https://github.com/microsoft/vs-solutionpersistence). It is .NET-only, so a Rust host cannot use it directly. Recommendation: write a small Rust parser: `.slnx` is plain XML (`<Solution><Project Path="..."/></Solution>`, TESTED minimal form is accepted), `.sln` is a line-based text format. Use SolutionPersistence only as a reference/test oracle (or in a .NET helper, if one exists). Gaps: I did not check the full .slnx schema (folders, configurations, platforms, build dependencies); UNVERIFIED.

## 8. Structured build errors

Options compared:

| Option | What it is | Rust-parseable? | Notes |
|---|---|---|---|
| `-bl` binary log | gzip stream of serialized BuildEventArgs; replay via `BinaryLogReplayEventSource` | Poor: "The page does not document the format for non-.NET readers"; the format is not self-describing; reference = `BuildEventArgsReader.cs` (https://github.com/dotnet/msbuild/blob/main/documentation/wiki/Binary-Log.md). Format versioning: byte 0-3 version, since v18 minimum reader version. | Excellent for diagnostics and for opening in StructuredLogViewer (MIT; Windows viewer needs VS 2022 + .NET 4.7.2; macOS Avalonia viewer via DMG/brew; Linux build from source [9]). Use as an attachment, not as the primary parser input. |
| `-flp:logfile=x;errorsonly;verbosity=quiet` / `-clp:ErrorsOnly;ForceNoAlign;NoSummary` | MSBuild canonical text diagnostics: `file(line,col): error CODE: message [project]` | Yes: stable canonical format (tested output above); regexp or the documented canonical error format. Docs [10] describe loggers; `-tl` terminal logger output "Don't parse the output" per the MSBuild docs. | Recommended primary channel. Always pass `-tl:off -nologo` and `-p:GenerateFullPaths=true`. Multi-line messages and non-canonical tool output can be lost. |
| Custom logger (`-logger:`) writing JSON lines | Small .NET logger assembly shipped with Forge | Best structure (code, file, line, col, project, target framework, severity) | Needs a compiled .NET assembly loadable by both Core and Framework MSBuild, i.e. multi-targeted `netstandard2.0`/`net472`+`net8.0`; extra build artefact to maintain. Recommend as phase 2. |
| `-getItem/-getProperty/-getTargetResult` | JSON output for evaluation (TESTED) | Yes | Use for project loading, not for build diagnostics. |

**Recommendation:** (1) always run builds with `-bl:<tmp>.binlog` AND `-flp1:logfile=<tmp>.err;errorsonly;verbosity=quiet -flp2:logfile=<tmp>.wrn;warningsonly;verbosity=quiet -noconlog`/`-tl:off`, and parse the two canonical text files in Rust to populate the Problems panel; stream console output (with `-clp:ForceNoAlign;ForceConsoleColor`) into the Output panel; (2) keep the binlog so a user can open it in the free MSBuild Structured Log Viewer; (3) evaluate a tiny JSON-lines custom logger later. MSBuild.StructuredLogger (MIT) is a .NET library; do not make it a Forge runtime dependency, and its licence is acceptable (MIT) if later used in a helper. Also needs checking: how errors from legacy `MSBuild.exe` (Win-BT) differ (same canonical format expected, UNVERIFIED).

## 9. Risks

1. Build Tools licence prevents recommending it to unlicensed users (section 4); legal review needed.
2. "Windows SDK-only" cannot build System.Web Web Applications, legacy projects with PackageReference, or COM-reference/C++/setup projects at all; a large proportion of real-world legacy codebases will be affected. Forge must show the reason, not a generic failure.
3. packages.config restore has no SDK-only solution; `nuget.exe` licence/redistribution not verified and was not executed here; also nuget.exe-on-Mono is UNVERIFIED.
4. Mono is in maintenance mode under WineHQ ("binaries available up to four years", from 2024); running/debugging net4x on macOS/Linux depends on it. No DAP adapter for Mono was evaluated (netcoredbg targets .NET Core [11]).
5. RefAsm packages require network or a seeded cache; they are fetched from nuget.org on first restore. Offline/air-gapped corporate machines need a documented mirror. Behaviour under restricted feeds untested.
6. `dotnet sln add` crashes with an unhandled exception on vcxproj (TESTED); Forge must edit solution files itself.
7. The test machine had VS installed; "clean machine" confirmation (no VS, no targeting packs) is simulated only, and should be repeated on a clean VM/CI image.
8. Several Windows rows (legacy WinForms/WPF, WCF, SSDT/WiX) were not tested; macOS/Linux rows were not tested at all.
9. ASP.NET Core / SDK 10 CLI behaviours (e.g. `dotnet run` file-based apps, Terminal Logger default) may change output formats between SDKs; pin parsing tests per SDK version.

## 10. Open questions

1. Legal: can Forge document Build Tools as "optional if your organisation licenses VS"? What does the real licence text (not the summary) of vs2022-ga-diagnosticbuildtools / the VS 2026 (version 18) Build Tools licence say about .NET Framework builds by unlicensed users?
2. Does the Build Tools SKU contain `Microsoft.WebApplication.targets` (web development build tools component), `Microsoft.NuGet.targets` and WinFX targets? Needs a Build Tools install in a VM to verify.
3. Is nuget.exe redistributable by Forge (bundled or downloaded on demand)? Does it run under Mono for packages.config restore?
4. Can an overlay (`Directory.Build.props` injected by Forge via `-p:CustomBeforeMicrosoftCommonProps=<file>` or similar) add RefAsm to legacy projects without editing user files? (Brief says never require users to convert or restructure.)
5. Which .NET Framework debugging story on macOS/Linux (Mono soft debugger adapter vs Unsupported)?
6. Does `dotnet build` of legacy WPF/WinForms non-SDK projects work on Linux/macOS (XAML PresentationBuildTasks, resx)? Needs a Linux/macOS test.
7. Does a Rust-side `.slnx` parser cover all of the schema (solution folders, build configurations, nested folders)?
8. Should a JSON-lines MSBuild logger ship with Forge (needs .NET helper build and its own licence/SBOM entry)?

## 11. Sources

[1] Visual Studio licensing guidance (Build Tools section): https://www.microsoft.com/licensing/guidance/Visual-Studio (via https://aka.ms/vslicensing)
[2] Build Tools licence page (body not retrievable): https://visualstudio.microsoft.com/license-terms/vs2022-ga-diagnosticbuildtools/ ; C++ blog: https://devblogs.microsoft.com/cppblog/updates-to-visual-studio-build-tools-license-for-c-and-cpp-open-source-projects/ ; Q&A: https://learn.microsoft.com/en-us/answers/a/757679
[3] Reference assemblies guide: https://learn.microsoft.com/dotnet/framework/migration-guide/reference-assemblies
[4] Andrew Lock, building .NET Framework libraries on Linux without Mono: https://andrewlock.net/using-reference-assemblies-to-build-net-framework-libararies-on-linux-without-mono
[5] NETSDK1100 / EnableWindowsTargeting: https://learn.microsoft.com/en-us/dotnet/core/tools/sdk-errors/netsdk1100
[6] .slnx in dotnet CLI: https://devblogs.microsoft.com/dotnet/introducing-slnx-support-dotnet-cli/
[7] MSB4803 / ResolveComReference on .NET Core MSBuild: https://learn.microsoft.com/en-us/visualstudio/msbuild/resolvecomreference-task (discussion in https://github.com/dotnet/msbuild/issues/4332)
[8] MSBuildLocator: https://github.com/microsoft/MSBuildLocator ; vswhere: https://github.com/microsoft/vswhere
[9] MSBuild Structured Log Viewer: https://github.com/KirillOsenkov/MSBuildStructuredLog ; Binary log doc: https://github.com/dotnet/msbuild/blob/main/documentation/wiki/Binary-Log.md
[10] MSBuild command-line reference: https://learn.microsoft.com/en-us/visualstudio/msbuild/msbuild-command-line-reference
[11] netcoredbg: https://github.com/Samsung/netcoredbg
[12] Mono soft debugger: https://www.mono-project.com/docs/debug+profile/debug/debugger
[13] Mono / WineHQ: https://github.com/mono/mono ; https://winehq.org/news/2024091701 ; https://tracker.debian.org/pkg/src:mono
[14] SolutionPersistence: https://github.com/microsoft/vs-solutionpersistence
