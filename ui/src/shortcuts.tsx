// Searchable list of keyboard shortcuts, generated from the registries:
// app shortcuts (commands.ts) plus Monaco's keybinding service.
import { For, Show, createSignal } from "solid-js";
import { render } from "solid-js/web";
// @ts-expect-error internal Monaco module
import { StandaloneServices } from "monaco-esm/editor/standalone/browser/standaloneServices.js";
// @ts-expect-error internal Monaco module
import { IKeybindingService } from "monaco-esm/platform/keybinding/common/keybinding.js";
import { monaco } from "./monaco";
import { appShortcuts, type Shortcut } from "./commands";

function prettify(id: string) {
  const last = id.split(".").pop() ?? id;
  return last.replace(/([a-z])([A-Z])/g, "$1 $2").replace(/^./, (c) => c.toUpperCase());
}

export function collectShortcuts(): Shortcut[] {
  const titles = new Map<string, string>();
  const ed = monaco.editor.getEditors()[0];
  for (const a of ed?.getSupportedActions() ?? []) titles.set(a.id, a.label);
  const out: Shortcut[] = [...appShortcuts];
  const seen = new Set(out.map((s) => s.keys.toLowerCase()));
  try {
    const items = StandaloneServices.get(IKeybindingService).getKeybindings() as {
      command: string | null;
      resolvedKeybinding?: { getLabel(): string | null };
    }[];
    for (const it of items) {
      const keys = it.resolvedKeybinding?.getLabel();
      const cmd = it.command;
      if (!keys || !cmd || cmd.startsWith("-") || cmd.startsWith("_")) continue;
      const title = titles.get(cmd);
      // Ad-hoc ids (addCommand) are already in the app registry.
      if (!title && /^vs\.editor\.ICodeEditor/.test(cmd)) continue;
      const key = `${keys}|${cmd}`.toLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      out.push({ keys, title: title ?? prettify(cmd), category: "Editor" });
    }
  } catch {
    /* internal API unavailable: app shortcuts only */
  }
  return out;
}

const [open, setOpen] = createSignal(false);
const [query, setQuery] = createSignal("");
const [items, setItems] = createSignal<Shortcut[]>([]);

export function openShortcuts() {
  setItems(collectShortcuts());
  setQuery("");
  setOpen(true);
  setTimeout(() => document.getElementById("shortcuts-search")?.focus(), 0);
}

function Dialog() {
  const shown = () => {
    const q = query().toLowerCase().trim();
    return items().filter((s) => !q || `${s.keys} ${s.title} ${s.category}`.toLowerCase().includes(q));
  };
  return (
    <Show when={open()}>
      <div class="overlay" onClick={() => setOpen(false)}>
        <div class="shortcuts" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.key === "Escape" && setOpen(false)}>
          <input id="shortcuts-search" placeholder="Search keyboard shortcuts" value={query()} onInput={(e) => setQuery(e.currentTarget.value)} />
          <div class="shortcuts-list">
            <For each={shown()}>
              {(s) => (
                <div class="shortcut-row">
                  <span class="shortcut-title">{s.title}</span>
                  <span class="shortcut-cat">{s.category}</span>
                  <kbd>{s.keys}</kbd>
                </div>
              )}
            </For>
          </div>
        </div>
      </div>
    </Show>
  );
}

export function initShortcuts() {
  const host = document.createElement("div");
  document.body.append(host);
  render(() => <Dialog />, host);
}
