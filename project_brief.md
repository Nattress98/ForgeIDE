# Forge IDE — Technical Specification

**Project:** Forge IDE  
**Category:** Lightweight, cross-platform desktop IDE  
**Primary language:** Rust  
**Licence:** Open source (MIT or Apache-2.0, final choice subject to dependency audit)  
**Primary audience:** Professional .NET developers  
**Platforms:** Windows, macOS and Linux

## 1. Vision

Build a lightweight, modern alternative to Microsoft Visual Studio, primarily targeting professional C#/.NET development.

The IDE should provide the essential Visual Studio experience without requiring paid Microsoft IDE licences, proprietary extensions or commercial subscriptions.

Prioritise:

- Excellent C# IntelliSense.
- Full understanding of existing Visual Studio solutions.
- Building, running and debugging .NET applications.
- Integrated Claude Code terminal.
- Fast, responsive editing.
- Low resource consumption.
- Straightforward architecture and maintainability.

Do not attempt to recreate all of Visual Studio.

## 2. Technology and Architecture

Build a standalone desktop application with a Rust core and a hybrid UI.

Evaluate technologies based on performance, cross-platform compatibility, editor quality and maintainability.

| Area                     | Direction                                   |
| ------------------------ | ------------------------------------------- |
| Application core         | Rust                                        |
| Desktop framework        | Lightweight cross-platform hybrid framework |
| UI                       | Modern custom IDE interface                 |
| Editor                   | Best available mature editor component      |
| C# language intelligence | Roslyn-based LSP integration                |
| Language communication   | Language Server Protocol                    |
| Solution/project loading | MSBuild / .NET tooling                      |
| Build and execution      | Existing .NET CLI                           |
| Debugging                | Debug Adapter Protocol                      |
| Git                      | Git CLI                                     |
| Terminal                 | Integrated terminal                         |
| Configuration            | TOML or JSON                                |
| Filesystem monitoring    | Rust filesystem watcher                     |

Avoid unnecessary dependencies, excessive abstraction and splitting the application into too many projects.

Keep core functionality local. No backend or cloud service should be required.

## 3. Solution and Workspace Management

This is a core MVP requirement.

Support:

- `.sln` files.
- `.slnx` files.
- `.csproj` files.
- Multiple projects per solution.
- Project references and dependencies.
- Solution folders.
- Shared libraries.
- NuGet dependencies.
- Legacy and modern project formats.
- C# and VB.NET project discovery where tooling permits.

Provide two workspace modes:

1. Open an existing solution.
2. Open an arbitrary folder and discover projects.

Solution Explorer should provide a familiar, hierarchical Visual Studio-style experience.

Never require users to convert or restructure existing solutions.

Support broad .NET compatibility, including modern .NET and .NET Framework projects. Where cross-platform tooling limitations exist, explain them rather than silently claiming compatibility.

## 4. C# IntelliSense

One of the highest-priority components.

Use Roslyn-based language intelligence. Do not implement a C# compiler or language engine from scratch.

Required:

- Semantic code completion.
- Type and method suggestions.
- Parameter information.
- Signature help.
- Hover documentation.
- Go to definition.
- Find all references.
- Rename symbols.
- Quick fixes.
- Diagnostics and error highlighting.
- Automatic using suggestions.
- Namespace resolution.
- XML documentation.
- Formatting.
- Basic refactoring.

IntelliSense must understand the entire solution, including referenced projects and shared libraries.

Language intelligence must work without C# Dev Kit or other commercially restricted IDE extensions.

Verify the licensing of the actual language-server implementation and all redistributed components.

## 5. Code Editor

Provide a professional editing experience.

Required:

- Syntax highlighting.
- Line numbers.
- Multiple tabs.
- Split editor support.
- Code folding.
- Bracket matching.
- Search and replace.
- Find in files.
- Multi-cursor support where practical.
- Keyboard shortcuts.
- Dark and light themes.
- Configurable editor settings.

Prioritise editing responsiveness and correctness.

Do not insist on a Rust-native editor if a more mature component offers a substantially better experience.

## 6. External File Synchronisation

Critical requirement, particularly for AI-assisted development.

The IDE must detect files modified externally, especially by Claude Code.

Requirements:

- Monitor workspace files.
- Detect changes to open documents.
- Automatically reload files when safe.
- Preserve cursor position and editor state.
- Refresh IntelliSense and diagnostics.
- Update Solution Explorer when files are added, deleted or renamed.
- Re-evaluate projects when project files or configuration change.

Never silently overwrite unsaved editor changes.

When simultaneous modifications occur:

- Detect the conflict.
- Notify the user.
- Offer reload from disk.
- Offer to retain local changes.
- Provide a diff where practical.

Use filesystem notifications with fallback polling or reconciliation to avoid missed changes.

Maintain separate representations of disk state, saved document state and unsaved editor buffers.

This must work with Claude, Git, command-line tools and other editors.

## 7. Build and Run

Use existing installed .NET tooling. Do not bundle or recreate the SDK.

Detect installed SDKs and runtimes.

Support:

- Build entire solutions.
- Build individual projects.
- Debug and Release configurations.
- Select startup project.
- Run console applications.
- Run ASP.NET Core applications.
- Stop processes.
- Display build output.
- Display structured errors and warnings.
- Navigate from errors to source locations.
- Handle multiple target frameworks where supported.

Use `dotnet build`, `dotnet run` and appropriate MSBuild commands.

## 8. Debugging — MVP Requirement

Debugging must be included in the MVP.

Support:

- Breakpoints.
- Start and stop debugging.
- Step over, into and out.
- Local variable inspection.
- Call stacks.
- Watch expressions.
- Exception handling.
- Debug configurations.

Use DAP and independently licensed debugging tools.

Validate cross-platform debugger compatibility. Do not assume every legacy .NET Framework project can be debugged identically on every operating system.

## 9. Testing

Provide basic test discovery and execution.

- Discover test projects.
- Run all tests.
- Run individual projects.
- Display results.
- Show failed test details.
- Navigate to failing test locations.

Use `dotnet test`.

A dedicated advanced Test Explorer can evolve later.

## 10. Git Integration

Basic built-in Git functionality:

- Repository detection.
- File change indicators.
- Diff viewer.
- Stage and unstage.
- Commit.
- Pull and push.
- Branch switching.

Use the Git CLI underneath.

Avoid building an unnecessarily complicated source-control subsystem.

## 11. Claude Code Integration

Provide a dedicated, independently closable Claude Code terminal panel.

Use the installed Claude Code CLI rather than recreating its functionality.

Requirements:

- Interactive CLI session.
- Run in the current workspace directory.
- Preserve authentication and permission prompts.
- Support normal Claude Code functionality.
- Allow editor usage while Claude is running.
- Display running and awaiting-input states.
- Maintain session state where practical.
- Allow the panel to be resized and reopened.

**Terminal decision:** Use a shared integrated terminal architecture. Claude Code runs as a managed terminal session rather than requiring a completely separate terminal implementation.

The Claude session/panel must remain independently closable.

### Headroom — Optional Plugin

Integrate https://github.com/headroomlabs-ai/headroom

Purpose: reduce token consumption by compressing tool outputs and context.

Requirements:

- Disabled by default.
- Independently enableable and disableable.
- Use official supported Headroom integration, including its Claude wrapper where appropriate.
- Display integration status.
- Display token savings/compression statistics where available.
- Handle missing installations and failures gracefully.
- Allow Claude Code to run normally without Headroom.
- Never bypass Claude authentication or permission controls.

Treat Headroom as an optional dependency, not a requirement for Claude Code.

Respect its upstream licence.

## 12. Project Creation and NuGet

Provide basic project creation functionality.

- Create common .NET project types.
- Create ASP.NET Core APIs.
- Create class libraries.
- Create console applications.
- Add projects to existing solutions.
- Manage NuGet package references.
- Display package versions.

Use existing .NET CLI and NuGet tooling rather than reinventing package management.

## 13. Future Language Support

The MVP is C#/.NET focused, but the architecture must support additional languages.

**Post-MVP priorities:**

TypeScript / JavaScript:

- Semantic IntelliSense.
- Diagnostics.
- Go to definition and references.
- Formatting.
- ESLint.
- Prettier.

React:

- JSX and TSX.
- Component-aware IntelliSense.
- Import resolution.
- npm and pnpm.
- Vite development server integration.

Additional potential languages:

- HTML/CSS.
- JSON/YAML.
- SQL.
- Python.
- Rust.

Use modular language integrations and LSP wherever practical.

Support multiple simultaneous language servers and per-project language detection.

Do not implement these additional language features in the MVP, but ensure the architecture does not hardcode C# assumptions into the editor, document model or workspace system.

## 14. User Interface

Create a modern, custom IDE interface combining the best elements of Visual Studio and VS Code without copying either.

Suggested layout:

- Left: Solution Explorer.
- Centre: Editor tabs.
- Bottom: Output, Problems, Terminal and Tests.
- Optional right-side contextual panels.
- Top: Menus, toolbar, startup project and build configuration.

Requirements:

- Dockable and resizable panels.
- Dark and light themes.
- Command palette.
- Keyboard-first navigation.
- Compact developer-focused interface.
- Minimal animations.
- Remember window and panel layouts.

The design should feel like a professional desktop IDE, not a browser application.

## 15. Plugin Architecture

No plugin marketplace in the MVP.

Design the internal architecture to allow future extensions, including:

- Language integrations.
- AI integrations.
- Themes.
- Tooling.
- Developer productivity features.

Headroom should be the first optional external integration.

Avoid building a general-purpose plugin framework prematurely.

## 16. Licensing and Commercial Use

This is a hard requirement.

The IDE must be usable commercially within companies without requiring paid Microsoft Visual Studio licences.

Preferred dependency licences:

- MIT.
- Apache-2.0.
- BSD.
- ISC.

Avoid:

- Visual Studio Community as a prerequisite.
- Visual Studio Professional/Enterprise dependencies.
- C# Dev Kit.
- Proprietary Marketplace extensions.
- Commercially restricted language-server implementations.

The .NET SDK and other required tools must be independently installable and used under their applicable licences.

Maintain:

- Dependency licence inventory.
- Third-party notices.
- SBOM.
- Licence compatibility checks in CI.

Open-source the project under MIT or Apache-2.0, subject to the final dependency audit.

Do not redistribute components without permission.

## 17. Installation and Distribution

Provide traditional installers for:

- Windows.
- macOS.
- Linux.

No portable distribution requirement for the initial release.

The IDE should not require administrator permissions for ordinary user-level installation where the operating system permits it.

Automatic updates are optional and should be configurable.

## 18. Privacy and Telemetry

Opt-in telemetry only.

- Disabled by default.
- Optional anonymous diagnostics.
- Optional crash reporting.
- No source code collection.
- No project contents collection.
- No AI conversation collection.
- No mandatory online accounts.
- No mandatory cloud services.

Provide a clear telemetry setting and allow users to withdraw consent.

## 19. Performance and Quality

Target a lightweight, responsive experience without sacrificing essential IDE functionality.

Initial performance goals:

- Cold startup under 2 seconds on modern hardware.
- IDE idle memory target below 200 MB, excluding language servers and other external processes.
- Responsive editing in solutions containing 50+ projects.
- Non-blocking background operations.
- Incremental language analysis.
- Efficient caching.

Treat these as measurable targets, not guarantees.

Implement comprehensive automated testing from day one:

- Unit tests.
- Integration tests.
- UI tests.
- Cross-platform tests.
- Real-world solution compatibility tests.
- Language-server tests.
- External file modification and conflict tests.
- Build and debugger integration tests.

Include performance profiling and regression testing.

## 20. Development Milestones

**Phase 1 — Foundation**

- Rust application.
- Cross-platform desktop framework.
- UI layout and docking.
- Editor integration.
- Tabs and document management.
- File watching.

**Phase 2 — .NET Workspace**

- `.sln` / `.slnx` support.
- `.csproj` discovery.
- Solution Explorer.
- Project references.
- SDK detection.
- Legacy project compatibility assessment.

**Phase 3 — IntelliSense**

- Roslyn LSP integration.
- Semantic completion.
- Diagnostics.
- Navigation.
- Refactoring basics.

**Phase 4 — Development Workflow**

- Build and run.
- Startup project selection.
- Output and Problems panels.
- Git integration.
- Project creation.
- NuGet management.

**Phase 5 — Debugging and AI**

- DAP debugging.
- Claude Code terminal.
- Headroom optional integration.
- External modification synchronisation validation.

**Phase 6 — Release**

- Comprehensive cross-platform testing.
- Performance optimisation.
- Dependency licence audit.
- Installers.
- Documentation.
- First stable release.

**Post-MVP:** TypeScript, JavaScript, React, additional language integrations and extensibility.

## 21. MVP Acceptance Criteria

The MVP is only complete when:

1. It runs on Windows, macOS and Linux.
2. It opens existing `.sln` and `.slnx` solutions.
3. It understands multi-project solutions and project references.
4. It provides semantic C# IntelliSense across projects.
5. It supports navigation and diagnostics.
6. It builds and runs ASP.NET Core and console applications.
7. It supports debugging with breakpoints and variable inspection.
8. It supports basic Git operations.
9. It includes a working Claude Code terminal.
10. It safely synchronises files modified externally by Claude.
11. It offers optional Headroom integration.
12. It works without Visual Studio installed.
13. It does not require paid Microsoft IDE licences or restricted extensions.
14. It has installers for all three operating systems.
15. Its core functionality is covered by automated tests.

## Final Development Instruction

Build Forge as a genuinely useful professional IDE, not a proof-of-concept code editor.

Prioritise solution compatibility, IntelliSense, reliable editing, debugging and external file synchronisation.

Keep the implementation simple, modular and maintainable. Prefer established tooling over reinventing existing infrastructure.

Do not expand the MVP with speculative features.

Before implementing major architectural decisions, validate the proposed libraries, editor components, language servers and debugger against the commercial licensing and cross-platform requirements.

Deliver working functionality incrementally, with automated tests and documented architectural decisions at each milestone.
