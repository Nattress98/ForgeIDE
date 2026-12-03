// Test discovery and execution UI (brief section 9): the Tests panel, backed by
// `dotnet test` with TRX results parsed in Rust (crates/forge-core/src/testing.rs).
import { Channel, invoke } from "@tauri-apps/api/core";
import { For, Show, createEffect, createSignal } from "solid-js";
import { activateOutput, appendOutput, configuration, running, setRunning, stop } from "./buildui";
import { openDocument } from "./documents";
import { Icon } from "./icon";
import { count, firstLocation, formatDuration, parseStackTrace, shortName } from "./testparse";

export interface TestProject {
  path: string;
  name: string;
  frameworks: string[];
}
export interface TestResult {
  name: string;
  fullyQualifiedName: string;
  assembly: string;
  outcome: "passed" | "failed" | "skipped";
  durationMs: number;
  message: string | null;
  stackTrace: string | null;
  stdOut: string | null;
}

type TestRunEvent =
  | { type: "output"; line: string }
  | { type: "finished"; exitCode: number | null; cancelled: boolean; durationMs: number; results: TestResult[]; errors: string[] };

const [projects, setProjects] = createSignal<TestProject[]>([]);
const [results, setResults] = createSignal<TestResult[]>([]);
const [status, setStatus] = createSignal("");
const [selected, setSelected] = createSignal<string | null>(null);
const [collapsed, setCollapsed] = createSignal<Set<string>>(new Set());
export const testRunning = () => running()?.kind === "test";

let getRoot: () => string | undefined = () => undefined;
let getSolution: () => string | undefined = () => undefined;
let showTests: () => void = () => {};

let lastRoot: string | undefined;
const key = (r: TestResult) => `${r.assembly}|${r.fullyQualifiedName}|${r.name}`;
const sameName = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

export async function refreshTests() {
  const root = getRoot();
  if (!root) return setProjects([]);
  try {
    setProjects(await invoke<TestProject[]>("test_discover", { root }));
  } catch (e) {
    setStatus(`Test discovery failed: ${e}`);
  }
}

interface Run {
  target: string;
  /** Replace stored results for this assembly (project run), or for this test only (single test). */
  assembly?: string;
  filter?: string;
}

/** Run one `dotnet test` and wait for it to finish. Resolves true on completion without cancel. */
function runOne(run: Run, reset: boolean): Promise<boolean> {
  return new Promise((resolve) => {
    const ch = new Channel<TestRunEvent>();
    ch.onmessage = (ev) => {
      if (ev.type === "output") {
        appendOutput(ev.line);
        return;
      }
      setRunning(null);
      for (const e of ev.errors) appendOutput(`Could not read test results: ${e}`);
      if (ev.cancelled) {
        appendOutput("== Tests cancelled ==");
      } else if (ev.results.length === 0) {
        appendOutput(`== No test results (exit code ${ev.exitCode ?? "?"}); the build may have failed, see above ==`);
        setStatus("No results: build failed or no tests found");
      } else {
        const c = count(ev.results);
        appendOutput(`== Tests: ${c.passed} passed, ${c.failed} failed, ${c.skipped} skipped in ${formatDuration(ev.durationMs)} ==`);
      }
      if (!ev.cancelled) merge(run, ev.results, reset);
      resolve(!ev.cancelled);
    };
    invoke<number>("test_start", {
      target: run.target,
      configuration: configuration(),
      filter: run.filter ?? null,
      onEvent: ch,
    })
      .then((id) => {
        setRunning({ id, kind: "test" });
        appendOutput(`== dotnet test ${run.target}${run.filter ? ` --filter ${run.filter}` : ""} (${configuration()}) ==`);
      })
      .catch((e) => {
        appendOutput(`Could not start tests: ${e}`);
        setStatus(`Could not start tests: ${e}`);
        resolve(false);
      });
  });
}

function merge(run: Run, fresh: TestResult[], reset: boolean) {
  setResults((prev) => {
    if (reset) return fresh;
    if (run.filter && !run.assembly) {
      const gone = new Set(fresh.map((r) => r.fullyQualifiedName));
      return prev.filter((r) => !gone.has(r.fullyQualifiedName)).concat(fresh);
    }
    const asm = new Set(fresh.map((r) => r.assembly.toLowerCase()));
    if (run.assembly) asm.add(run.assembly.toLowerCase());
    return prev.filter((r) => !asm.has(r.assembly.toLowerCase())).concat(fresh);
  });
}

async function runAll(targets: Run[], clear: boolean) {
  if (running()) return;
  if (!targets.length) {
    setStatus("No test projects found");
    return;
  }
  showTests();
  activateOutput();
  setStatus("");
  if (clear) setResults([]);
  for (let i = 0; i < targets.length; i++) {
    if (!(await runOne(targets[i], false))) break;
  }
}

/** Run every test: the solution if one is open, else each test project in turn. */
export async function runAllTests() {
  const sln = getSolution();
  if (sln) return runAll([{ target: sln }], true);
  if (!projects().length) await refreshTests();
  return runAll(
    projects().map((p) => ({ target: p.path, assembly: p.name })),
    true,
  );
}
export const runProject = (p: TestProject) => runAll([{ target: p.path, assembly: p.name }], false);
export const runSingle = (p: TestProject, r: TestResult) =>
  runAll([{ target: p.path, filter: r.fullyQualifiedName }], false);

const normPath = (p: string) => p.replace(/\\/g, "/").toLowerCase();
/** Whether `path` is a discovered test project (xunit / nunit / mstest / Test.Sdk). Loads discovery lazily. */
export function isTestProject(path: string): boolean {
  if (!projects().length) void refreshTests();
  return projects().some((p) => normPath(p.path) === normPath(path));
}
/** Run `dotnet test` for one project; results show in the Tests panel and Output. */
export async function runTestsForProject(path: string) {
  if (!projects().length) await refreshTests();
  const p = projects().find((t) => normPath(t.path) === normPath(path));
  return runAll([{ target: path, assembly: p?.name }], false);
}

export function initTests(root: () => string | undefined, solution: () => string | undefined, show: () => void) {
  getRoot = root;
  getSolution = solution;
  showTests = show;
}

function projectOf(r: TestResult): TestProject | undefined {
  return projects().find((p) => sameName(p.name, r.assembly));
}

/** Navigate to the failing line from the first stack frame with a source location. */
function gotoFailure(r: TestResult) {
  const loc = firstLocation(r.stackTrace);
  if (loc) void openDocument(loc.file, { line: loc.line, column: 1 });
}

const glyph = { passed: "✔", failed: "✖", skipped: "○" } as const;

export function TestsPanel(props: { workspaceKey: () => string | undefined }) {
  // Re-discover when the workspace changes.
  createEffect(() => {
    const k = props.workspaceKey();
    if (k !== lastRoot) setResults([]);
    lastRoot = k;
    void refreshTests();
  });

  const groups = () => {
    const all = results();
    const out: { name: string; project?: TestProject; tests: TestResult[] }[] = projects().map((p) => ({
      name: p.name,
      project: p,
      tests: all.filter((r) => sameName(r.assembly, p.name)),
    }));
    // Results from assemblies that don't match a discovered project name.
    const known = new Set(projects().map((p) => p.name.toLowerCase()));
    for (const a of new Set(all.filter((r) => !known.has(r.assembly.toLowerCase())).map((r) => r.assembly)))
      out.push({ name: a || "(unknown)", tests: all.filter((r) => r.assembly === a) });
    return out;
  };
  const toggle = (name: string) =>
    setCollapsed((s) => {
      const n = new Set(s);
      n.has(name) ? n.delete(name) : n.add(name);
      return n;
    });
  const total = () => count(results());

  return (
    <div class="tests">
      <div class="tests-bar">
        <button class="tests-btn" disabled={!!running()} onClick={() => void runAllTests()} title="Run All Tests (Ctrl+R, A)">
          <Icon name="play" /> Run All
        </button>
        <button class="tests-btn" disabled={!testRunning()} onClick={stop} title="Cancel test run (Shift+F5)">
          <Icon name="square" /> Stop
        </button>
        <button class="tests-btn" disabled={testRunning()} onClick={() => void refreshTests()} title="Rediscover test projects">
          <Icon name="refresh-cw" />
        </button>
        <Show when={testRunning()}>
          <span class="tests-summary">
            <Icon name="loader" class="spin" /> Running…
          </span>
        </Show>
        <Show when={!testRunning() && total().total > 0}>
          <span class="tests-summary">
            <span class="t-passed">✔ {total().passed}</span> <span class="t-failed">✖ {total().failed}</span>{" "}
            <span class="t-skipped">○ {total().skipped}</span> · {total().total} tests · {formatDuration(total().durationMs)}
          </span>
        </Show>
        <Show when={status() && !testRunning()}>
          <span class="tests-summary t-skipped">{status()}</span>
        </Show>
      </div>
      <div class="tests-body">
        <Show when={groups().length} fallback={<div class="placeholder">No test projects found in this workspace.</div>}>
          <For each={groups()}>
            {(g) => {
              const c = () => count(g.tests);
              return (
                <>
                  <div class="test-row test-project" onClick={() => toggle(g.name)}>
                    <Icon name={collapsed().has(g.name) ? "chevron-right" : "chevron-down"} class="small" />
                    <span class="test-name">{g.name}</span>
                    <span class="test-meta">{g.project?.frameworks.join(", ")}</span>
                    <Show when={g.tests.length}>
                      <span class="test-meta">
                        <span class="t-passed">{c().passed}</span>/<span class="t-failed">{c().failed}</span>/
                        <span class="t-skipped">{c().skipped}</span> · {formatDuration(c().durationMs)}
                      </span>
                    </Show>
                    <Show when={g.project}>
                      <button
                        class="test-run"
                        disabled={!!running()}
                        title="Run this project's tests"
                        onClick={(e) => (e.stopPropagation(), void runProject(g.project!))}
                      >
                        <Icon name="play" />
                      </button>
                    </Show>
                  </div>
                  <Show when={!collapsed().has(g.name)}>
                    <Show when={!g.tests.length}>
                      <div class="test-row test-empty">Not run yet.</div>
                    </Show>
                    <For each={g.tests}>
                      {(r) => (
                        <>
                          <div
                            class={`test-row test-item ${r.outcome} ${selected() === key(r) ? "sel" : ""}`}
                            title={r.fullyQualifiedName}
                            onClick={() => {
                              setSelected(selected() === key(r) ? null : key(r));
                              if (r.outcome === "failed") gotoFailure(r);
                            }}
                          >
                            <span class={`test-glyph t-${r.outcome}`}>{glyph[r.outcome]}</span>
                            <span class="test-name">{shortName(r.name, r.fullyQualifiedName)}</span>
                            <span class="test-meta">{formatDuration(r.durationMs)}</span>
                            <Show when={projectOf(r)}>
                              <button
                                class="test-run"
                                disabled={!!running()}
                                title="Run this test"
                                onClick={(e) => (e.stopPropagation(), void runSingle(projectOf(r)!, r))}
                              >
                                <Icon name="play" />
                              </button>
                            </Show>
                          </div>
                          <Show when={selected() === key(r) && (r.message || r.stackTrace || r.stdOut)}>
                            <div class="test-detail">
                              <Show when={r.message}>
                                <pre class="test-message">{r.message}</pre>
                              </Show>
                              <Show when={r.stackTrace}>
                                <div class="test-stack">
                                  <For each={parseStackTrace(r.stackTrace)}>
                                    {(f) => (
                                      <div
                                        class={`test-frame ${f.file ? "link" : ""}`}
                                        onClick={() => f.file && void openDocument(f.file, { line: f.line ?? 1, column: 1 })}
                                      >
                                        {f.text}
                                      </div>
                                    )}
                                  </For>
                                </div>
                              </Show>
                              <Show when={r.stdOut}>
                                <pre class="test-stdout">{r.stdOut}</pre>
                              </Show>
                            </div>
                          </Show>
                        </>
                      )}
                    </For>
                  </Show>
                </>
              );
            }}
          </For>
        </Show>
      </div>
    </div>
  );
}
