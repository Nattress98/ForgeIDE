import { test } from "node:test";
import assert from "node:assert/strict";
import { pickActiveSolution } from "./rootsutil.ts";
import type { Workspace } from "./ipc";

const ws = {
  root: "C:\\r",
  solution: "C:\\r\\A\\A.sln",
  roots: [
    { kind: "dotnet", path: "C:\\r\\A\\A.sln", name: "A", projects: ["C:\\r\\A\\a1\\a1.csproj"] },
    { kind: "dotnet", path: "C:\\r\\B\\B.sln", name: "B", projects: ["C:\\r\\B\\b1\\b1.csproj", "C:\\r\\A\\a1\\a1.csproj"] },
    { kind: "node", path: "C:\\r\\web", name: "web", projects: [] },
  ],
} as unknown as Workspace;

const A = "C:\\r\\A\\A.sln";
const B = "C:\\r\\B\\B.sln";

test("active solution defaults to the workspace solution", () => {
  assert.equal(pickActiveSolution(ws, null, null), A);
});
test("active solution follows the startup project", () => {
  assert.equal(pickActiveSolution(ws, "c:/r/B/b1/b1.csproj", null), B);
});
test("explicit choice kept when it contains the startup project", () => {
  assert.equal(pickActiveSolution(ws, "C:\\r\\A\\a1\\a1.csproj", B), B);
});
test("stale choice dropped when it does not contain the startup project", () => {
  assert.equal(pickActiveSolution(ws, "C:\\r\\B\\b1\\b1.csproj", A), B);
});
test("no workspace gives null", () => {
  assert.equal(pickActiveSolution(undefined, null, null), null);
});