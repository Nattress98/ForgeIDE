// Lightweight JSON / JSONC highlighting (Monarch; no worker). Property keys
// and string values get different tokens, as in Visual Studio. Comments are
// accepted because launchSettings.json and appsettings*.json often use them.
import { monaco } from "./monaco";

monaco.languages.register({
  id: "json",
  extensions: [".json", ".jsonc", ".json5"],
  filenames: [".babelrc", ".eslintrc", "tsconfig.json", "global.json"],
  aliases: ["JSON", "json"],
  mimetypes: ["application/json"],
});

monaco.languages.setLanguageConfiguration("json", {
  comments: { lineComment: "//", blockComment: ["/*", "*/"] },
  brackets: [
    ["{", "}"],
    ["[", "]"],
  ],
  autoClosingPairs: [
    { open: "{", close: "}", notIn: ["string"] },
    { open: "[", close: "]", notIn: ["string"] },
    { open: '"', close: '"', notIn: ["string"] },
  ],
  surroundingPairs: [
    { open: "{", close: "}" },
    { open: "[", close: "]" },
    { open: '"', close: '"' },
  ],
  folding: { markers: { start: /^\s*[{[]\s*$/, end: /^\s*[}\]]/ } },
});

monaco.languages.setMonarchTokensProvider("json", {
  defaultToken: "",
  tokenPostfix: ".json",
  escapes: /\\(?:["\\/bfnrt]|u[0-9A-Fa-f]{4})/,
  tokenizer: {
    root: [
      [/\s+/, ""],
      [/\/\/.*$/, "comment"],
      [/\/\*/, "comment", "@comment"],
      // A string immediately followed by ':' is a property key.
      [/"(?:[^"\\]|\\.)*"(?=\s*:)/, "string.key"],
      [/"/, "string.value", "@string"],
      [/-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?/, "number"],
      [/\b(?:true|false)\b/, "keyword"],
      [/\bnull\b/, "keyword"],
      [/[{}[\]]/, "@brackets"],
      [/[,:]/, "delimiter"],
    ],
    string: [
      [/[^\\"]+/, "string.value"],
      [/@escapes/, "string.escape"],
      [/\\./, "string.escape.invalid"],
      [/"/, "string.value", "@pop"],
    ],
    comment: [
      [/[^/*]+/, "comment"],
      [/\*\//, "comment", "@pop"],
      [/[/*]/, "comment"],
    ],
  },
});
