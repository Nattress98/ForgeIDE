// Extra Monaco languages for the JS/TS ecosystem (SLICE-15).
//  - typescriptreact / javascriptreact: Monaco's TypeScript Monarch grammar
//    plus JSX tags, attributes and children. (Language intelligence comes from
//    typescript-language-server, not Monaco's own TS worker, which this curated
//    build does not include.)
//  - json / jsonc: a small tokenizer so package.json / tsconfig.json get colour
//    (the curated build ships no JSON language service).
import * as monaco from "monaco-esm/editor/editor.api.js";

type Rule = any[];

/** JSX states added to the TypeScript grammar. Exposed for tests. */
export function jsxTokenizer(base: Record<string, Rule[]>): Record<string, Rule[]> {
  const opener: Rule[] = [
    // `<` that starts an element: after an operator/keyword, or at line start.
    [/([=(,?:&|{[>;!]|=>|\breturn\b|\bdefault\b)(\s*)(<)(?=[A-Za-z_$>])/, ["delimiter", "white", { token: "tag", next: "@jsxTagName" }]],
    [/^(\s*)(<)(?=[A-Za-z_$>])/, ["white", { token: "tag", next: "@jsxTagName" }]],
  ];
  return {
    ...base,
    root: [...opener, ...base.root],
    jsxTagName: [
      [/\/[\w$.:-]*/, { token: "tag", switchTo: "@jsxCloseTag" }],
      [/[A-Za-z_$][\w$.:-]*/, { token: "tag", switchTo: "@jsxTag" }],
      [/>/, { token: "tag", switchTo: "@jsxChildren" }],
    ],
    jsxTag: [
      [/\s+/, "white"],
      [/\/>/, { token: "tag", next: "@pop" }],
      [/>/, { token: "tag", switchTo: "@jsxChildren" }],
      [/[A-Za-z_$][\w$.:-]*/, "attribute.name"],
      [/=/, "delimiter"],
      [/"[^"]*"/, "attribute.value"],
      [/'[^']*'/, "attribute.value"],
      [/\{/, { token: "delimiter.bracket", next: "@jsxExpr" }],
      [/\/\/.*$/, "comment"],
    ],
    jsxCloseTag: [
      [/\s+/, "white"],
      [/[\w$.:-]+/, "tag"],
      [/>/, { token: "tag", next: "@pop" }],
    ],
    jsxChildren: [
      [/\{/, { token: "delimiter.bracket", next: "@jsxExpr" }],
      [/<(?=\/)/, { token: "tag", switchTo: "@jsxCloseTag" }],
      [/<(?=[A-Za-z_$>])/, { token: "tag", next: "@jsxTagName" }],
      [/[^<{]+/, ""],
    ],
    jsxExpr: [
      [/\{/, { token: "delimiter.bracket", next: "@jsxExpr" }],
      [/\}/, { token: "delimiter.bracket", next: "@pop" }],
      ...base.root,
    ],
  };
}

function registerReact(id: "typescriptreact" | "javascriptreact", ext: string, aliases: string[], baseModule: string) {
  monaco.languages.register({ id, extensions: [ext], aliases });
  void (async () => {
    // (Monaco ships these grammar modules without type declarations.)
    // @ts-ignore
    const ts = () => import("monaco-esm/languages/definitions/typescript/typescript.js");
    // @ts-ignore
    const js = () => import("monaco-esm/languages/definitions/javascript/javascript.js");
    const mod = await (baseModule === "typescript" ? ts() : js());
    const { conf, language } = mod as { conf: monaco.languages.LanguageConfiguration; language: any };
    monaco.languages.setLanguageConfiguration(id, {
      ...conf,
      autoClosingPairs: [...(conf.autoClosingPairs ?? []), { open: "<", close: ">", notIn: ["string", "comment"] }],
    });
    monaco.languages.setMonarchTokensProvider(id, { ...language, tokenizer: jsxTokenizer(language.tokenizer) });
  })();
}

const jsonLanguage: any = {
  defaultToken: "",
  tokenPostfix: ".json",
  tokenizer: {
    root: [
      [/\s+/, "white"],
      [/"(?:[^"\\]|\\.)*"(?=\s*:)/, "string.key.json"],
      [/"(?:[^"\\]|\\.)*"/, "string.value.json"],
      [/-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/, "number"],
      [/\b(?:true|false|null)\b/, "keyword"],
      [/[{}[\]]/, "delimiter.bracket"],
      [/[,:]/, "delimiter"],
      [/\/\/.*$/, "comment"],
      [/\/\*/, "comment", "@comment"],
    ],
    comment: [
      [/[^/*]+/, "comment"],
      [/\*\//, "comment", "@pop"],
      [/[/*]/, "comment"],
    ],
  },
};

const jsonConf: monaco.languages.LanguageConfiguration = {
  comments: { lineComment: "//", blockComment: ["/*", "*/"] },
  brackets: [["{", "}"], ["[", "]"]],
  autoClosingPairs: [
    { open: "{", close: "}", notIn: ["string"] },
    { open: "[", close: "]", notIn: ["string"] },
    { open: '"', close: '"', notIn: ["string"] },
  ],
};

export function registerJsLanguages() {
  registerReact("typescriptreact", ".tsx", ["TypeScript React", "tsx"], "typescript");
  registerReact("javascriptreact", ".jsx", ["JavaScript React", "jsx"], "javascript");
  monaco.languages.register({ id: "json", extensions: [".json", ".json5"], aliases: ["JSON", "json"], mimetypes: ["application/json"] });
  monaco.languages.register({
    id: "jsonc",
    extensions: [".jsonc"],
    filenames: ["tsconfig.json", "jsconfig.json"],
    aliases: ["JSON with Comments", "jsonc"],
  });
  for (const id of ["json", "jsonc"]) {
    monaco.languages.setLanguageConfiguration(id, jsonConf);
    monaco.languages.setMonarchTokensProvider(id, jsonLanguage);
  }
}
