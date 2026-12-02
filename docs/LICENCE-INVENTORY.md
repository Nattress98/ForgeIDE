# Forge IDE — Dependency & Licence Inventory (Phase 0, first pass)

Date: 2026-11-30. This is **not** a full transitive audit. `cargo-deny` / `cargo-about` and `license-checker` with an SBOM (CycloneDX) are planned for CI in the vertical slice.

Verification key:
- **V** = verified against a primary source (licence file or nuspec/registry metadata)
- **V\*** = verified by the lead directly against nuget.org
- **R** = reported by a research agent with a cited source, not re-checked
- **?** = unverified

Distribution key:
- **Bundle** = shipped inside the Forge installer
- **Runtime DL** = Forge downloads it from the official source onto the user's machine
- **User** = the user installs it themselves; Forge only detects it

## A. Bundled with Forge

| Component | Version checked | Licence | Ver. | Notes |
|---|---|---|---|---|
| Tauri / wry / tao | 2.13.0 / 0.58.2 | Apache-2.0 OR MIT | R | |
| Monaco Editor | 0.58.0 | MIT | R | Transitive deps need audit |
| CodeMirror 6 (fallback only) | 6.44.2 | MIT | R | `@codemirror/lsp-client` archived 2026-04; not used |
| dockview-core | 8.11.0 | MIT | R | **Exclude `dockview-enterprise` (proprietary)** |
| SolidJS | current | MIT | R | |
| xterm.js (@xterm/xterm) + @xterm/addon-fit | 6.0.0 / 0.11.0 | MIT | V* | npm metadata |
| lucide-static (UI icons, per-icon SVG imports) | 1.85.0 | ISC | V* | Only imported icons are bundled |
| dockview.css (vendored from npm `dockview` 8.11.0) | 8.11.0 | MIT | V* | `ui/src/vendor/dockview.css`, unmodified, with licence header (dockview-core ships no CSS) |
| @tauri-apps/plugin-dialog / tauri-plugin-dialog | 2.9.0 | MIT OR Apache-2.0 | V* | Open Folder/Solution pickers |
| portable-pty | 0.9.0 | MIT | R | Last release 2025-02; maintenance to monitor |
| conpty.dll / OpenConsole.exe (Windows Terminal) | — | MIT | ? | Confirm redistributable build artefacts and NOTICE |
| ropey (rope buffer) | — | MIT | ? | |
| notify (FS watcher) | — | ? (historically CC0/Artistic-2.0; check current) | ? | Must confirm compatibility before adoption |
| netcoredbg | 3.2.0-1092 / 3.1.3 | MIT | R | Built from source in Forge CI; include its third-party notices |
| Microsoft.Diagnostics.DbgShim (netcoredbg dependency) | 10.0.750501 | MIT, **requireLicenseAcceptance** | V\* | Confirm redistribution inside our netcoredbg package |
| vscode-js-debug (`js-debug-dap-v1.140.1.tar.gz`, standalone DAP server) | v1.140.1 | MIT | V | Runtime DL (licence file read from the archive). Not bundled: downloaded on first JS/Node debug, after user consent, from github.com/microsoft/vscode-js-debug/releases into the Forge data dir. Pinned SHA-256 `c72fab31bcbfdce6ad1f42adfd28eff8d4681dd3b03b5e2e6f9e72e6f9927faf` (1,249,566 bytes), verified before extraction. Runs on the user's own `node`. The archive carries its own LICENSE and bundled third-party notices |

## B. Downloaded at runtime (never bundled or mirrored)

| Component | Version checked | Licence | Ver. | Notes |
|---|---|---|---|---|
| roslyn-language-server (+ per-RID packages) | 5.13.0-1.26514.10 | MIT (nuspec), **requireLicenseAcceptance=true** | V\* | **Ships Microsoft.VisualStudio.Telemetry / RemoteControl / Utilities.Internal, which carry VS licence terms when published standalone. Notices file covers only Roslyn. → Legal review.** Launch with `--telemetryLevel off`. |
| csharp-ls (fallback) | 0.29.0 | MIT | R | Needs .NET 11 SDK; single maintainer |
| typescript-language-server (npm, SLICE-15) | 5.3.0 (pinned; `forge_core::tsls::SERVER_VERSION`) | Apache-2.0 (npm registry metadata; not MIT) | V\* | Installed on first use after consent with `npm install --prefix <data>/tsls`; requires Node >= 20 on PATH. Newer 6.x needs Node >= 22.22, so 5.3.0 is pinned. |
| typescript (npm, SLICE-15 fallback tsserver) | 5.9.3 (pinned; `TYPESCRIPT_VERSION`) | Apache-2.0 (npm registry metadata) | V\* | Used only when the workspace has no `node_modules/typescript`; a workspace's own `typescript/lib/tsserver.js` is preferred. Same install as above. |
| Microsoft.NETFramework.ReferenceAssemblies | 1.0.3 | MIT (links to microsoft/dotnet LICENSE) | V\* | Fetched by the user's own `dotnet restore` |
| nuget.exe (optional, packages.config) | — | ? (NuGet client Apache-2.0; distribution terms to check) | ? | Only if D7 accepts the packages.config workaround |

## C. User-installed prerequisites (detected, never redistributed)

| Component | Licence | Notes |
|---|---|---|
| .NET SDK / runtimes | MIT (.NET) + Microsoft .NET Library licence for some parts | Required |
| Git | GPL-2.0 | Run as a separate process; no linking, so no copyleft impact |
| Claude Code CLI | Anthropic commercial terms | User's own install and auth |
| Headroom (optional) | Apache-2.0 (v0.45.0) | Telemetry on by default → Forge forces off. Writes `.claude/settings.local.json` |
| Mono (optional, non-Windows net4x run) | MIT | Maintenance-mode under WineHQ |
| WebView2 runtime (Windows) | Microsoft EULA | Preinstalled on Windows 11; bootstrapper redistribution terms need review |
| WebKitGTK (Linux) | LGPL-2.1 | System package for deb/rpm; **bundling it in an AppImage needs review** |
| Visual Studio / Build Tools | Microsoft proprietary | **Never required or suggested (D8).** Used as an optional fallback only if already installed, under the user's own licence. Build Tools is "licensed as a supplement to the user's VS licence". |
| vswhere | MIT | Ships with the VS Installer; Forge calls it only if present (not bundled) |

## D. Explicitly prohibited

| Component | Reason |
|---|---|
| vsdbg (Microsoft .NET debugger) | Licensed only for Microsoft IDEs (VS, VS Code, VS for Mac) |
| VS Code C# extension (built VSIX), C# Dev Kit, IntelliCode | Proprietary EULAs that restrict use to VS Code/VS and forbid redistribution |
| dnSpy / dnSpyEx debugger engine | GPL-3.0; incompatible with an MIT/Apache distribution if linked or bundled |
| Zed `editor` crate | GPL-3.0-or-later |
| dockview-enterprise | Proprietary |

## Legal-review list (before first public release)
1. The roslyn-language-server package's bundled VS-licensed assemblies, and runtime-download plus licence-acceptance as our acquisition model.
2. DbgShim redistribution inside the Forge-built netcoredbg.
3. WebView2 bootstrapper redistribution; LGPL WebKitGTK in AppImage.
4. Build Tools for Visual Studio licence text: re-read in full (the agent's fetch was a summary).
5. Project licence: proposed **MIT OR Apache-2.0** dual licence (Rust-ecosystem convention, compatible with everything in A).
