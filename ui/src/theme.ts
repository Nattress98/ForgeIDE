// Forge themes: CSS variables (styles.css), Monaco and xterm palettes.
import { createSignal } from "solid-js";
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
    { token: "", foreground: "d6cfc4" },
    { token: "comment", foreground: "7d8a6e", fontStyle: "italic" },
    { token: "keyword", foreground: "cf8fd6" },
    { token: "type", foreground: "e5c07b" },
    { token: "type.identifier", foreground: "e5c07b" },
    { token: "string", foreground: "a5c48a" },
    { token: "number", foreground: "d19a66" },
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
    { token: "comment", foreground: "6f7a5e", fontStyle: "italic" },
    { token: "keyword", foreground: "8a3fa0" },
    { token: "type", foreground: "9a6a00" },
    { token: "string", foreground: "4f7a2e" },
    { token: "number", foreground: "a85a16" },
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

const listeners = new Set<(t: ThemeName) => void>();
export const onThemeChange = (f: (t: ThemeName) => void) => listeners.add(f);

export function applyTheme(t: ThemeName) {
  setThemeSignal(t);
  localStorage.setItem(STORAGE_KEY, t);
  document.documentElement.dataset.theme = t;
  monaco.editor.setTheme(t === "dark" ? "forge-dark" : "forge-light");
  listeners.forEach((f) => f(t));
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
