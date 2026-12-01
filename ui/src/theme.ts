// Forge themes: CSS variables (styles.css), Monaco and xterm palettes.
import { createSignal } from "solid-js";
import { invoke } from "@tauri-apps/api/core";
import { monaco } from "./monaco";

export type ThemeName = "dark" | "light";

const STORAGE_KEY = "forge.theme";
export const [theme, setThemeSignal] = createSignal<ThemeName>(
  (localStorage.getItem(STORAGE_KEY) as ThemeName) || "dark",
);

monaco.editor.defineTheme("forge-dark", {
  base: "vs-dark",
  inherit: true,
  rules: [
    // Syntax colours (before/beneath semantic tokens), Visual Studio Dark-like.
    { token: "", foreground: "d6cfc4" },
    { token: "comment", foreground: "6a9955" },
    { token: "keyword", foreground: "569cd6" },
    { token: "type", foreground: "4ec9b0" },
    { token: "type.identifier", foreground: "4ec9b0" },
    { token: "string", foreground: "d69d85" },
    { token: "number", foreground: "b5cea8" },
    // Semantic tokens from Roslyn (legend names), as Visual Studio classifies.
    { token: "namespace", foreground: "d6cfc4" },
    { token: "class", foreground: "4ec9b0" },
    { token: "recordClass", foreground: "4ec9b0" },
    { token: "delegate", foreground: "4ec9b0" },
    { token: "struct", foreground: "86c691" },
    { token: "recordStruct", foreground: "86c691" },
    { token: "interface", foreground: "b8d7a3" },
    { token: "enum", foreground: "b8d7a3" },
    { token: "typeParameter", foreground: "b8d7a3" },
    { token: "module", foreground: "4ec9b0" },
    { token: "method", foreground: "dcdcaa" },
    { token: "extensionMethod", foreground: "dcdcaa" },
    { token: "function", foreground: "dcdcaa" },
    { token: "operatorOverloaded", foreground: "dcdcaa" },
    { token: "parameter", foreground: "9cdcfe" },
    { token: "variable", foreground: "9cdcfe" },
    { token: "property", foreground: "d6cfc4" },
    { token: "field", foreground: "d6cfc4" },
    { token: "event", foreground: "d6cfc4" },
    { token: "enumMember", foreground: "d6cfc4" },
    { token: "constant", foreground: "d6cfc4" },
    { token: "label", foreground: "d6cfc4" },
    { token: "macro", foreground: "beb7ff" },
    { token: "modifier", foreground: "569cd6" },
    { token: "controlKeyword", foreground: "d8a0df" },
    { token: "operator", foreground: "d4d4d4" },
    { token: "punctuation", foreground: "d4d4d4" },
    { token: "stringVerbatim", foreground: "d69d85" },
    { token: "stringEscapeCharacter", foreground: "ffd68f" },
    { token: "regexp", foreground: "d69d85" },
    { token: "excludedCode", foreground: "7f7f7f" },
    { token: "preprocessorText", foreground: "d6cfc4" },
    { token: "xmlDocCommentDelimiter", foreground: "6a9955" },
    { token: "xmlDocCommentName", foreground: "808080" },
    { token: "xmlDocCommentAttributeName", foreground: "808080" },
    { token: "xmlDocCommentAttributeQuotes", foreground: "808080" },
    { token: "xmlDocCommentAttributeValue", foreground: "6a9955" },
    { token: "xmlDocCommentText", foreground: "6a9955" },
    { token: "xmlDocCommentEntityReference", foreground: "6a9955" },
    { token: "delimiter", foreground: "9a9186" },
    { token: "tag", foreground: "e5a05a" },
    { token: "metatag", foreground: "9a9186" },
    { token: "attribute.name", foreground: "6cb6f0" },
    { token: "attribute.value", foreground: "a5c48a" },
    // JSON: keys vs values, as in Visual Studio.
    { token: "string.key.json", foreground: "6cb6f0" },
    { token: "string.value.json", foreground: "a5c48a" },
    { token: "keyword.json", foreground: "cf8fd6" },
    { token: "string.escape", foreground: "d19a66" },
    // PowerShell/shell variables, YAML keys, Markdown.
    { token: "variable", foreground: "8fb4d8" },
    { token: "type.yaml", foreground: "8fb4d8" },
    { token: "keyword.md", foreground: "e5a05a", fontStyle: "bold" },
    { token: "string.link.md", foreground: "7aa2c8" },
  ],
  colors: {
    "editor.background": "#191714",
    "editor.foreground": "#d6cfc4",
    "editor.lineHighlightBackground": "#211e1a",
    "editor.lineHighlightBorder": "#00000000",
    "editor.selectionBackground": "#4a3b2a",
    "editor.inactiveSelectionBackground": "#3a2f23",
    "editorLineNumber.foreground": "#5f574e",
    "editorLineNumber.activeForeground": "#d6cfc4",
    "editorCursor.foreground": "#e2a14a",
    "editorIndentGuide.background1": "#2a2622",
    "editorIndentGuide.activeBackground1": "#4a433b",
    "editorWhitespace.foreground": "#3a342d",
    "editorGutter.background": "#191714",
    "editorWidget.background": "#211e1a",
    "editorWidget.border": "#2f2a25",
    "editorSuggestWidget.background": "#211e1a",
    "editorSuggestWidget.selectedBackground": "#3a2f23",
    "editorHoverWidget.background": "#211e1a",
    "scrollbarSlider.background": "#3a342d80",
    "scrollbarSlider.hoverBackground": "#4a433b",
    "minimap.background": "#191714",
  },
});

monaco.editor.defineTheme("forge-light", {
  base: "vs",
  inherit: true,
  rules: [
    // Visual Studio Light-like syntax + semantic colours.
    { token: "comment", foreground: "008000" },
    { token: "keyword", foreground: "0000ff" },
    { token: "type", foreground: "2b91af" },
    { token: "string", foreground: "a31515" },
    { token: "number", foreground: "098658" },
    { token: "class", foreground: "2b91af" },
    { token: "recordClass", foreground: "2b91af" },
    { token: "delegate", foreground: "2b91af" },
    { token: "struct", foreground: "2b91af" },
    { token: "recordStruct", foreground: "2b91af" },
    { token: "interface", foreground: "2b91af" },
    { token: "enum", foreground: "2b91af" },
    { token: "typeParameter", foreground: "2b91af" },
    { token: "method", foreground: "74531f" },
    { token: "extensionMethod", foreground: "74531f" },
    { token: "function", foreground: "74531f" },
    { token: "parameter", foreground: "1f377f" },
    { token: "variable", foreground: "1f377f" },
    { token: "controlKeyword", foreground: "8f08c4" },
    { token: "modifier", foreground: "0000ff" },
    { token: "stringVerbatim", foreground: "a31515" },
    { token: "stringEscapeCharacter", foreground: "b776fb" },
    { token: "excludedCode", foreground: "808080" },
    { token: "xmlDocCommentDelimiter", foreground: "808080" },
    { token: "xmlDocCommentName", foreground: "808080" },
    { token: "xmlDocCommentText", foreground: "008000" },
    { token: "tag", foreground: "9a4a10" },
    { token: "attribute.name", foreground: "2f5f8a" },
    { token: "attribute.value", foreground: "4f7a2e" },
    { token: "string.key.json", foreground: "2f5f8a" },
    { token: "string.value.json", foreground: "4f7a2e" },
    { token: "keyword.json", foreground: "8a3fa0" },
    { token: "variable", foreground: "2f5f8a" },
    { token: "type.yaml", foreground: "2f5f8a" },
  ],
  colors: {
    "editor.background": "#fbf8f3",
    "editor.lineHighlightBackground": "#f1ebe1",
    "editorLineNumber.foreground": "#b3a99b",
    "editorCursor.foreground": "#c0782a",
    "editorIndentGuide.background1": "#e6dfd3",
  },
});

/** xterm.js palettes matching the CSS themes. */
export function xtermTheme(t: ThemeName) {
  return t === "dark"
    ? {
        background: "#141210",
        foreground: "#d6cfc4",
        cursor: "#e2a14a",
        selectionBackground: "#4a3b2a",
        black: "#2a2622",
        red: "#e06c5c",
        green: "#8fb573",
        yellow: "#e5c07b",
        blue: "#7aa2c8",
        magenta: "#cf8fd6",
        cyan: "#6fb3a8",
        white: "#d6cfc4",
        brightBlack: "#6b6258",
        brightRed: "#f08a7a",
        brightGreen: "#a8cc8c",
        brightYellow: "#f0d090",
        brightBlue: "#9cbde0",
        brightMagenta: "#e0a8e6",
        brightCyan: "#8fcfc4",
        brightWhite: "#f2ede6",
      }
    : {
        background: "#f6f1e9",
        foreground: "#2d2924",
        cursor: "#c0782a",
        selectionBackground: "#e6d6bd",
        black: "#2d2924",
        red: "#b5402f",
        green: "#4f7a2e",
        yellow: "#9a6a00",
        blue: "#2f5f8a",
        magenta: "#8a3fa0",
        cyan: "#2f7a70",
        white: "#d8d0c4",
        brightBlack: "#6b6258",
        brightWhite: "#ffffff",
      };
}

/** Semantic (Roslyn) classification colours, Visual Studio-like. Applied to
 * `sem-<type>` decorations (see lsp.ts). Types not listed keep the syntax
 * colour underneath. */
const SEMANTIC: Record<ThemeName, Record<string, string>> = {
  dark: {
    namespace: "#d6cfc4",
    type: "#4ec9b0",
    class: "#4ec9b0",
    recordClass: "#4ec9b0",
    delegate: "#4ec9b0",
    module: "#4ec9b0",
    struct: "#86c691",
    recordStruct: "#86c691",
    interface: "#b8d7a3",
    enum: "#b8d7a3",
    typeParameter: "#b8d7a3",
    method: "#dcdcaa",
    extensionMethod: "#dcdcaa",
    function: "#dcdcaa",
    operatorOverloaded: "#dcdcaa",
    parameter: "#9cdcfe",
    variable: "#9cdcfe",
    property: "#d6cfc4",
    field: "#d6cfc4",
    event: "#d6cfc4",
    enumMember: "#d6cfc4",
    constant: "#d6cfc4",
    label: "#d6cfc4",
    macro: "#beb7ff",
    controlKeyword: "#d8a0df",
    stringEscapeCharacter: "#ffd68f",
    excludedCode: "#7f7f7f",
    preprocessorText: "#d6cfc4",
    xmlDocCommentDelimiter: "#6a9955",
    xmlDocCommentName: "#808080",
    xmlDocCommentAttributeName: "#808080",
    xmlDocCommentAttributeQuotes: "#808080",
    xmlDocCommentAttributeValue: "#6a9955",
    xmlDocCommentText: "#6a9955",
    xmlDocCommentEntityReference: "#6a9955",
    regexGrouping: "#ce9178",
    regexCharacterClass: "#d16969",
    regexQuantifier: "#d7ba7d",
    regexAnchor: "#d16969",
    jsonPropertyName: "#6cb6f0",
  },
  light: {
    type: "#2b91af",
    class: "#2b91af",
    recordClass: "#2b91af",
    delegate: "#2b91af",
    struct: "#2b91af",
    recordStruct: "#2b91af",
    interface: "#2b91af",
    enum: "#2b91af",
    typeParameter: "#2b91af",
    method: "#74531f",
    extensionMethod: "#74531f",
    function: "#74531f",
    parameter: "#1f377f",
    variable: "#1f377f",
    controlKeyword: "#8f08c4",
    stringEscapeCharacter: "#b776fb",
    excludedCode: "#808080",
    xmlDocCommentDelimiter: "#808080",
    xmlDocCommentName: "#808080",
    xmlDocCommentAttributeName: "#808080",
    xmlDocCommentText: "#008000",
    jsonPropertyName: "#2f5f8a",
  },
};

let semanticStyle: HTMLStyleElement | undefined;
function applySemanticCss(t: ThemeName) {
  semanticStyle ??= document.head.appendChild(document.createElement("style"));
  semanticStyle.textContent =
    Object.entries(SEMANTIC[t])
      .map(([type, colour]) => `.monaco-editor .sem-${type} { color: ${colour}; }`)
      .join("\n") + "\n.monaco-editor .sem-deprecated { text-decoration: line-through; }";
}

const listeners = new Set<(t: ThemeName) => void>();
export const onThemeChange = (f: (t: ThemeName) => void) => {
  listeners.add(f);
  return () => void listeners.delete(f);
};

export function applyTheme(t: ThemeName) {
  setThemeSignal(t);
  localStorage.setItem(STORAGE_KEY, t);
  document.documentElement.dataset.theme = t;
  monaco.editor.setTheme(t === "dark" ? "forge-dark" : "forge-light");
  applySemanticCss(t);
  syncTitlebar(t);
  listeners.forEach((f) => f(t));
}

/** Make the native title bar follow the theme (window theme + DWM colours). */
function syncTitlebar(t: ThemeName) {
  requestAnimationFrame(() => {
    const css = getComputedStyle(document.documentElement);
    void invoke("set_titlebar", {
      dark: t === "dark",
      background: css.getPropertyValue("--bg-bar").trim(),
      foreground: css.getPropertyValue("--fg").trim(),
    }).catch(() => {});
  });
}

export const toggleTheme = () => applyTheme(theme() === "dark" ? "light" : "dark");

/** Shared Monaco editor options (the look in the reference: quiet chrome,
 * visible indentation and whitespace, no animations). */
export const editorOptions: monaco.editor.IStandaloneEditorConstructionOptions = {
  automaticLayout: true,
  fontFamily: '"JetBrains Mono", "Cascadia Mono", "Cascadia Code", "SF Mono", Menlo, Consolas, monospace',
  fontSize: 13,
  lineHeight: 20,
  minimap: { enabled: false },
  glyphMargin: true,
  renderWhitespace: "boundary",
  renderLineHighlight: "line",
  guides: { indentation: true, bracketPairs: false },
  bracketPairColorization: { enabled: true },
  smoothScrolling: false,
  cursorBlinking: "solid",
  scrollBeyondLastLine: false,
  padding: { top: 6 },
  stickyScroll: { enabled: false },
};
