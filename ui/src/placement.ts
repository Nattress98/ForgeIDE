// Remembers, per panel kind, the dockview group a panel of that kind was most
// recently activated in, so new panels of the kind open as tabs there.
import type { DockviewApi, AddPanelOptions } from "dockview-core";

let dock: DockviewApi | undefined;
const lastGroup = new Map<string, string>();

/** Panel kind: all documents share "editor", terminals share "terminal". */
export function kindOf(panelId: string): string {
  if (/^(doc|diff):/.test(panelId) || panelId === "welcome") return "editor";
  if (panelId.startsWith("terminal")) return "terminal";
  return panelId;
}

export function initPlacement(api: DockviewApi) {
  dock = api;
  api.onDidActivePanelChange((e) => {
    if (e.panel) lastGroup.set(kindOf(e.panel.id), e.panel.group.id);
  });
}

/** Position within the group last used by `kind`, if that group still exists
 * and isn't one of `avoid` (panel ids whose groups are never used, e.g. the
 * explorer for editors). */
export function placementFor(kind: string, avoid: string[] = []): AddPanelOptions["position"] | undefined {
  if (!dock) return undefined;
  const avoidGroups = new Set(avoid.map((id) => dock!.getPanel(id)?.group.id));
  let id = lastGroup.get(kind);
  if (!id || !dock.groups.some((g) => g.id === id) || avoidGroups.has(id)) {
    // Fall back to any group already holding a panel of this kind.
    id = dock.panels.find((p) => kindOf(p.id) === kind && !avoidGroups.has(p.group.id))?.group.id;
  }
  return id ? { referenceGroup: id, direction: "within" } : undefined;
}
