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

export function formatDuration(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  if (ms < 60000) return `${(ms / 1000).toFixed(1)} s`;
  return `${Math.floor(ms / 60000)} min ${Math.round((ms % 60000) / 1000)} s`;
}
