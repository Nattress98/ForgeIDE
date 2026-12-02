// SLICE-14: workspace roots (solutions and JS/TS packages detected in an opened
// folder) and the "active solution" that Build / Test / Add Project target.
import { createSignal } from "solid-js";
import type { Workspace } from "./ipc";
import { setStartupProject, startupProject } from "./buildui";
import { dotnetRoots, norm, pickActiveSolution } from "./rootsutil";

let source: () => Workspace | undefined = () => undefined;
/** Wire the current workspace accessor (called once from main.tsx). */
export const setRootsSource = (fn: () => Workspace | undefined) => (source = fn);

/** Solution the user picked explicitly (null = derive from the startup project). */
const [chosen, setChosen] = createSignal<string | null>(null);

export const activeSolution = (): string | null => pickActiveSolution(source(), startupProject(), chosen());

/** Make `path` (a .sln/.slnx root) the active solution; its first project becomes the startup project. */
export function chooseSolution(path: string) {
  const r = dotnetRoots(source()).find((x) => norm(x.path) === norm(path));
  if (!r) return;
  setChosen(path);
  const first = r.projects.find((p) => /\.(cs|vb|fs)proj$/i.test(p));
  if (first) setStartupProject(first);
}

export const resetRoots = () => setChosen(null);

// "Projects only" vs "Show all files" in the Explorer.
const KEY = "forge.explorer.showAll";
let initial = false;
try {
  initial = localStorage.getItem(KEY) === "1";
} catch {
  /* storage unavailable */
}
export const [showAllFiles, setShowAllFilesSignal] = createSignal(initial);
export function setShowAllFiles(v: boolean) {
  setShowAllFilesSignal(v);
  try {
    localStorage.setItem(KEY, v ? "1" : "0");
  } catch {
    /* ignore */
  }
}

/** Path the folder tree should expand to and highlight (bumped by `n`). */
export const [reveal, setReveal] = createSignal<{ path: string; n: number } | null>(null);
export function revealInTree(path: string) {
  setShowAllFiles(true);
  setReveal({ path, n: (reveal()?.n ?? 0) + 1 });
}
