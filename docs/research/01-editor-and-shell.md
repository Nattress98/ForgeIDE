# FORGE-001: Editor component and desktop shell – feasibility research

Date of research: 2026-11-30. Research only; nothing was installed or scaffolded.
Versions below are "latest as seen on the registry on 2026-11-30" (npm registry / crates.io API / raw GitHub files) unless stated.
Items I could not verify from a primary source are marked **UNVERIFIED**.

## 1. Summary recommendation

| Decision | Recommendation | Confidence |
|---|---|---|
| Desktop shell | **Tauri v2** (crate `tauri` 2.13.0, `wry` 0.58.2; Apache-2.0 OR MIT). Wry-direct is a fallback if Tauri's plugin/bundler layer gets in the way; Electron only as a measured baseline/emergency fallback. | Medium-high |
| Editor | **Monaco Editor** (0.58.0, MIT) as the primary candidate, with a **time-boxed spike against CodeMirror 6** (6.44.2 view, MIT) before Phase 1 is committed. Do not use gpui/Zed editor (GPL) or Lapce/Floem (not embeddable, immature). | Medium |
| Docking | **dockview** (`dockview-core` 8.11.0, MIT; do NOT use `dockview-enterprise`). | Medium-high |
| Front-end framework | **SolidJS** or **Svelte 5** (both MIT), vanilla TS for the editor/dock glue. I lean Solid (fine-grained updates, no VDOM, tiny runtime). React is acceptable only if a React-only library becomes necessary. | Medium (preference, not a hard fact) |

Why Monaco over CodeMirror 6: the brief requires a Visual-Studio-like experience with LSP-driven C# IntelliSense (completion, signature help, hover, rename, code actions, references, diagnostics). Monaco is generated from VS Code's sources and ships these UI surfaces (suggest widget, parameter hints, hover, peek, rename, quick-fix lightbulb, diff editor, multi-cursor, folding, minimap, find/replace) built in; CodeMirror 6 has to assemble them from packages. The LSP client story is the deciding factor (see 3.2): the `@codemirror/lsp-client` repo was archived on GitHub on 2026-04-15 and moved to a Forgejo instance (single maintainer), while `monaco-languageclient` is MIT and actively released (11.0.3, 2026-10-15) but drags in the large `@codingame/monaco-vscode-*` service layer.

Why still spike CodeMirror 6: Monaco's costs are bundle size (~80 MB unpacked npm package, a few MB gzipped in practice), heap, and an unverified WebKitGTK/WKWebView behaviour profile against the 200 MB idle target. CodeMirror 6 is far smaller and cleanly modular. The spike is cheap (1-2 days each) and should decide it on measured numbers (section 6).

Key unverified risk that gates everything: **200 MB idle / < 2 s cold start were not verifiable from public sources for a Monaco-in-WebView IDE.** Public Tauri-vs-Electron figures conflict and are mostly single-machine blog tests (section 2.3). Treat both targets as "to be measured in a Phase 0 spike on all three OSes".

## 2. Desktop shell

### 2.1 Comparison table

| Criterion | Tauri v2 | Wry directly | Electron (baseline) | Rust-native GUI (egui / iced / Slint / gpui) |
|---|---|---|---|---|
| Licence | Apache-2.0 OR MIT (code); repo logo is CC-BY-NC-ND (do not ship the Tauri logo) | Apache-2.0 OR MIT | MIT | egui MIT OR Apache-2.0; iced MIT; Slint GPL-3.0 / Royalty-free / Commercial (see licence table); gpui Apache-2.0 but see editor note |
| Webview engine | WebView2 (Win), WKWebView (macOS), WebKitGTK 4.1 (Linux) | same (Tauri is built on wry) | Bundled Chromium on all OSes | None (renders itself with GPU) |
| Rendering consistency across OSes | Low: three different engines | Low | High: one Chromium | High |
| Idle memory / startup | UNVERIFIED for IDE-class app. Blog data: 6-window macOS test ~172 MB Tauri vs ~409 MB Electron; Better Stack: 109 vs 128 MB idle, startup 311 ms vs 273 ms (Electron faster). Sources conflict. | same as Tauri | Heavier baseline (Chromium per window) | Lightest in principle; no webview |
| No-admin installer | Windows NSIS: `installMode: currentUser` is the default, "does not require Administrator privileges". MSI: per-user mode **UNVERIFIED** (docs only list `installMode` under NSIS). macOS .app/.dmg: drag to ~/Applications works with no admin (standard macOS behaviour, not a Tauri doc claim). Linux AppImage: no root; .deb/.rpm are system packages (root needed to install via dpkg/rpm; **UNVERIFIED** in Tauri docs). | You build the installers yourself | electron-builder/Forge support NSIS per-user, dmg, AppImage/deb/rpm (not researched in detail) | You build installers yourself |
| Installer formats | deb, rpm, AppImage, pacman, msi, nsis, app, dmg (`bundle.targets`) | none | mature | none |
| Native menus | Yes: window menu on Windows/Linux, system menu bar on macOS; macOS requires top-level submenus | via `muda` (not researched) | Yes | egui/iced: no native menus out of the box (UNVERIFIED) |
| Multi-window | Yes: `app.windows` array with unique labels, or `create: false` and create from Rust | Yes (tao) | Yes | Varies |
| WebView2 distribution | Evergreen via bootstrapper (downloadBootstrapper default, embedBootstrapper +1.8 MB, offlineInstaller +127 MB, fixedRuntime +180 MB per Tauri docs) | manual | n/a | n/a |
| Rust-core fit | Excellent: commands/events/IPC in Rust | Good but you build IPC/bundler | Poor (Node main process) | Excellent |
| Editor quality available | Monaco / CodeMirror | same | same | No mature embeddable code editor under a permissive licence |

### 2.2 Findings with sources

- **Licence.** Tauri repo is dual Apache-2.0 / MIT (files `LICENSE_APACHE-2.0`, `LICENSE_MIT`; logo CC-BY-NC-ND): https://github.com/tauri-apps/tauri . The `tauri` crate 2.13.0 (updated 2026-11-28) declares `Apache-2.0 OR MIT`: https://crates.io/api/v1/crates/tauri . Wry 0.58.2 (2026-11-26), `Apache-2.0 OR MIT`: https://raw.githubusercontent.com/tauri-apps/wry/dev/Cargo.toml and https://crates.io/api/v1/crates/wry .
- **Webview engines.** WebView2 (Chromium-based, self-updating, preinstalled on Windows 11); WKWebView on macOS (updates with the OS); WebKitGTK on Linux. https://v2.tauri.app/reference/webview-versions/ . Tauri v2 needs WebKitGTK **4.1** on Linux: https://github.com/tauri-apps/tauri and https://v2.tauri.app/distribute/appimage/ . Wry's Cargo.toml requires webkit2gtk feature `v2_38`.
- **Linux WebKitGTK issues (current, per Tauri's own docs).** Blank/white windows, flicker on resize, silent crashes, Wayland "Error 71 (Protocol error)", mostly NVIDIA + WebKitGTK DMABUF renderer. Workarounds: `nvidia_drm.modeset=1`, `__NV_DISABLE_EXPLICIT_SYNC=1`, `WEBKIT_DISABLE_DMABUF_RENDERER=1` (loses the faster path), `WEBKIT_DISABLE_COMPOSITING_MODE=1` (last resort). Tauri also warns that WebGL/canvas content can silently drop to a slow path, causing input latency in "editors, terminals". Source: https://v2.tauri.app/develop/debug/linux-graphics/ . Upstream tracking issues cited by the search result (tauri#9394, #10702, #9304, WebKit bug 280210) were **not opened by me** (UNVERIFIED current status). Community report of poor WebKitGTK performance in a Tauri app: https://www.github.com/prayag17/JellyPlayer/issues/246 (anecdotal; the author admits app issues too).
- **macOS.** WKWebView apps are reportedly capped at 60 fps (no ProMotion 120 Hz) per an Apple Developer Forums thread surfaced by search (not opened; UNVERIFIED). Irrelevant to correctness, relevant to "feel".
- **Installers.** Targets list: https://v2.tauri.app/reference/config/ . Windows NSIS `installMode` currentUser (default, no admin) / perMachine / both (needs admin): https://v2.tauri.app/distribute/windows-installer/ . MSI can only be built on Windows (same page). macOS Developer ID signing + notarization are required to avoid "broken" warnings (US$99/yr Apple Developer Program): https://v2.tauri.app/distribute/sign/macos/ . AppImage must be built on the oldest base system to be supported (glibc), size 70+ MB with media: https://v2.tauri.app/distribute/appimage/ . Debian package depends on `libwebkit2gtk-4.1-0`, `libgtk-3-0`: https://v2.tauri.app/distribute/debian/ . **Recommendation for no-admin: ship NSIS (currentUser) on Windows, signed+notarized .dmg on macOS, AppImage on Linux; offer .deb/.rpm as convenience packages that need root.**
- **WebView2 distribution terms.** Evergreen Runtime is included in Windows 11; most Windows 10 devices have it; apps should detect and install it if missing. The bootstrapper (~2 MB) and the standalone installer both support per-machine (elevated) and per-user (non-elevated) installs, except a per-user install is replaced by per-machine when a per-machine Edge Updater exists. Fixed Version is >250 MB, and needs `icacls` grants on Windows 10 for unpackaged apps from v120. Source: https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution (page updated 2026-10-02). **I did not locate the explicit redistribution licence text (the WebView2 Runtime licence terms) -- UNVERIFIED; the docs clearly sanction redistributing the bootstrapper/standalone installer with an app, but have legal confirm the EULA wording before release.**
- **Menus / windows.** Native menus: https://v2.tauri.app/learn/window-menu/ . Multi-window config: https://v2.tauri.app/reference/config/ .

### 2.3 Performance targets (cold start < 2 s, idle < 200 MB)

Not verifiable from literature. Evidence is low quality: https://dev.to/gethopp/tauri-vs-electron-performance-bundle-size-and-the-real-trade-offs-1el4 (6 windows: ~172 MB Tauri vs ~409 MB Electron, macOS), https://betterstack.com/community/guides/scaling-nodejs/tauri-vs-electron-vs-deno-vs-electrobun/ (109 vs 128 MB idle; 311 ms vs 273 ms startup). These are hello-world numbers. A Monaco instance with a C# file, a model per open tab, dock layout, and a terminal (xterm.js) will add tens of MB to the renderer. Plausible but unproven that 200 MB holds on all three OSes; note WebView2 spawns several `msedgewebview2.exe` processes and a "memory excluding external processes" definition must be agreed (open question 1).

### 2.4 Why not Rust-native GUI

- gpui (Apache-2.0, crate 0.2.2) is "still pre-1.0" with frequent breaking changes and limited docs: https://raw.githubusercontent.com/zed-industries/zed/main/crates/gpui/README.md . Zed's `editor` crate is **GPL-3.0-or-later** (https://raw.githubusercontent.com/zed-industries/zed/main/crates/editor/Cargo.toml), which conflicts with the MIT/Apache-2.0 target. You would have to write your own editor widget on top of gpui.
- Lapce is Apache-2.0 (workspace 0.4.6, https://raw.githubusercontent.com/lapce/lapce/master/Cargo.toml) and Floem MIT (0.2.0) but the editor is an application, not a reusable component; building a Visual-Studio-class C# editing experience (multi-cursor, folding, split, find, IME, accessibility) on it is a large project and contradicts the brief ("Do not insist on a Rust-native editor").
- egui (MIT OR Apache-2.0, 0.37.0) and iced (MIT, 0.15.0-dev) have no mature code-editor widget (UNVERIFIED; not researched in depth). Slint's licence options (GPL-3.0, royalty-free proprietary, commercial) include a non-OSI royalty-free licence: https://raw.githubusercontent.com/slint-ui/slint/master/README.md ; poor fit for a permissive-licence goal.
- Rust-native does win on memory and consistency; it is the long-term option if the webview route fails the memory/cold-start gates. Keep the Rust core UI-agnostic (IPC boundary) so this remains possible.

### 2.5 Electron as baseline

Electron 45.5.0, MIT: https://registry.npmjs.org/electron/latest , https://raw.githubusercontent.com/electron/electron/main/LICENSE . Its value is a single Chromium everywhere (no WebKitGTK/WKWebView risk), which is the reason VS Code works well. It contradicts "Rust core / lightweight", so use it only as a measurement baseline and as the escape hatch if WebKitGTK is unacceptable for Monaco.

### 2.6 Wry directly vs Tauri

Tauri adds the IPC/command system, capability/permission model, bundler, updater, config. Going to wry directly saves little and loses the bundler (NSIS/dmg/AppImage), which is the hardest part of "installers on all three OSes". Recommend Tauri; keep business logic in plain Rust crates independent of `tauri` so a swap to wry is possible.

## 3. Editor

### 3.1 Comparison table

| Criterion | Monaco 0.58.0 | CodeMirror 6 (view 6.44.2) | gpui / Zed editor | Lapce / Floem |
|---|---|---|---|---|
| Licence | MIT (Microsoft) | MIT (Marijn Haverbeke and others) | gpui Apache-2.0; Zed `editor` crate GPL-3.0-or-later | Lapce Apache-2.0; Floem MIT |
| Maturity | Very high: generated from VS Code sources. Single package, regular releases (dist-tag `next` 0.59.0-dev-20261130) | High: modular, widely adopted (Replit, Sourcegraph migrated to it) | gpui pre-1.0; editor not reusable (GPL) | Apps-level; not a library |
| Large files | VS Code text buffer is a proven design; exact limits and `largeFileOptimizations` behaviour UNVERIFIED by me | Viewport-only rendering, tree-shaped doc (official guide); 1-2M lines claim is from an unverified third-party page | n/a | n/a |
| Multi-cursor | Built in (VS Code behaviour) | Yes, "multiple selections" (https://codemirror.net/) | n/a | n/a |
| Folding | Built in | Yes, folding (https://codemirror.net/) | n/a | n/a |
| Split views sharing a model | First-class concept: `ITextModel` separate from editor instances; multiple editors on one model. I could not retrieve the API doc page that states this (typedoc pages returned index only) -- **UNVERIFIED by fetch, verify in spike** | No native shared state: official example syncs two views manually, shares history on the primary, selections are per view (https://codemirror.net/examples/split/) | n/a | n/a |
| Find/replace | Built in (VS Code widget) | `@codemirror/search` package (not fetched; UNVERIFIED version) | n/a | n/a |
| Themes | VS Code theme model via `defineTheme` (JSON); TextMate grammars not native (README) | CSS-based themes + highlight style; Lezer grammars | n/a | n/a |
| LSP client | `monaco-languageclient` 11.0.3 MIT; needs `@codingame/monaco-vscode-*` 37.6.x and `vscode-languageclient` ~10.1.2 | `@codemirror/lsp-client` 6.3.1 MIT; GitHub repo archived 2026-04-15 (moved to Forgejo); README feature list not verified; "crude transport" in example | n/a | n/a |
| Diff view | Built-in diff editor | `@codemirror/merge` (not verified) | n/a | n/a |
| Bundle size | npm unpacked 80 MB (dev package incl. all languages/workers); real shipped size several MB gzipped: Sourcegraph measured Monaco ~2.4 MB download; Replit ~5 MB gzipped incl. related libs (older data, third-party) | ~150 KB min+gzip (single unverified third-party page) | n/a | n/a |
| Browser support | Not supported on mobile (README); no browser matrix published; needs http(s) origin for workers (README), which Tauri's custom protocol provides (UNVERIFIED: test workers on `tauri://`/`http://tauri.localhost`) | Works with platform-native editing, designed for broad browser support (https://codemirror.net/) | n/a | n/a |
| WebKitGTK / WKWebView | **UNVERIFIED**: no Monaco-specific Tauri/Linux bug reports found in search; only generic WebKit problems (https://v2.tauri.app/develop/debug/linux-graphics/). Safari-only Monaco errors exist (monaco-editor issue #4496 via https://git.fb1.uni-bremen.de/davrot/forgejo_backup/commit/b9674b3ee9389...). Must be tested on real hardware | Lighter DOM -> lower risk (also unverified) | n/a | n/a |

### 3.2 LSP client details

- `monaco-languageclient` 11.0.3, MIT, repository https://github.com/TypeFox/monaco-languageclient ; npm metadata https://registry.npmjs.org/monaco-languageclient/latest . Requires Node >= 22 to build; depends on `@codingame/monaco-vscode-api` (latest 40.1.1, MIT, https://registry.npmjs.org/@codingame/monaco-vscode-api/latest) pinned `^37.6.0`, which re-packages VS Code services (~13 service-override packages and ~14 language packs). README aligns it with VS Code 1.138.0 and monaco-editor 0.57.0 (we would use 0.58.0 -- a version-alignment risk). Transport is WebSocket/worker; in Forge the Rust core would proxy stdio of Roslyn LS to the webview over Tauri IPC, so a custom transport shim is needed. LSP feature coverage list not provided by the README (UNVERIFIED), but VS Code's `vscode-languageclient` is the reference LSP client, so coverage is expected to be broad.
- Alternative for Monaco: a thin custom bridge (Rust owns the LSP connection, JS maps `monaco.languages.register*Provider`). More code, but no codingame dependency and no transitive-licence surface. Consider this if the codingame layer proves heavy.
- `@codemirror/lsp-client` 6.3.1, MIT (https://registry.npmjs.org/@codemirror/lsp-client/latest ; https://github.com/codemirror/lsp-client). **GitHub repo archived 2026-04-15; moved to https://code.haverbeke.berlin/codemirror/lsp-client** (that site returned an Anubis bot-protection error to my fetch, so current state is UNVERIFIED). Announcement of the Forgejo migration: https://discuss.codemirror.net/t/codemirrors-migration-to-forgejo/9706 . Dependencies are small: marked, @codemirror/{lint,view,state,language,autocomplete}, @lezer/highlight, vscode-languageserver-protocol. Supported capability list not confirmed (UNVERIFIED): check completion, hover, signature help, rename, definition, references, code actions in the spike -- Roslyn needs code actions and signature help.
- `codemirror-languageserver` (third-party): not assessed.

### 3.3 Caveats

- Monaco has no TextMate grammar support natively (README), and C# colourisation will need either Monarch (built-in C# tokenizer exists in `monaco-languages`; UNVERIFIED version) or LSP semantic tokens. Semantic tokens from Roslyn would be the better path.
- Monaco does not support VS Code extensions in-browser (README), consistent with the brief's "no marketplace".
- Rust-side Rope/buffer vs webview buffer: the "disk state / saved state / unsaved buffer" requirement (brief 6) means the webview model must be authoritative for unsaved text, and the Rust core must track versions. Both Monaco (model version id) and CodeMirror (immutable state, transactions) suit this; CodeMirror's transaction model is arguably cleaner for conflict/reload while preserving state.

## 4. Docking / layout libraries

| Library | Version | Licence | Notes |
|---|---|---|---|
| dockview-core (vanilla TS) / dockview-react / -vue / -angular | 8.11.0 (`dockview-core`) | MIT for core packages; `dockview-enterprise` is proprietary/commercial | Zero dependencies; tabs, groups, grids, splitviews, drag-and-drop, floating groups, popout windows, layout serialization; React 16.8-19, Vue >= 3.4, Angular >= 21.0.6. https://github.com/mathuo/dockview , https://dockview.dev/ , https://registry.npmjs.org/dockview-core/latest . The repo's per-package LICENCE.md is authoritative; I could not fetch the LICENSE file by raw URL (404). Verify each installed package's licence in CI. |
| golden-layout | 2.6.0 | MIT | No runtime deps; last published ~Sept 2022 per temp-path timestamp (maintenance appears stalled; not verified). https://registry.npmjs.org/golden-layout/latest |
| flexlayout-react | 0.11.2 | MIT | React only (peer react ^18 or ^19). https://registry.npmjs.org/flexlayout-react/latest |

Recommendation: dockview-core (framework-agnostic, so it works with Solid/Svelte), pinned to MIT packages only. Popout windows in a webview shell need testing (Tauri multi-window vs `window.open`; UNVERIFIED). Use Rust-side persistence of the serialized layout (brief 14 "remember layouts").

## 5. Front-end framework

Recommendation: **SolidJS** (solid-js 2.0.4, MIT, https://registry.npmjs.org/solid-js/latest) with TypeScript and Vite; **Svelte 5** (5.59.2, MIT) is an equally valid alternative; React 19.3.1 (MIT) is the safe-hiring default.

Reasoning:
1. The UI is mostly imperative embedded widgets (Monaco/CodeMirror, dockview, terminal), with reactive glue (tree view, problems list, status bar). Fine-grained signals without a VDOM keep idle CPU/heap low, directly supporting the 200 MB/idle targets.
2. Solid/Svelte add a few KB and no runtime dependency to the shell; React adds more runtime and re-render discipline for large trees (Solution Explorer with 50+ projects needs virtualization in any framework).
3. dockview-core, Monaco and CodeMirror are all framework-agnostic, so nothing forces React. flexlayout-react is the only candidate that does, and is not needed.
4. Caveats: the Solid 2.0.x line is new to me (UNVERIFIED stability; check that it is the stable `latest`, and consider 1.x if 2.0 ecosystem libraries lag). Smaller hiring/ecosystem pool than React. Decide at scaffolding; the choice is cheap to revisit because the app logic lives in Rust.

## 6. Licence table

| Component | Version | SPDX | Source URL | Redistribution notes |
|---|---|---|---|---|
| Tauri (`tauri` crate) | 2.13.0 | Apache-2.0 OR MIT | https://crates.io/api/v1/crates/tauri ; https://github.com/tauri-apps/tauri | Choose MIT or Apache-2.0. Do not use the Tauri logo (CC-BY-NC-ND). Transitive Rust crate licences not audited: run `cargo deny`/`cargo about`. |
| Wry | 0.58.2 | Apache-2.0 OR MIT | https://raw.githubusercontent.com/tauri-apps/wry/dev/Cargo.toml | Depends on webview2-com 0.39, windows 0.62, webkit2gtk 3.x (licences of these not audited; Linux libwebkit2gtk is LGPL, dynamically linked from the system -- UNVERIFIED, confirm). |
| WebView2 Runtime (Microsoft) | Evergreen | Proprietary Microsoft licence (not SPDX) | https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution | Bootstrapper / standalone installer may be shipped with app per docs; **EULA text UNVERIFIED**. Per-user install possible if non-elevated. |
| WebKitGTK / WKWebView | system | LGPL-2.1+/BSD (WebKitGTK) / OS component | https://v2.tauri.app/reference/webview-versions/ | System libraries, not bundled (AppImage bundles libs; **AppImage bundling of WebKitGTK LGPL libs needs a compliance review -- UNVERIFIED**). |
| Electron (baseline only) | 45.5.0 | MIT | https://raw.githubusercontent.com/electron/electron/main/LICENSE | Bundles Chromium (BSD-3 and many third-party licences); not recommended. |
| Monaco Editor | 0.58.0 | MIT | https://raw.githubusercontent.com/microsoft/monaco-editor/main/LICENSE.txt (Copyright Microsoft Corporation) ; https://registry.npmjs.org/monaco-editor/latest | Package ships ThirdPartyNotices.txt: include it in notices. Transitive/bundled items (e.g. codicon font, dompurify, marked) not individually audited -- UNVERIFIED; generate from ThirdPartyNotices + SBOM. |
| monaco-languageclient | 11.0.3 | MIT | https://github.com/TypeFox/monaco-languageclient ; https://registry.npmjs.org/monaco-languageclient/latest | Pulls `@codingame/monaco-vscode-*` (MIT per the one package checked, `monaco-vscode-api` 40.1.1) and `vscode-languageclient`. These re-package VS Code code (MIT); audit all ~30 sub-packages. |
| CodeMirror 6 (`@codemirror/view`) | 6.44.2 | MIT | https://raw.githubusercontent.com/codemirror/view/main/LICENSE ; https://registry.npmjs.org/@codemirror/view/latest | Copyright Marijn Haverbeke and others. Repos moved from GitHub to Forgejo (https://code.haverbeke.berlin/codemirror/view); npm packages continue. |
| @codemirror/lsp-client | 6.3.1 | MIT | https://github.com/codemirror/lsp-client ; https://registry.npmjs.org/@codemirror/lsp-client/latest | GitHub repo archived 2026-04-15. Deps: marked 15, vscode-languageserver-protocol 3.17 (MIT; licence of those not individually fetched). |
| dockview-core | 8.11.0 | MIT (core) | https://github.com/mathuo/dockview ; https://registry.npmjs.org/dockview-core/latest | `dockview-enterprise` is proprietary: exclude. CI check: deny that package. |
| golden-layout | 2.6.0 | MIT | https://registry.npmjs.org/golden-layout/latest | Candidate only. |
| flexlayout-react | 0.11.2 | MIT | https://registry.npmjs.org/flexlayout-react/latest | Candidate only. |
| SolidJS | 2.0.4 | MIT | https://registry.npmjs.org/solid-js/latest | |
| Svelte | 5.59.2 | MIT | https://registry.npmjs.org/svelte/latest | |
| React | 19.3.1 | MIT | https://registry.npmjs.org/react/latest | |
| gpui | 0.2.2 | Apache-2.0 | https://raw.githubusercontent.com/zed-industries/zed/main/crates/gpui/Cargo.toml | Rejected (pre-1.0). |
| Zed `editor` crate | workspace | GPL-3.0-or-later | https://raw.githubusercontent.com/zed-industries/zed/main/crates/editor/Cargo.toml | **Incompatible** with MIT/Apache-2.0 goal. |
| Lapce | 0.4.6 | Apache-2.0 | https://raw.githubusercontent.com/lapce/lapce/master/Cargo.toml | Rejected (not a component). |
| Floem | 0.2.0 | MIT | https://raw.githubusercontent.com/lapce/floem/main/Cargo.toml | Rejected (immature). |
| egui | 0.37.0 | MIT OR Apache-2.0 | https://raw.githubusercontent.com/emilk/egui/main/Cargo.toml | No editor widget. |
| iced | 0.15.0-dev | MIT | https://raw.githubusercontent.com/iced-rs/iced/master/Cargo.toml | No editor widget. |
| Slint | n/a | GPL-3.0 / LicenseRef-Slint-Royalty-free-2.0 / commercial | https://raw.githubusercontent.com/slint-ui/slint/master/README.md | Royalty-free option is not OSI open source; reject. |

Note: this licence table is a first pass from package metadata and repo files, not a full transitive audit. The brief requires an SBOM and CI licence check (cargo-deny + an npm licence checker); add these at scaffolding.

## 7. Risks

1. **Memory/startup targets unproven (High).** Idle < 200 MB and cold start < 2 s depend on webview process overhead plus Monaco heap; public data is contradictory hello-world numbers. Mitigation: Phase 0 spike measuring working set (all webview child processes, definition agreed) and time-to-interactive on Windows 11, macOS, Ubuntu 22.04/24.04 with a 20-tab C# solution and a 50-project tree; fall back to CodeMirror 6, then to Electron/Rust-native if gates fail.
2. **WebKitGTK rendering/performance on Linux (High).** Documented blank windows, resize crashes, Wayland errors, DMABUF/NVIDIA problems and silent slow-path rendering (Tauri's own docs). Monaco behaviour on WebKitGTK is UNVERIFIED. Mitigation: test matrix (X11/Wayland, NVIDIA/AMD/Intel, Ubuntu 22.04 with WebKitGTK 2.36-era vs 24.04+), conditional env-var workarounds, a "safe rendering" launcher flag. Note Ubuntu 22.04 ships old WebKitGTK; Tauri v2 requires 4.1 packages so check distro floor.
3. **LSP client/editor-integration cost and supply chain (Medium-high).** Monaco route needs monaco-languageclient + a ~30-package codingame layer (version-pinned to monaco-editor 0.57 vs 0.58), or a custom bridge. CodeMirror route relies on an archived-on-GitHub, single-maintainer lsp-client of unconfirmed feature coverage (C# needs code actions/signature help). Mitigation: spike with Roslyn LS (or equivalent) on both; budget for a thin in-house bridge.
4. **Bundle/transitive licence surface (Medium).** Monaco ThirdPartyNotices, codingame packages, Rust crate tree, LGPL WebKitGTK in AppImage, WebView2 EULA. Mitigation: SBOM and cargo-deny/npm licence checks from day one; legal review of WebView2 and AppImage bundling.
5. **Cross-OS rendering differences (Medium).** Three engines (WebView2 Chromium, WKWebView, WebKitGTK) mean font rendering, scrolling, IME, clipboard and keyboard-event differences, plus a 60 fps cap on macOS WKWebView (UNVERIFIED). Mitigation: Playwright/WebDriver tests on each OS; keep CSS conservative.
6. **Installers (Medium).** No-admin: Windows NSIS currentUser OK; MSI per-user UNVERIFIED; Linux .deb/.rpm need root (AppImage is the no-root path, glibc floor); macOS notarization needs a paid Apple account. WebView2 missing on a few Windows 10 devices -> bootstrapper may need network/per-user install.
7. **Split view / model ownership (Low-medium).** CodeMirror requires hand-built sync for split views; Monaco shared model must be confirmed in spike.
8. **Solid 2.x / dockview 8.x are new major lines (Low).** Pin versions; fall back to Svelte/React.

## 8. Open questions

1. How is "IDE idle memory" measured: sum of Forge process + all webview helper processes, excluding LS, terminal PTYs and child processes? Needs a definition before the spike.
2. Is a bundled Evergreen WebView2 bootstrapper (needs network) acceptable for enterprise/offline users, or must Forge ship the +127 MB offline installer?
3. Does Tauri's MSI (WiX) target support a per-user install mode? (Only NSIS documented in the pages I read.)
4. Minimum supported Linux distros (WebKitGTK 4.1 requirement excludes older ones); is AppImage + Flatpak acceptable as the primary Linux channel?
5. Does Monaco 0.58 work reliably with web workers under Tauri's asset protocol on all three OSes (README: workers need http/https, not file://)?
6. Monaco: confirm shared `ITextModel` across editors, large-file thresholds, folding/multi-cursor in WKWebView/WebKitGTK (typedoc fetches failed, so unverified).
7. CodeMirror: current state and capability list of `lsp-client` at its Forgejo home; verify `@codemirror/search`, `@codemirror/merge` versions and licences (not fetched).
8. Roslyn-based LS licence and redistributability are out of scope here but gate "Monaco vs CodeMirror" spike inputs (see brief section 4).
9. Is a terminal (xterm.js) planned in-webview? It adds WebGL/canvas load on WebKitGTK (Tauri warns about the slow path) -- not researched in this ticket.
10. Dockview popout windows inside Tauri: use native secondary windows (Tauri multi-window) vs `window.open`? Needs test.

## 9. Suggested Phase 0 spike (not done here)

Two throwaway apps (Tauri + Monaco, Tauri + CodeMirror 6 + lsp-client) each with: dockview layout, 20 tabs, split view on one model, 50 MB file open, a Roslyn LS connection; measure cold start, working set, input latency and scrolling on Windows 11, macOS, Ubuntu; plus an Electron + Monaco baseline. Decision gate on the numbers.

## 10. Source index (key primary sources)

- Tauri repo: https://github.com/tauri-apps/tauri ; docs: https://v2.tauri.app/
- Linux graphics issues: https://v2.tauri.app/develop/debug/linux-graphics/
- Windows installer / WebView2 install modes: https://v2.tauri.app/distribute/windows-installer/
- WebView2 distribution: https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution
- Monaco: https://github.com/microsoft/monaco-editor ; https://registry.npmjs.org/monaco-editor/latest
- CodeMirror: https://codemirror.net/ ; https://codemirror.net/docs/guide/ ; https://codemirror.net/examples/split/
- Dockview: https://github.com/mathuo/dockview ; https://dockview.dev/
- Replit/Sourcegraph migrations (bundle size, third-party): https://replit.com/blog/codemirror ; https://sourcegraph.com/blog/migrating-monaco-codemirror
