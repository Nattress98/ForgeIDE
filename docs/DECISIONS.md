# Forge IDE — Decision Log

Status values: `PROPOSED` → `APPROVED` / `REJECTED` / `REVISED`. Only the project owner approves.
Owner review: **2026-11-30**. D1–D5 and D7–D12 approved. D6 and D8 revised to the owner's direction.

| ID | Decision | Status |
|---|---|---|
| D1 | Desktop shell: **Tauri v2** | APPROVED |
| D2 | Editor: **Monaco**; CodeMirror 6 as a measured fallback if Linux performance fails | APPROVED |
| D3 | Rust core owns documents and the LSP client; Monaco uses thin providers (no `monaco-languageclient`) | APPROVED |
| D4 | C# language server: **roslyn-language-server**, downloaded at runtime after licence acceptance, telemetry off; csharp-ls fallback; subject to legal review | APPROVED |
| D5 | Debugger: **netcoredbg** (MIT), built from source in Forge CI, behind an engine trait. **Day-1 cross-platform debugging for .NET 8+ (CoreCLR)** on Windows x64/arm64, Linux x64/arm64, macOS arm64 | APPROVED |
| D6 | **MVP debugging scope = .NET 8 and later only.** .NET Framework 4.x (and Mono) debugging is out of scope for the MVP on every OS. Forge detects net4x targets and says so in the UI. Multi-targeted projects can be debugged on their modern TFM. No S6 spike. | APPROVED (revised) |
| D7 | `packages.config` restore unsupported in MVP; detect and explain, never auto-convert | APPROVED |
| D8 | **The .NET SDK is the only required toolchain.** Forge never requires Visual Studio or Build Tools, and never prompts users to install them. **Optional fallback:** if a VS / Build Tools MSBuild is *already installed* (found with `vswhere`), Forge may use it only for .NET Framework scenarios the SDK can't handle (packages.config restore, System.Web/WebApplication targets, legacy NuGet targets, COM references). The UI shows which MSBuild was used. CI proves the SDK-only path on runners without VS. | APPROVED (revised 2026-11-30, second revision) |
| D9 | Terminal: portable-pty + bundled ConPTY + xterm.js; Claude Code as a terminal profile with hook-based state | APPROVED |
| D10 | Front end: SolidJS + dockview-core + TypeScript | APPROVED |
| D11 | Project licence: **MIT OR Apache-2.0** | APPROVED |
| D12 | Crate structure: `forge-core`, `forge-app` + `ui/` | APPROVED |
| D13 | Crate-scoped licence exceptions for the file watcher: **`notify` (CC0-1.0)** and its dependency **`xxhash-rust` (BSL-1.0, Boost: permissive, OSI-approved)**. No mature alternative watcher exists. CC0 disclaims patent grants (the reason OSI never approved it); low risk for a filesystem watcher. | APPROVED (owner, 2026-12-01) |
| D14 | Crate-scoped exceptions for **MPL-2.0**: `cssparser`, `cssparser-macros`, `selectors`, `dtoa-short` (Servo CSS crates via Tauri/wry) and `option-ext` (via `dirs`). MPL-2.0 is file-level weak copyleft: compatible with an MIT/Apache binary if used unmodified (or if changes to those files are published). Every Tauri app ships them; the alternative is not using Tauri (D1). | APPROVED (owner, 2026-12-01) |
| D15 | Crate-scoped exception for **CDLA-Permissive-2.0**: `webpki-root-certs` (Mozilla CA root bundle, via the Tauri updater → `reqwest` → `rustls-platform-verifier`). Permissive data licence (attribution only, no copyleft); the crate ships certificate data, not code. The alternative is dropping auto-update. | PROPOSED (needs owner sign-off) |

## Open items arising
- **D8 follow-up (SLICE-05):** the Roslyn server's MSBuildLocator may load an installed VS MSBuild for legacy projects. Under revised D8 that is acceptable, but Forge must report which MSBuild loaded each project, and the SDK-only path must still pass in CI.
- **D7 interaction:** packages.config restore becomes **D (Degraded)** on Windows when VS / Build Tools MSBuild is already installed; it stays U otherwise.
- **D5 gap:** macOS Intel (osx-x64) has no upstream netcoredbg binary. Try a from-source build in CI; if it fails, document Intel Mac debugging as unsupported.
