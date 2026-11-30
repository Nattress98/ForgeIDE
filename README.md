# Forge IDE

A lightweight, cross-platform (Windows / macOS / Linux) desktop IDE for professional C#/.NET development. Rust core, Tauri v2 shell, Monaco editor. It needs only the .NET SDK: no Visual Studio, no C# Dev Kit, no paid licences.

> **Status: early vertical slice.** Nothing is usable yet. See [`docs/TICKETS.md`](docs/TICKETS.md).

## Documents
- [Architecture](docs/ARCHITECTURE.md), including the **.NET compatibility support matrix** (what works on which OS, stated explicitly)
- [Decisions](docs/DECISIONS.md)
- [Licence inventory](docs/LICENCE-INVENTORY.md)
- [Vertical-slice plan](docs/VERTICAL-SLICE.md)
- [Original brief](project_brief.md) and [research reports](docs/research/)

## Building (developers)
- Rust stable (see `rust-version` in `Cargo.toml`)
- Windows: MSVC C++ build tools + Windows SDK (needed to build Forge itself, not to use it)
- .NET SDK 8 or later (for integration tests)

```sh
cargo test --workspace
```

## Licence
Dual-licensed under [MIT](LICENSE-MIT) OR [Apache-2.0](LICENSE-APACHE), at your option.
