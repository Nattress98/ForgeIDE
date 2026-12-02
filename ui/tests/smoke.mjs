// End-to-end smoke test of the real Forge app (Windows/WebView2 for now).
//
// Launches the release binary with the WebView2 DevTools port open, drives the
// page over the Chrome DevTools Protocol, and checks brief §6 behaviour:
// workspace load, open document, clean external change -> reload, dirty
// external change -> conflict (buffer untouched), keep-local + save, delete.
//
// Usage (repo root): node ui/tests/smoke.mjs [path/to/forge.exe]
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const exe = path.resolve(process.argv[2] ?? "target/release/forge.exe");
const port = 9333 + Math.floor(Math.random() * 500);
const fixture = path.resolve("spikes/msbuild/modern");
const work = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "forge-smoke-")));
for (const f of fs.readdirSync(fixture)) {
  if (fs.statSync(path.join(fixture, f)).isFile()) fs.copyFileSync(path.join(fixture, f), path.join(work, f));
}
const file = path.join(work, "Program.cs");
const lf = (s) => s.replace(/\r\n/g, "\n");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const wv2Dir = fs.mkdtempSync(path.join(os.tmpdir(), "forge-wv2-"));
const app = spawn(exe, [], {
  env: {
    ...process.env,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    // Own WebView2 profile: works alongside a running Forge and isolates
    // tests from saved layouts.
    WEBVIEW2_USER_DATA_FOLDER: wv2Dir,
  },
  // Forge's own output goes to the job log so CI failures are diagnosable.
  stdio: ["ignore", "inherit", "inherit"],
});

let ws;
let nextId = 1;
const pending = new Map();
let failures = 0;

let exited = null;
app.on("exit", (code, signal) => (exited = { code, signal }));

async function connect() {
  // Cold WebView2 start on a fresh CI runner can be slow.
  const deadline = Date.now() + 90_000;
  let lastTargets = "port never answered";
  while (Date.now() < deadline) {
    if (exited) throw new Error(`Forge exited before its page appeared: ${JSON.stringify(exited)}`);
    try {
      const pages = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
      lastTargets = JSON.stringify(pages.map((p) => `${p.type} ${p.url}`));
      const page = pages.find((p) => p.type === "page" && /tauri\.localhost/.test(p.url));
      if (page) {
        ws = new WebSocket(page.webSocketDebuggerUrl);
        await new Promise((res, rej) => ((ws.onopen = res), (ws.onerror = rej)));
        ws.onmessage = (m) => {
          const msg = JSON.parse(m.data);
          pending.get(msg.id)?.(msg);
          pending.delete(msg.id);
        };
        return;
      }
    } catch {}
    await sleep(250);
  }
  // Chromium writes DevToolsActivePort into the profile when the debug server starts.
  const profile = fs.readdirSync(wv2Dir, { recursive: true }).filter((f) => /DevToolsActivePort|Local State$/.test(f));
  throw new Error(`Forge page did not appear on the DevTools port ${port}; targets: ${lastTargets}; profile files: ${JSON.stringify(profile)}`);
}

async function evaluate(expression) {
  const id = nextId++;
  const reply = new Promise((r) => pending.set(id, r));
  ws.send(JSON.stringify({ id, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
  const msg = await reply;
  if (msg.result?.exceptionDetails) {
    throw new Error(msg.result.exceptionDetails.exception?.description ?? JSON.stringify(msg.result.exceptionDetails));
  }
  return msg.result?.result?.value;
}

const state = () => evaluate(`window.__forgeTest.docs.state(${JSON.stringify(file)})`);

async function waitFor(what, pred, ms = 8000) {
  const deadline = Date.now() + ms;
  let last;
  while (Date.now() < deadline) {
    last = await state();
    if (last && pred(last)) return last;
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${what}; last state: ${JSON.stringify(last)}`);
}

async function step(name, fn) {
  const t0 = Date.now();
  try {
    await fn();
    console.log(`PASS  ${name} (${Date.now() - t0} ms)`);
  } catch (e) {
    failures++;
    console.log(`FAIL  ${name}: ${e.message}`);
  }
}

function assert(cond, msg) {
  if (!cond) throw new Error(msg);
}

try {
  await connect();
  const start = Date.now();
  while (!(await evaluate("!!window.__forgeTest"))) {
    if (Date.now() - start > 15_000) throw new Error("test hooks not available");
    await sleep(100);
  }

  await step("open folder workspace shows the folder and picks the project as startup", async () => {
    const wsDto = await evaluate(`window.__forgeTest.openWorkspace(${JSON.stringify(work)})`);
    assert(wsDto.tree.kind === "dir", `expected a folder root: ${JSON.stringify(wsDto.tree)}`);
    assert(/modern\.csproj$/i.test(wsDto.startup ?? ""), `unexpected startup: ${wsDto.startup}`);
  });

  await step("open document shows file content", async () => {
    await evaluate(`window.__forgeTest.openDocument(${JSON.stringify(file)})`);
    const s = await state();
    assert(s && s.text === lf(fs.readFileSync(file, "utf8")).replace(/^﻿/, ""), "text mismatch");
    assert(!s.dirty, "should be clean");
  });

  await step("clean buffer reloads on external change (e.g. Claude edit)", async () => {
    const next = lf(fs.readFileSync(file, "utf8")) + "// added externally\n";
    fs.writeFileSync(file, next);
    await waitFor("reload", (s) => s.text === next.replace(/^﻿/, "") && !s.dirty);
  });

  await step("dirty buffer + external change -> conflict, buffer untouched", async () => {
    await evaluate(`window.__forgeTest.docs.type(${JSON.stringify(file)}, "// my unsaved edit\\n")`);
    const mine = (await state()).text;
    assert((await state()).dirty, "typing should mark dirty");
    fs.writeFileSync(file, "// someone else's version\n");
    const s = await waitFor("conflict", (s) => s.conflict);
    assert(s.text === mine, "buffer must not change on conflict");
  });

  await step("keep my changes + save writes the buffer to disk", async () => {
    await evaluate(`window.__forgeTest.docs.keepLocal(${JSON.stringify(file)})`);
    await evaluate(`window.__forgeTest.docs.save(${JSON.stringify(file)})`);
    const s = await state();
    assert(!s.dirty && !s.conflict, `state after save: ${JSON.stringify(s)}`);
    assert(lf(fs.readFileSync(file, "utf8")).replace(/^﻿/, "") === s.text, "disk != buffer after save");
  });

  const project = path.join(work, "modern.csproj");
  const build = () => evaluate(`window.__forgeTest.build.build(${JSON.stringify(project)})`);

  await step("build succeeds with no errors", async () => {
    const r = await build();
    const errors = r.diagnostics.filter((d) => d.severity === "Error");
    assert(r.success && errors.length === 0, `build result: ${JSON.stringify(r).slice(0, 500)}`);
  });

  await step("run streams program output and exits 0", async () => {
    const r = await evaluate(`window.__forgeTest.build.run(${JSON.stringify(project)})`);
    const lines = await evaluate("window.__forgeTest.build.lines()");
    assert(lines.some((l) => l.includes("Hello, World!")), `output: ${JSON.stringify(lines.slice(-10))}`);
    assert(r.exitCode === 0, `exit code ${r.exitCode}`);
  });

  await step("compile error -> Problems entry on the right file + editor marker", async () => {
    await evaluate(`window.__forgeTest.docs.type(${JSON.stringify(file)}, "int broken = \\"oops\\";\\n")`);
    await evaluate(`window.__forgeTest.docs.save(${JSON.stringify(file)})`);
    const r = await build();
    const err = r.diagnostics.find((d) => d.severity === "Error" && d.code === "CS0029");
    assert(!r.success && err, `expected CS0029: ${JSON.stringify(r.diagnostics).slice(0, 500)}`);
    assert(err.file && path.basename(err.file) === "Program.cs" && err.range?.[0] > 0, `location: ${JSON.stringify(err)}`);
    const markers = await evaluate(`window.__forgeTest.docs.markers(${JSON.stringify(file)})`);
    assert(markers > 0, "no editor marker for the error");
  });

  await step("external delete keeps the buffer and flags deleted", async () => {
    const before = (await state()).text;
    fs.unlinkSync(file);
    const s = await waitFor("deleted flag", (s) => s.deleted);
    assert(s.text === before, "buffer changed on delete");
  });
} catch (e) {
  failures++;
  console.log(`FAIL  harness: ${e.message}`);
} finally {
  try {
    ws?.close();
  } catch {}
  if (process.platform === "win32") {
    try {
      execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" });
    } catch {}
  } else {
    app.kill();
  }
  fs.rmSync(work, { recursive: true, force: true });
}
console.log(failures ? `\n${failures} failure(s)` : "\nall smoke checks passed");
process.exit(failures ? 1 : 0);
