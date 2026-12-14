// Pure helpers for CodeLens (no Monaco / Tauri imports so `npm test` can run them).

/** A document symbol with 1-based lines. */
export interface Sym {
  name: string;
  /** LSP SymbolKind. */
  kind: number;
  startLine: number;
  endLine: number;
  /** Position of the symbol's name. */
  selLine: number;
  selColumn: number;
  children: Sym[];
}

// LSP SymbolKind: Namespace 3, Class 5, Method 6, Property 7, Field 8, Constructor 9, Enum 10,
// Interface 11, Function 12, Struct 23, Event 24, Operator 25.
const LENS_KINDS = new Set([5, 6, 7, 9, 10, 11, 12, 23, 24, 25]);

/** Symbols that get a "N references" lens, each with a stable path used as cache key. */
export function codeLensSymbols(syms: Sym[], prefix = ""): { sym: Sym; path: string }[] {
  const out: { sym: Sym; path: string }[] = [];
  const seen = new Map<string, number>();
  for (const s of syms) {
    // Overloads share a name: number them so keys stay unique.
    const n = seen.get(s.name) ?? 0;
    seen.set(s.name, n + 1);
    const path = `${prefix}/${s.name}#${n}`;
    if (LENS_KINDS.has(s.kind)) out.push({ sym: s, path });
    out.push(...codeLensSymbols(s.children, path));
  }
  return out;
}

/** Symbols containing `line`, outermost first. */
export function enclosingSymbols(syms: Sym[], line: number): Sym[] {
  for (const s of syms) {
    if (line >= s.startLine && line <= s.endLine) return [s, ...enclosingSymbols(s.children, line)];
  }
  return [];
}
