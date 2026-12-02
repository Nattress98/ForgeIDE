// Pure helpers for roots.ts (no UI/Tauri imports, so they are unit-testable).
import type { RootInfo, Workspace } from "./ipc";

export const norm = (p: string) => p.replace(/\\/g, "/").toLowerCase();

export const dotnetRoots = (ws: Workspace | undefined): RootInfo[] => (ws?.roots ?? []).filter((r) => r.kind === "dotnet");

/**
 * The solution to build/test: the explicit choice if it contains the startup
 * project, else the first solution containing the startup project, else the
 * workspace default (topmost solution).
 */
export function pickActiveSolution(ws: Workspace | undefined, startup: string | null, choice: string | null): string | null {
  if (!ws) return null;
  const sols = dotnetRoots(ws);
  const has = (r: RootInfo) => !!startup && r.projects.some((p) => norm(p) === norm(startup));
  const c = choice ? sols.find((r) => norm(r.path) === norm(choice)) : undefined;
  if (c && (!startup || has(c) || c.projects.length === 0)) return c.path;
  return sols.find(has)?.path ?? ws.solution;
}

