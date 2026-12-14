// Test discovery and execution UI (brief section 9): the Tests panel, backed by
// `dotnet test` with TRX results parsed in Rust (crates/forge-core/src/testing.rs).
// The tree (project > class > test) comes from a source scan (testscan.rs), so
// tests are listed before they have run; run results are merged in by name.
import { Channel, invoke } from "@tauri-apps/api/core";
import { For, Show, createEffect, createSignal } from "solid-js";
import { activateOutput, appendOutput, configuration, running, setRunning, stop } from "./buildui";
import { openDocument } from "./documents";
import { Icon } from "./icon";
import { count, firstLocation, formatDuration, inFilter, parseProgressLine, parseStackTrace, resolveFqn, shortName, type ProgressLine } from "./testparse";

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
/** A test method found in the sources (not necessarily run yet). */
export interface TestCase {
  fullyQualifiedName: string;
  className: string;
  method: string;
  file: string;
  line: number;
}

type TestRunEvent =
  | { type: "output"; line: string }
  | { type: "finished"; exitCode: number | null; cancelled: boolean; durationMs: number; results: TestResult[]; errors: string[] };

const [projects, setProjects] = createSignal<TestProject[]>([]);
/** Source-discovered tests by project path. */
const [cases, setCases] = createSignal<Record<string, TestCase[]>>({});
const [results, setResults] = createSignal<TestResult[]>([]);
/** Results streamed from the console logger while a run is going (replaced by the TRX results at the end). */
const [live, setLive] = createSignal<TestResult[]>([]);
/** Tests selected by the current run that have not reported yet (queued / running). */
const [pending, setPending] = createSignal<Set<string>>(new Set());
const [status, setStatus] = createSignal("");

/** Reactive version for consumers (CodeLens) that need to refresh when any test state changes. */
export function testStateVersion() {
  results();
  live();
  pending();
  cases();
  projects();
}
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
  if (!root) {
    setCases({});
    return setProjects([]);
  }
  try {
    const found = await invoke<TestProject[]>("test_discover", { root });
    setProjects(found);
    const lists = await Promise.all(
      found.map((p) => invoke<TestCase[]>("test_list", { project: p.path }).catch(() => [] as TestCase[])),
    );
    if (getRoot() !== root) return;
    setCases(Object.fromEntries(found.map((p, i) => [p.path, lists[i]])));
  } catch (e) {
    setStatus(`Test discovery failed: ${e}`);
  }
}

interface Run {
  target: string;
  /** Replace stored results for this assembly (project run), or for this test only (single test). */
  assembly?: string;
  /** A test's fully qualified name, or a class prefix ending in "." */
  filter?: string;
}

/** Run one `dotnet test` and wait for it to finish. Resolves true on completion without cancel. */
function runOne(run: Run, reset: boolean): Promise<boolean> {
  return new Promise((resolve) => {
    const ch = new Channel<TestRunEvent>();
    // Tests this run will execute, from the source scan (assembly = project name).
    const scope: { fqn: string; assembly: string }[] = [];
    for (const p of projects()) {
      if (run.target.endsWith(".csproj") || run.target.endsWith(".fsproj") || run.target.endsWith(".vbproj")) {
        if (normPath(p.path) !== normPath(run.target)) continue;
      }
      for (const c of cases()[p.path] ?? []) if (inFilter(c.fullyQualifiedName, run.filter)) scope.push({ fqn: c.fullyQualifiedName, assembly: p.name });
    }
    const known = scope.map((s) => s.fqn);
    let buf: TestResult[] = [];
    let timer: number | undefined;
    const flush = () => {
      timer = undefined;
      if (!buf.length) return;
      const batch = buf;
      buf = [];
      setLive((prev) => prev.concat(batch));
    };
    const progress = (p: ProgressLine) => {
      const fqn = resolveFqn(p.name, known);
      buf.push({
        name: p.name,
        fullyQualifiedName: fqn,
        assembly: scope.find((s) => s.fqn === fqn)?.assembly ?? run.assembly ?? "",
        outcome: p.outcome,
        durationMs: p.durationMs,
        message: null,
        stackTrace: null,
        stdOut: null,
      });
      timer ??= window.setTimeout(flush, 120);
    };
    setLive([]);
    setPending(new Set(known));
    ch.onmessage = (ev) => {
      if (ev.type === "output") {
        appendOutput(ev.line);
        const p = parseProgressLine(ev.line);
        if (p) progress(p);
        return;
      }
      window.clearTimeout(timer);
      flush();
      const streamed = live();
      setLive([]);
      setPending(new Set<string>());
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
      else if (streamed.length) {
        // Keep what finished before the cancel.
        const done = new Set(streamed.map((r) => r.fullyQualifiedName));
        setResults((prev) => prev.filter((r) => !done.has(r.fullyQualifiedName)).concat(streamed));
      }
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
        setPending(new Set<string>());
        appendOutput(`Could not start tests: ${e}`);
        setStatus(`Could not start tests: ${e}`);
        resolve(false);
      });
  });
}

function merge(run: Run, fresh: TestResult[], reset: boolean) {
  setResults((prev) => {
    if (reset) return fresh;
    const f = run.filter;
    if (f && !run.assembly) {
      const gone = new Set(fresh.map((r) => r.fullyQualifiedName));
      const covered = (n: string) => gone.has(n) || n === f || (f.endsWith(".") && n.startsWith(f));
      return prev.filter((r) => !covered(r.fullyQualifiedName)).concat(fresh);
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
  void refreshTests(); // pick up tests added or removed since the last scan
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
export const runSingle = (p: TestProject, fqn: string) => runAll([{ target: p.path, filter: fqn }], false);
export const runClass = (p: TestProject, cls: string) => runAll([{ target: p.path, filter: `${cls}.` }], false);
/** Run several classes of one project in turn (the tests of a file). */
export const runClasses = (p: TestProject, classes: string[]) =>
  runAll(classes.map((c) => ({ target: p.path, filter: `${c}.` })), false);

function normPath(p: string) {
  return p.replace(/\\/g, "/").toLowerCase();
}

/** Source-discovered tests in one file, with their project; null when the file has none. */
export function testsInFile(path: string): { project: TestProject; cases: TestCase[] } | null {
  const want = normPath(path);
  for (const p of projects()) {
    const here = (cases()[p.path] ?? []).filter((c) => normPath(c.file) === want);
    if (here.length) return { project: p, cases: here };
  }
  return null;
}

/** Outcome shown in CodeLens for a test: queued while a run is going, else the last result. */
export function lensOutcome(fqn: string): "queued" | "passed" | "failed" | "skipped" | "none" {
  const liveHere = live().filter((r) => r.fullyQualifiedName === fqn);
  const rs = liveHere.length ? liveHere : results().filter((r) => r.fullyQualifiedName === fqn);
  if (!liveHere.length && pending().has(fqn)) return "queued";
  return rs.length ? outcomeOfResults(rs) : "none";
}
/** Outcome across a set of fully qualified names (a class). */
export function lensOutcomeOf(fqns: string[]): ReturnType<typeof lensOutcome> {
  const os = fqns.map(lensOutcome);
  for (const o of ["failed", "queued"] as const) if (os.includes(o)) return o;
  if (os.includes("passed")) return "passed";
  return os.includes("skipped") ? "skipped" : "none";
}
export const testsBusy = () => !!running();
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

/** Navigate to the failing line from the first stack frame with a source location. */
function gotoFailure(r: TestResult) {
  const loc = firstLocation(r.stackTrace);
  if (loc) void openDocument(loc.file, { line: loc.line, column: 1 });
}

// ------------------------------------------------------------------ tree

function outcomeOfResults(rs: TestResult[]): TestResult["outcome"] {
  if (rs.some((r) => r.outcome === "failed")) return "failed";
  return rs.some((r) => r.outcome === "passed") ? "passed" : "skipped";
}

type Outcome = TestResult["outcome"] | "none" | "queued";
/** One test method: discovered in source, reported by a run, or both. Theories have several results. */
interface Leaf {
  fqn: string;
  cls: string;
  method: string;
  file?: string;
  line?: number;
  results: TestResult[];
  /** In the current run and not reported yet. */
  queued?: boolean;
}
interface ClassNode {
  name: string;
  tests: Leaf[];
}
interface Group {
  name: string;
  project?: TestProject;
  classes: ClassNode[];
  leaves: Leaf[];
}

function buildGroup(name: string, project: TestProject | undefined, found: TestCase[], res: TestResult[]): Group {
  const leaves = new Map<string, Leaf>();
  for (const c of found)
    leaves.set(c.fullyQualifiedName, { fqn: c.fullyQualifiedName, cls: c.className, method: c.method, file: c.file, line: c.line, results: [] });
  for (const r of res) {
    const fqn = r.fullyQualifiedName;
    let l = leaves.get(fqn);
    if (!l) {
      // Not seen in source (inherited or generated test): place it by its name.
      const cut = fqn.lastIndexOf(".");
      l = { fqn, cls: cut > 0 ? fqn.slice(0, cut) : "(no class)", method: cut > 0 ? fqn.slice(cut + 1) : fqn, results: [] };
      leaves.set(fqn, l);
    }
    l.results.push(r);
  }
  const waiting = pending();
  for (const l of leaves.values()) l.queued = waiting.has(l.fqn) && !liveFqns().has(l.fqn);
  const byClass = new Map<string, Leaf[]>();
  for (const l of leaves.values()) byClass.set(l.cls, [...(byClass.get(l.cls) ?? []), l]);
  const classes = [...byClass]
    .map(([cls, tests]) => ({ name: cls, tests }))
    .sort((a, b) => a.name.localeCompare(b.name));
  return { name, project, classes, leaves: [...leaves.values()] };
}

const liveFqns = () => new Set(live().map((r) => r.fullyQualifiedName));

/** Stored results with the streamed ones of the running test run laid over them. */
function effectiveResults(): TestResult[] {
  const l = live();
  if (!l.length) return results();
  const over = liveFqns();
  return results()
    .filter((r) => !over.has(r.fullyQualifiedName))
    .concat(l);
}

function outcomeOf(l: Leaf): Outcome {
  if (l.queued) return "queued";
  if (!l.results.length) return "none";
  return outcomeOfResults(l.results);
}
function tally(leaves: Leaf[]) {
  const c = { passed: 0, failed: 0, skipped: 0, none: 0, queued: 0, total: leaves.length, durationMs: 0 };
  for (const l of leaves) {
    c[outcomeOf(l)]++;
    for (const r of l.results) c.durationMs += r.durationMs;
  }
  return c;
}

const glyph = { passed: "✔", failed: "✖", skipped: "○", none: "◇", queued: "◌" } as const;
const TITLE = { passed: "Passed", failed: "Failed", skipped: "Skipped", none: "Not run", queued: "Running…" } as const;

function Tally(props: { leaves: Leaf[] }) {
  const c = () => tally(props.leaves);
  return (
    <span class="test-meta">
      <Show when={c().queued}>
        <span class="t-queued">{c().queued} running</span>{" "}
      </Show>
      <Show when={c().total > c().none + c().queued} fallback={c().queued ? "" : `${c().total}`}>
        <span class="t-passed">{c().passed}</span>/<span class="t-failed">{c().failed}</span>/
        <span class="t-skipped">{c().skipped}</span>
        <Show when={c().none}>
          /<span class="t-none">{c().none}</span>
        </Show>{" "}
        · {formatDuration(c().durationMs)}
      </Show>
    </span>
  );
}

function Detail(props: { r: TestResult }) {
  const r = props.r;
  return (
    <Show when={r.message || r.stackTrace || r.stdOut}>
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
  );
}

export function TestsPanel(props: { workspaceKey: () => string | undefined }) {
  // Re-discover when the workspace changes.
  createEffect(() => {
    const k = props.workspaceKey();
    if (k !== lastRoot) setResults([]);
    lastRoot = k;
    void refreshTests();
  });

  const groups = (): Group[] => {
    const all = effectiveResults();
    const out = projects().map((p) =>
      buildGroup(
        p.name,
        p,
        cases()[p.path] ?? [],
        all.filter((r) => sameName(r.assembly, p.name)),
      ),
    );
    // Results from assemblies that don't match a discovered project name.
    const known = new Set(projects().map((p) => p.name.toLowerCase()));
    for (const a of new Set(all.filter((r) => !known.has(r.assembly.toLowerCase())).map((r) => r.assembly)))
      out.push(
        buildGroup(
          a || "(unknown)",
          undefined,
          [],
          all.filter((r) => r.assembly === a),
        ),
      );
    return out;
  };
  // Search: every space-separated term must appear in the test's full name
  // (namespace.class.method) or one of its case names; case-insensitive.
  const [query, setQuery] = createSignal("");
  const terms = () => query().toLowerCase().split(/\s+/).filter(Boolean);
  const matches = (l: Leaf) => {
    const hay = [l.fqn, ...l.results.map((r) => r.name)].join("\n").toLowerCase();
    return terms().every((t) => hay.includes(t));
  };
  const shown = (): Group[] => {
    if (!terms().length) return groups();
    return groups()
      .map((g) => {
        const classes = g.classes
          .map((c) => ({ ...c, tests: c.tests.filter(matches) }))
          .filter((c) => c.tests.length);
        return { ...g, classes, leaves: classes.flatMap((c) => c.tests) };
      })
      .filter((g) => g.leaves.length);
  };
  // While searching, show every match (ignore collapsed nodes).
  const isCollapsed = (k: string) => !terms().length && collapsed().has(k);
  const toggle = (name: string) =>
    setCollapsed((s) => {
      const n = new Set(s);
      n.has(name) ? n.delete(name) : n.add(name);
      return n;
    });
  const select = (k: string) => setSelected(selected() === k ? null : k);
  const total = () => count(effectiveResults());
  const discovered = () => groups().reduce((n, g) => n + g.leaves.length, 0);

  const leafRow = (g: Group, l: Leaf) => {
    const k = `${g.name}|${l.fqn}`;
    const o = outcomeOf(l);
    const failed = l.results.find((r) => r.outcome === "failed");
    return (
      <>
        <div
          class={`test-row test-item ${o} ${selected() === k ? "sel" : ""}`}
          title={`${l.fqn}${l.file ? "\nDouble-click to open the source" : ""}`}
          onClick={() => {
            select(k);
            if (failed) gotoFailure(failed);
          }}
          onDblClick={() => l.file && void openDocument(l.file, { line: l.line ?? 1, column: 1 })}
        >
          <span class={`test-glyph t-${o}`} title={TITLE[o]}>
            {glyph[o]}
          </span>
          <span class="test-name">{l.method}</span>
          <Show when={l.results.length > 1}>
            <span class="test-meta">{l.results.length} cases</span>
          </Show>
          <Show when={l.results.length}>
            <span class="test-meta">{formatDuration(l.results.reduce((n, r) => n + r.durationMs, 0))}</span>
          </Show>
          <Show when={g.project}>
            <button
              class="test-run"
              disabled={!!running()}
              title="Run this test"
              onClick={(e) => (e.stopPropagation(), void runSingle(g.project!, l.fqn))}
            >
              <Icon name="play" />
            </button>
          </Show>
        </div>
        <Show when={l.results.length === 1 && selected() === k}>
          <Detail r={l.results[0]} />
        </Show>
        <Show when={l.results.length > 1}>
          <For each={l.results}>
            {(r) => (
              <>
                <div
                  class={`test-row test-case ${r.outcome} ${selected() === key(r) ? "sel" : ""}`}
                  title={r.name}
                  onClick={() => {
                    select(key(r));
                    if (r.outcome === "failed") gotoFailure(r);
                  }}
                >
                  <span class={`test-glyph t-${r.outcome}`} title={TITLE[r.outcome]}>
                    {glyph[r.outcome]}
                  </span>
                  <span class="test-name">{shortName(r.name, r.fullyQualifiedName)}</span>
                  <span class="test-meta">{formatDuration(r.durationMs)}</span>
                </div>
                <Show when={selected() === key(r)}>
                  <Detail r={r} />
                </Show>
              </>
            )}
          </For>
        </Show>
      </>
    );
  };

  const classRows = (g: Group, c: ClassNode) => {
    const k = `${g.name}|${c.name}`;
    const cut = c.name.lastIndexOf(".");
    return (
      <>
        <div class="test-row test-class" title={c.name} onClick={() => toggle(k)}>
          <Icon name={isCollapsed(k) ? "chevron-right" : "chevron-down"} class="small" />
          <span class="test-name">
            {c.name.slice(cut + 1)}
            <Show when={cut > 0}>
              <span class="test-ns"> {c.name.slice(0, cut)}</span>
            </Show>
          </span>
          <Tally leaves={c.tests} />
          <Show when={g.project}>
            <button
              class="test-run"
              disabled={!!running()}
              title="Run this class's tests"
              onClick={(e) => (e.stopPropagation(), void runClass(g.project!, c.name))}
            >
              <Icon name="play" />
            </button>
          </Show>
        </div>
        <Show when={!isCollapsed(k)}>
          <For each={c.tests}>{(l) => leafRow(g, l)}</For>
        </Show>
      </>
    );
  };

  return (
    <div class="tests">
      <div class="tests-bar">
        <button class="tests-btn" disabled={!!running()} onClick={() => void runAllTests()} title="Run All Tests (Ctrl+R, A)">
          <Icon name="play" /> Run All
        </button>
        <button class="tests-btn" disabled={!testRunning()} onClick={stop} title="Cancel test run (Shift+F5)">
          <Icon name="square" /> Stop
        </button>
        <button class="tests-btn" disabled={testRunning()} onClick={() => void refreshTests()} title="Rediscover test projects and tests">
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
            <span class="t-skipped">○ {total().skipped}</span> · {total().total} run of {discovered()} ·{" "}
            {formatDuration(total().durationMs)}
          </span>
        </Show>
        <Show when={!testRunning() && total().total === 0 && discovered() > 0 && !status()}>
          <span class="tests-summary">{discovered()} tests · none run yet</span>
        </Show>
        <Show when={status() && !testRunning()}>
          <span class="tests-summary t-skipped">{status()}</span>
        </Show>
      </div>
      <div class="explorer-search tests-search">
        <Icon name="search" />
        <input
          placeholder="Search tests"
          value={query()}
          onInput={(e) => setQuery(e.currentTarget.value)}
          onKeyDown={(e) => e.key === "Escape" && setQuery("")}
        />
        <Show when={query()}>
          <button class="tests-search-clear" title="Clear search (Esc)" onClick={() => setQuery("")}>
            <Icon name="x" />
          </button>
        </Show>
      </div>
      <div class="tests-body">
        <Show
          when={shown().length}
          fallback={
            <div class="placeholder">
              {terms().length && groups().length ? `No tests match "${query()}".` : "No test projects found in this workspace."}
            </div>
          }
        >
          <For each={shown()}>
            {(g) => (
              <>
                <div class="test-row test-project" onClick={() => toggle(g.name)}>
                  <Icon name={isCollapsed(g.name) ? "chevron-right" : "chevron-down"} class="small" />
                  <span class="test-name">{g.name}</span>
                  <span class="test-meta">{g.project?.frameworks.join(", ")}</span>
                  <Show when={g.leaves.length}>
                    <Tally leaves={g.leaves} />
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
                <Show when={!isCollapsed(g.name)}>
                  <Show when={!g.leaves.length}>
                    <div class="test-row test-empty">No tests found in the sources. Run the project to list them.</div>
                  </Show>
                  <For each={g.classes}>{(c) => classRows(g, c)}</For>
                </Show>
              </>
            )}
          </For>
        </Show>
      </div>
    </div>
  );
}
