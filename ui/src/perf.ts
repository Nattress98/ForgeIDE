// S1 measurement hooks. In normal runs this only reports startup time; in
// measure mode (FORGE_MEASURE set for the Rust process) it also runs a typing
// latency benchmark on a 10k-line document and lets Rust exit with a report.
import { invoke } from "@tauri-apps/api/core";
import type { monaco as Monaco } from "./monaco";

type Editor = Monaco.editor.IStandaloneCodeEditor;

let framesRendered = true;

/** Waits for the next painted frame, falling back to a timer if the window is
 * not being painted (rAF never fires), and records that it happened. */
function nextFrame(fallbackMs = 1000): Promise<void> {
  return new Promise((resolve) => {
    let done = false;
    const finish = (rendered: boolean) => {
      if (done) return;
      done = true;
      if (!rendered) framesRendered = false;
      resolve();
    };
    requestAnimationFrame(() => finish(true));
    setTimeout(() => finish(false), fallbackMs);
  });
}

export function mark(name: string): void {
  invoke("perf_report", { report: { phase: `mark:${name}`, uiMs: performance.now() } }).catch(() => {});
}

export async function reportReady(): Promise<void> {
  await nextFrame(); // first frame containing the editor
  await invoke("perf_report", {
    report: { phase: "editor-ready", uiMs: performance.now(), framesRendered },
  });
}

export async function maybeRunMeasurement(monaco: typeof Monaco, editor: Editor): Promise<void> {
  const config = await invoke<{ measure: boolean }>("perf_config");
  if (!config.measure) return;

  const model = monaco.editor.createModel(generateLargeCSharp(10_000), "csharp");
  editor.setModel(model);
  editor.setPosition({ lineNumber: 5_000, column: 1 });
  editor.revealLineInCenter(5_000);
  await nextFrame();
  mark("large-model-loaded");

  const samples: number[] = [];
  const text = "var answer = Compute(41) + 1; // typing benchmark\n";
  for (const ch of text.repeat(4)) {
    const t0 = performance.now();
    editor.trigger("keyboard", "type", { text: ch });
    await nextFrame(100);
    samples.push(performance.now() - t0);
  }
  samples.sort((a, b) => a - b);
  const pct = (p: number) => samples[Math.min(samples.length - 1, Math.floor(p * samples.length))];

  await invoke("perf_report", {
    report: {
      phase: "typing",
      uiMs: performance.now(),
      framesRendered,
      keystrokes: samples.length,
      typingP50Ms: pct(0.5),
      typingP95Ms: pct(0.95),
    },
  });
}

function generateLargeCSharp(lines: number): string {
  const out: string[] = ["namespace Forge.Benchmark;", "", "public static class Generated", "{"];
  for (let i = 0; out.length < lines - 1; i++) {
    out.push(
      `    /// <summary>Method ${i}.</summary>`,
      `    public static int Method${i}(int value)`,
      "    {",
      `        var result = value * ${i % 97} + "text".Length; // comment ${i}`,
      "        return result;",
      "    }",
    );
  }
  out.push("}");
  return out.join("\n");
}
