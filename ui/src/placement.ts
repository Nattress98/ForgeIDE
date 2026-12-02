// Decides where new panels open.
//
// Editors (documents, diffs, the start page) only ever open in an "editor group":
// a group holding nothing but editors. With several (side-by-side editors), the one
// last active wins. With none, the largest empty group is reused (the editor area
// kept from a restored layout), else a new group is split off right of the
// Solution Explorer. Tool panels (terminal, etc.) reopen in the group of their kind
// last used.
import type { DockviewApi, AddPanelOptions } from "dockview-core";

let dock: DockviewApi | undefined;
const lastGroup = new Map<string, string>();

/** Panel kind: all documents share "editor", terminals share "terminal". */
export function kindOf(panelId: string): string {
  if (/^(doc|diff):/.test(panelId) || panelId === "welcome") return "editor";
  if (panelId.startsWith("terminal")) return "terminal";
  return panelId;
}

export interface GroupInfo {
  id: string;
  panels: string[];
  area: number;
}

/** Pure rule for the editor group (exported for tests). */
export function pickEditorGroup(groups: GroupInfo[], lastEditorGroup?: string): string | undefined {
  const editorGroups = groups.filter((g) => g.panels.length > 0 && g.panels.every((p) => kindOf(p) === "editor"));
  const last = editorGroups.find((g) => g.id === lastEditorGroup);
  if (last) return last.id;
  if (editorGroups.length) return editorGroups[0].id;
  const empty = groups.filter((g) => g.panels.length === 0).sort((a, b) => b.area - a.area);
  return empty[0]?.id;
}

export function initPlacement(api: DockviewApi) {
  dock = api;
  api.onDidActivePanelChange((e) => {
    if (e.panel) lastGroup.set(kindOf(e.panel.id), e.panel.group.id);
  });
}

function snapshot(api: DockviewApi): GroupInfo[] {
  return api.groups.map((g) => ({ id: g.id, panels: g.panels.map((p) => p.id), area: g.width * g.height }));
}

/** Where a new editor panel goes. Always defined once the dock exists. */
export function editorPosition(): AddPanelOptions["position"] | undefined {
  if (!dock) return undefined;
  const id = pickEditorGroup(snapshot(dock), lastGroup.get("editor"));
  if (id) return { referenceGroup: id, direction: "within" };
  if (dock.getPanel("solution")) return { referencePanel: "solution", direction: "right" };
  if (dock.getPanel("claude")) return { referencePanel: "claude", direction: "left" };
  return undefined;
}

/** Position within the group last used by a tool panel `kind`, if it still exists. */
export function placementFor(kind: string): AddPanelOptions["position"] | undefined {
  if (!dock) return undefined;
  if (kind === "editor") return editorPosition();
  let id = lastGroup.get(kind);
  if (!id || !dock.groups.some((g) => g.id === id)) {
    id = dock.panels.find((p) => kindOf(p.id) === kind)?.group.id;
  }
  return id ? { referenceGroup: id, direction: "within" } : undefined;
}
