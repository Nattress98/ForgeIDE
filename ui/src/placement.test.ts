// Unit tests for the editor placement rule. Run: npm test (in ui/).
import { test } from "node:test";
import assert from "node:assert/strict";
import { pickEditorGroup, kindOf, type GroupInfo } from "./placement.ts";

const g = (id: string, panels: string[], area = 100): GroupInfo => ({ id, panels, area });
const tools = g("left", ["solution", "git"], 300);
const claude = g("right", ["claude"], 400);
const bottom = g("bottom", ["terminal", "output", "problems"], 200);

test("kinds", () => {
  assert.equal(kindOf("doc:3"), "editor");
  assert.equal(kindOf("diff:3"), "editor");
  assert.equal(kindOf("welcome"), "editor");
  assert.equal(kindOf("terminal-2"), "terminal");
  assert.equal(kindOf("claude"), "claude");
});

test("documents join the existing editor group, never a tool group", () => {
  const centre = g("centre", ["doc:1", "doc:2"], 1000);
  assert.equal(pickEditorGroup([tools, claude, centre, bottom]), "centre");
});

test("a stale 'last group' pointing at a tool group is ignored", () => {
  const centre = g("centre", ["doc:1"], 1000);
  assert.equal(pickEditorGroup([tools, claude, centre, bottom], "right"), "centre");
});

test("a doc dragged into the Claude group doesn't make it an editor group", () => {
  const mixed = g("right", ["claude", "doc:9"], 400);
  const centre = g("centre", ["doc:1"], 1000);
  assert.equal(pickEditorGroup([tools, mixed, centre], "right"), "centre");
});

test("side by side: the last active editor group wins", () => {
  const a = g("a", ["doc:1"], 500);
  const b = g("b", ["doc:2"], 500);
  assert.equal(pickEditorGroup([tools, a, b, claude], "b"), "b");
  assert.equal(pickEditorGroup([tools, a, b, claude], "a"), "a");
});

test("start page counts as the editor area", () => {
  assert.equal(pickEditorGroup([tools, g("centre", ["welcome"], 1000), claude]), "centre");
});

test("no editors: reuse the largest empty group, not the first", () => {
  // Claude's group is briefly empty while switching workspace.
  const claudeEmpty = g("right", [], 400);
  const centreEmpty = g("centre", [], 1000);
  assert.equal(pickEditorGroup([tools, claudeEmpty, centreEmpty, bottom]), "centre");
});

test("no editor or empty group: caller splits a new one", () => {
  assert.equal(pickEditorGroup([tools, claude, bottom]), undefined);
});
