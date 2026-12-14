import { test } from "node:test";
import assert from "node:assert/strict";
import { codeLensSymbols, enclosingSymbols, type Sym } from "./codelensutil.ts";

const sym = (name: string, kind: number, startLine: number, endLine: number, children: Sym[] = []): Sym => ({
  name, kind, startLine, endLine, selLine: startLine, selColumn: 1, children,
});

const tree = [
  sym("Ns", 3, 1, 30, [
    sym("C", 5, 3, 29, [sym("F", 8, 4, 4), sym("M(int)", 6, 6, 10), sym("M(string)", 6, 12, 16), sym("M(int)", 6, 18, 20)]),
  ]),
];

test("lens symbols skip namespaces and fields, keep unique paths", () => {
  const l = codeLensSymbols(tree);
  assert.deepEqual(l.map((x) => x.sym.name), ["C", "M(int)", "M(string)", "M(int)"]);
  assert.equal(new Set(l.map((x) => x.path)).size, 4);
});

test("enclosing symbols", () => {
  assert.deepEqual(enclosingSymbols(tree, 13).map((s) => s.name), ["Ns", "C", "M(string)"]);
  assert.deepEqual(enclosingSymbols(tree, 5).map((s) => s.name), ["Ns", "C"]);
  assert.deepEqual(enclosingSymbols(tree, 40), []);
});
