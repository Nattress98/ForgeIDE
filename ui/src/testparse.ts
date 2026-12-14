// Pure helpers for the Tests panel (no Tauri / DOM imports so `npm test` can run them).

export interface StackFrame {
  text: string;
  /** Source file when the frame has `in <path>:line N`. */
  file: string | null;
  line: number | null;
}

// .NET: "   at Ns.Class.Method() in C:\src\File.cs:line 21" (also "/home/x/File.cs:line 21").
const FRAME = /^(.*?)\s+in\s+(.+?):line\s+(\d+)\s*$/;

export function parseStackTrace(stack: string | null | undefined): StackFrame[] {
  if (!stack) return [];
  return stack
    .split(/\r?\n/)
    .map((l) => l.trimEnd())
    .filter((l) => l.trim().length > 0)
    .map((text) => {
      const m = FRAME.exec(text);
      return m ? { text, file: m[2], line: Number(m[3]) } : { text, file: null, line: null };
    });
}

/** First frame that points at a source file (the failing test location). */
export function firstLocation(stack: string | null | undefined): { file: string; line: number } | null {
  // Frames from deterministic-build library paths (`/_/...`) are not files on disk.
  const f = parseStackTrace(stack).find((fr) => fr.file && !fr.file.startsWith("/_/"));
  return f ? { file: f.file!, line: f.line! } : null;
}

/** xunit display names are fully qualified; show just the method (plus theory args). */
export function shortName(name: string, fqn: string): string {
  const cut = fqn.lastIndexOf(".");
  const cls = cut > 0 ? fqn.slice(0, cut + 1) : "";
  return cls && name.startsWith(cls) ? name.slice(cls.length) : name;
}

export interface Counts {
  passed: number;
  failed: number;
  skipped: number;
  total: number;
  durationMs: number;
}

export function count(results: { outcome: "passed" | "failed" | "skipped"; durationMs: number }[]): Counts {
  const c: Counts = { passed: 0, failed: 0, skipped: 0, total: results.length, durationMs: 0 };
  for (const r of results) {
    c[r.outcome]++;
    c.durationMs += r.durationMs;
  }
  return c;
}

export interface ProgressLine {
  outcome: "passed" | "failed" | "skipped";
  /** Test display name as the console logger prints it (may include theory args). */
  name: string;
  durationMs: number;
}

// Console logger (verbosity=normal): "  Passed Ns.Class.Method [12 ms]", "  Failed Name [< 1 ms]",
// "  Skipped Name". The summary line "Passed!  - Failed: ..." has "!" and does not match.
// eslint-disable-next-line no-control-regex
const ANSI = /\u001b\[[0-9;]*m/g;
const PROGRESS = /^\s{1,8}(Passed|Failed|Skipped)\s+(\S.*?)(?:\s+\[([^\]]*)\])?\s*$/;

function parseBracketDuration(s: string | undefined): number {
  if (!s) return 0;
  let ms = 0;
  for (const m of s.matchAll(/(\d+(?:[.,]\d+)?)\s*(ms|s|m|h|µs|us)\b/g)) {
    const v = parseFloat(m[1].replace(",", "."));
    ms += m[2] === "ms" ? v : m[2] === "s" ? v * 1000 : m[2] === "m" ? v * 60000 : m[2] === "h" ? v * 3600000 : v / 1000;
  }
  return Math.round(ms);
}

/** One per-test progress line from `dotnet test`, or null for any other output. */
export function parseProgressLine(line: string): ProgressLine | null {
  const m = PROGRESS.exec(line.replace(ANSI, "").replace(/\r$/, ""));
  if (!m) return null;
  return { outcome: m[1].toLowerCase() as ProgressLine["outcome"], name: m[2], durationMs: parseBracketDuration(m[3]) };
}

/** A test's name without theory arguments: "Ns.C.M(a: 1)" -> "Ns.C.M". */
export const baseName = (name: string) => {
  const i = name.indexOf("(");
  return (i > 0 ? name.slice(0, i) : name).trim();
};

/**
 * Map a progress name to a known fully qualified name. xunit prints the full name; MSTest and NUnit
 * print just the method, which is resolved only when exactly one candidate has that method name.
 */
export function resolveFqn(name: string, candidates: string[]): string {
  const base = baseName(name);
  if (candidates.includes(base)) return base;
  const hits = candidates.filter((c) => c.endsWith("." + base));
  return hits.length === 1 ? hits[0] : base;
}

/** Whether a test is selected by a run filter: undefined = all, "A.B." = prefix, otherwise exact. */
export function inFilter(fqn: string, filter: string | undefined): boolean {
  if (!filter) return true;
  return filter.endsWith(".") ? fqn.startsWith(filter) : fqn === filter;
}

export function formatDuration(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  if (ms < 60000) return `${(ms / 1000).toFixed(1)} s`;
  return `${Math.floor(ms / 60000)} min ${Math.round((ms % 60000) / 1000)} s`;
}
