# Forge IDE

A lightweight, cross-platform (Windows / macOS / Linux) desktop IDE for professional C#/.NET development. Rust core, Tauri v2 shell, Monaco editor. It needs only the .NET SDK: no Visual Studio, no C# Dev Kit, no paid licences.

> **Status: early vertical slice.** Nothing is usable yet. See [`docs/TICKETS.md`](docs/TICKETS.md).

## Documents
- [Architecture](docs/ARCHITECTURE.md), including the **.NET compatibility support matrix** (what works on which OS, stated explicitly)
- [Decisions](docs/DECISIONS.md)
- [Licence inventory](docs/LICENCE-INVENTORY.md)
- [Vertical-slice plan](docs/VERTICAL-SLICE.md)
- [Original brief](project_brief.md) and [research reports](docs/research/)

## Hiding projects: `.forgeignore`
Put a `.forgeignore` at the opened workspace/solution root to hide solutions, projects and
Node packages from the **Projects** view. They still appear under **Show all files** and in the
file explorer, and still load for IntelliSense and builds. Right-click a project and choose
**Hide from Projects view** to append it automatically; edits to the file refresh the view.

Gitignore-style, one pattern per line, matched against root-relative paths with `/`
(case-insensitive):
```
# comment
Samples/            # trailing / matches directories only
*.Tests.csproj      # no slash: matches at any depth
/tools/legacy       # leading / anchors to the root
src/**/generated    # ** spans directories
!Keep.csproj        # ! re-includes (not if a parent folder is ignored)
```

## Building (developers)
- Rust stable (see `rust-version` in `Cargo.toml`)
- Windows: MSVC C++ build tools + Windows SDK (needed to build Forge itself, not to use it)
- .NET SDK 8 or later (for integration tests)

```sh
cargo test --workspace
```

## Licence
Dual-licensed under [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE), at your option.
