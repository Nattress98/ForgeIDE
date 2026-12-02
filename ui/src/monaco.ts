// Curated Monaco build: core API + the editor contributions Forge needs
// (brief §5), without Monaco's bundled TS/CSS/HTML/JSON language services.
// Language intelligence comes from LSP servers via the Rust core (D3).
import * as monaco from "monaco-esm/editor/editor.api.js";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";

import "monaco-esm/base/browser/ui/codicons/codicon/codicon.css";
import "monaco-esm/base/browser/ui/codicons/codicon/codicon-modifiers.css";
import "monaco-esm/editor/browser/coreCommands.js";
import "monaco-esm/editor/browser/widget/codeEditor/codeEditorWidget.js";
import "monaco-esm/editor/browser/widget/diffEditor/diffEditor.contribution.js";
import "monaco-esm/editor/common/standaloneStrings.js";
import "monaco-esm/editor/contrib/bracketMatching/browser/bracketMatching.js";
import "monaco-esm/editor/contrib/clipboard/browser/clipboard.js";
import "monaco-esm/editor/contrib/codeAction/browser/codeActionContributions.js";
import "monaco-esm/editor/contrib/comment/browser/comment.js";
import "monaco-esm/editor/contrib/contextmenu/browser/contextmenu.js";
import "monaco-esm/editor/contrib/cursorUndo/browser/cursorUndo.js";
import "monaco-esm/editor/contrib/documentSymbols/browser/documentSymbols.js";
import "monaco-esm/editor/contrib/find/browser/findController.js";
import "monaco-esm/editor/contrib/folding/browser/folding.js";
import "monaco-esm/editor/contrib/format/browser/formatActions.js";
import "monaco-esm/editor/contrib/gotoError/browser/gotoError.js";
import "monaco-esm/editor/contrib/gotoSymbol/browser/goToCommands.js";
import "monaco-esm/editor/contrib/gotoSymbol/browser/link/goToDefinitionAtPosition.js";
import "monaco-esm/editor/contrib/hover/browser/hoverContribution.js";
import "monaco-esm/editor/contrib/indentation/browser/indentation.js";
import "monaco-esm/editor/contrib/inlayHints/browser/inlayHintsContribution.js";
import "monaco-esm/editor/contrib/linesOperations/browser/linesOperations.js";
import "monaco-esm/editor/contrib/multicursor/browser/multicursor.js";
import "monaco-esm/editor/contrib/parameterHints/browser/parameterHints.js";
import "monaco-esm/editor/contrib/rename/browser/rename.js";
import "monaco-esm/editor/contrib/semanticTokens/browser/documentSemanticTokens.js";
import "monaco-esm/editor/contrib/semanticTokens/browser/viewportSemanticTokens.js";
import "monaco-esm/editor/contrib/smartSelect/browser/smartSelect.js";
import "monaco-esm/editor/contrib/snippet/browser/snippetController2.js";
import "monaco-esm/editor/contrib/stickyScroll/browser/stickyScrollContribution.js";
import "monaco-esm/editor/contrib/suggest/browser/suggestController.js";
import "monaco-esm/editor/contrib/tokenization/browser/tokenization.js";
import "monaco-esm/editor/contrib/unicodeHighlighter/browser/unicodeHighlighter.js";
import "monaco-esm/editor/contrib/wordHighlighter/browser/wordHighlighter.js";
import "monaco-esm/editor/contrib/wordOperations/browser/wordOperations.js";
import "monaco-esm/editor/standalone/browser/quickAccess/standaloneCommandsQuickAccess.js";
import "monaco-esm/editor/standalone/browser/quickAccess/standaloneGotoLineQuickAccess.js";
import "monaco-esm/editor/standalone/browser/referenceSearch/standaloneReferenceSearch.js";

// Syntax highlighting (Monarch, loaded lazily per language). Semantic
// (VS-style) classification comes from the language server (SLICE-05).
import "monaco-esm/languages/definitions/csharp/register.js";
import "monaco-esm/languages/definitions/fsharp/register.js";
import "monaco-esm/languages/definitions/vb/register.js";
import "monaco-esm/languages/definitions/razor/register.js";
import "monaco-esm/languages/definitions/xml/register.js";
import "monaco-esm/languages/definitions/powershell/register.js";
import "monaco-esm/languages/definitions/bat/register.js";
import "monaco-esm/languages/definitions/shell/register.js";
import "monaco-esm/languages/definitions/yaml/register.js";
import "monaco-esm/languages/definitions/ini/register.js";
import "monaco-esm/languages/definitions/markdown/register.js";
import "monaco-esm/languages/definitions/html/register.js";
import "monaco-esm/languages/definitions/css/register.js";
import "monaco-esm/languages/definitions/javascript/register.js";
import "monaco-esm/languages/definitions/typescript/register.js";
import "monaco-esm/languages/definitions/sql/register.js";
import "monaco-esm/languages/definitions/dockerfile/register.js";

import { registerJsLanguages } from "./jslangs";
registerJsLanguages(); // typescriptreact / javascriptreact / json / jsonc

self.MonacoEnvironment = {
  getWorker: () => new EditorWorker(),
};

export { monaco };
