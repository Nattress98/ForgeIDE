// "Go to All" (Ctrl+T / Ctrl+, / Ctrl+P): a Spotlight-style search over the
// solution's files and symbols (types, members) via workspace/symbol.
// Prefixes as in Visual Studio: "f " files only, "t " types, "m " members.
import { For, Show, createEffect, createSignal, onCleanup } from "solid-js";
import { render } from "solid-js/web";
import { ipc } from "./ipc";
import { lspRequest } from "./lsp";
import { openDocument } from "./documents";
import { iconFor } from "./icons";
import { Icon } from "./icon";

interface Hit {
  kind: "file" | "symbol";
  name: string;
  detail: string;
  path: string;
  line: number;
  column: number;
  symbolKind?: number;
}

// LSP SymbolKind -> badge + class (colours match the semantic theme).
const SYMBOL: Record<number, [string, string]> = {
  2: ["Mo", "sym-type"], 3: ["N", "sym-ns"], 4: ["P", "sym-ns"], 5: ["C", "sym-class"], 6: ["M", "sym-method"],
  7: ["P", "sym-member"], 8: ["F", "sym-member"], 9: ["M", "sym-method"], 10: ["E", "sym-iface"], 11: ["I", "sym-iface"],
  12: ["M", "sym-method"], 13: ["V", "sym-local"], 14: ["K", "sym-member"], 22: ["E", "sym-member"], 23: ["S", "sym-struct"],
  24: ["Ev", "sym-member"], 26: ["T", "sym-iface"],
};
const TYPE_KINDS = new Set([2, 5, 10, 11, 23, 26]);

const [open, setOpen] = createSignal(false);
let root: () => string | undefined = () => undefined;

export function openGoTo() {
  setOpen(true);
}

function uriToPath(uri: string): string {
  let p = decodeURIComponent(uri.replace(/^file:\/\//, ""));
  if (/^\/[A-Za-z]:/.test(p)) p = p.slice(1).replace(/\//g, "\\");
  return p;
}

function relative(path: string) {
  const r = root();
  return r && path.toLowerCase().startsWith(r.toLowerCase()) ? path.slice(r.length).replace(/^[\\/]/, "") : path;
}

async function search(raw: string): Promise<Hit[]> {
  const m = /^([ftm])\s+(.*)$/i.exec(raw);
  const mode = m?.[1].toLowerCase();
  const q = (m ? m[2] : raw).trim();
  const r = root();
  if (!q || !r) return [];
  const [files, symbols] = await Promise.all([
    mode === "t" || mode === "m" ? [] : ipc.searchFiles(r, q).catch(() => []),
    mode === "f" ? null : lspRequest<any[]>("workspace/symbol", { query: q }, 4000),
  ]);
  const symHits: Hit[] = (symbols ?? [])
    .filter((s) => (mode === "t" ? TYPE_KINDS.has(s.kind) : mode === "m" ? !TYPE_KINDS.has(s.kind) : true))
    .filter((s) => s.location?.uri?.startsWith("file:"))
    .slice(0, 60)
    .map((s) => {
      const path = uriToPath(s.location.uri);
      const start = s.location.range?.start ?? { line: 0, character: 0 };
      return {
        kind: "symbol" as const,
        name: s.name,
        detail: `${s.containerName ? s.containerName + " · " : ""}${relative(path)}`,
        path,
        line: start.line + 1,
        column: start.character + 1,
        symbolKind: s.kind,
      };
    });
  const fileHits: Hit[] = files.slice(0, 40).map((f) => ({
    kind: "file" as const,
    name: f.name,
    detail: f.relative,
    path: f.path,
    line: 1,
    column: 1,
  }));
  // Exact/prefix name matches first across both kinds, like Spotlight.
  const lq = q.toLowerCase();
  const rank = (h: Hit) => (h.name.toLowerCase() === lq ? 0 : h.name.toLowerCase().startsWith(lq) ? 1 : 2);
  return [...symHits, ...fileHits].sort((a, b) => rank(a) - rank(b));
}

function Palette() {
  const [query, setQuery] = createSignal("");
  const [hits, setHits] = createSignal<Hit[]>([]);
  const [sel, setSel] = createSignal(0);
  const [busy, setBusy] = createSignal(false);
  let input!: HTMLInputElement;

  createEffect(() => {
    if (open()) queueMicrotask(() => (input.focus(), input.select()));
  });
  createEffect(() => {
    const q = query();
    setBusy(true);
    const t = setTimeout(async () => {
      const h = await search(q);
      if (q === query()) {
        setHits(h);
        setSel(0);
        setBusy(false);
      }
    }, 120);
    onCleanup(() => clearTimeout(t));
  });

  const choose = (h: Hit | undefined) => {
    if (!h) return;
    setOpen(false);
    void openDocument(h.path, { line: h.line, column: h.column });
  };
  const key = (e: KeyboardEvent) => {
    if (e.key === "Escape") setOpen(false);
    else if (e.key === "ArrowDown") (setSel(Math.min(hits().length - 1, sel() + 1)), e.preventDefault());
    else if (e.key === "ArrowUp") (setSel(Math.max(0, sel() - 1)), e.preventDefault());
    else if (e.key === "Enter") choose(hits()[sel()]);
  };

  return (
    <Show when={open()}>
      <div class="palette-backdrop" onMouseDown={() => setOpen(false)}>
        <div class="palette" onMouseDown={(e) => e.stopPropagation()}>
          <div class="palette-input">
            <Icon name={busy() ? "loader" : "search"} class={busy() ? "spin" : ""} />
            <input
              ref={input}
              placeholder="Go to all: files, types and members   (f files · t types · m members)"
              value={query()}
              onInput={(e) => setQuery(e.currentTarget.value)}
              onKeyDown={key}
            />
          </div>
          <div class="palette-results">
            <Show
              when={hits().length}
              fallback={<div class="palette-empty">{query().trim() ? (busy() ? "Searching…" : "No results") : "Start typing to search the solution"}</div>}
            >
              <For each={hits()}>
                {(h, i) => {
                  const icon = iconFor(h.name);
                  const [badge, cls] = h.symbolKind ? (SYMBOL[h.symbolKind] ?? ["•", "sym-member"]) : ["", ""];
                  return (
                    <div class={`palette-row ${i() === sel() ? "sel" : ""}`} onMouseEnter={() => setSel(i())} onClick={() => choose(h)}>
                      <Show
                        when={h.kind === "symbol"}
                        fallback={"badge" in icon ? <span class={`fi fi-badge ${icon.cls}`}>{icon.badge}</span> : <Icon name={icon.icon} class={`fi ${icon.cls ?? ""}`} />}
                      >
                        <span class={`sym-badge ${cls}`}>{badge}</span>
                      </Show>
                      <span class="palette-name">{h.name}</span>
                      <span class="palette-detail">{h.detail}</span>
                    </div>
                  );
                }}
              </For>
            </Show>
          </div>
        </div>
      </div>
    </Show>
  );
}

export function initGoTo(workspaceRoot: () => string | undefined) {
  root = workspaceRoot;
  const host = document.createElement("div");
  document.body.append(host);
  render(() => <Palette />, host);
}
