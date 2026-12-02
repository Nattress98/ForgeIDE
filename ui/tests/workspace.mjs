// End-to-end test: folder workspace explorer + dock layout persistence.
//
// 1. Open a folder holding two solutions (A/, B/) and a loose notes.txt; check the
//    explorer shows the real tree, .sln files expand in place into their projects
//    (both at once), and notes.txt opens an editor tab.
// 2. Resize dock groups with the mouse, close the app gracefully, relaunch on the same
//    WebView2 profile and check the group sizes were restored (a document tab open at
//    close must not disturb them).
//
// Usage (repo root): node ui/tests/workspace.mjs [path/to/forge.exe]
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const exe = path.resolve(process.argv[2] ?? "target/release/forge.exe");
const fixture = path.resolve("spikes/msbuild/modern");
const work = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "forge-ws-")));
const profile = fs.mkdtempSync(path.join(os.tmpdir(), "forge-wv2-"));
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Fixture: A/ and B/ each hold the modern project plus a solution; notes.txt at the root.
for (const d of ["A", "B"]) {
  const dir = path.join(work, d);
  fs.mkdirSync(dir);
  for (const f of ["modern.csproj", "Program.cs"]) fs.copyFileSync(path.join(fixture, f), path.join(dir, f));
  execFileSync("dotnet", ["new", "sln", "--format", "sln", "-n", d], { cwd: dir, stdio: "ignore" });
  execFileSync("dotnet", ["sln", `${d}.sln`, "add", "modern.csproj"], { cwd: dir, stdio: "ignore" });
}
const notes = path.join(work, "notes.txt");
fs.writeFileSync(notes, "hello notes\n");

let failures = 0;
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

/** One launch of the app plus a CDP connection to its page. */
async function launch() {
  const port = 9333 + Math.floor(Math.random() * 500);
  const app = spawn(exe, [], {
    env: {
      ...process.env,
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
      WEBVIEW2_USER_DATA_FOLDER: profile,
    },
    stdio: "ignore",
  });
  let exited = null;
  app.on("exit", (code, signal) => (exited = { code, signal }));
  let ws;
  let nextId = 1;
  const pending = new Map();

  const deadline = Date.now() + 90_000;
  let lastTargets = "port never answered";
  while (!ws) {
    if (Date.now() > deadline) throw new Error(`page did not appear; targets: ${lastTargets}`);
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
      }
    } catch {
      ws = undefined;
    }
    if (!ws) await sleep(250);
  }

  const send = async (method, params = {}) => {
    const id = nextId++;
    const reply = new Promise((r) => pending.set(id, r));
    ws.send(JSON.stringify({ id, method, params }));
    const msg = await reply;
    if (msg.error) throw new Error(`${method}: ${msg.error.message}`);
    return msg.result;
  };
  const evaluate = async (expression) => {
    const r = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? JSON.stringify(r.exceptionDetails));
    return r.result?.value;
  };
  const start = Date.now();
  while (!(await evaluate("!!window.__forgeTest"))) {
    if (Date.now() - start > 15_000) throw new Error("test hooks not available");
    await sleep(100);
  }
  const mouse = (type, x, y) =>
    send("Input.dispatchMouseEvent", { type, x, y, button: "left", buttons: type === "mouseReleased" ? 0 : 1, clickCount: 1 });

  const kill = () => {
    try {
      ws.close();
    } catch {}
    if (process.platform === "win32") {
      try {
        execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" });
      } catch {}
    } else app.kill();
  };
  /** Ask the window to close (WM_CLOSE) so the app saves state on exit. */
  const closeGracefully = async () => {
    try {
      ws.close();
    } catch {}
    if (process.platform === "win32") {
      try {
        execFileSync("taskkill", ["/PID", String(app.pid)], { stdio: "ignore" });
      } catch {}
    } else app.kill("SIGTERM");
    const t = Date.now();
    while (!exited && Date.now() - t < 20_000) await sleep(200);
    if (!exited) {
      kill();
      throw new Error("app did not exit gracefully within 20 s");
    }
    await sleep(1500); // let WebView2 flush the profile
  };
  return { evaluate, mouse, kill, closeGracefully };
}

// ---- explorer helpers (run in the page) ----
const labels = `[...document.querySelectorAll('.explorer .tree-row .tree-label')].map(e => e.textContent)`;
const clickLabel = (label, nth = 0) => `(() => {
  const els = [...document.querySelectorAll('.explorer .tree-row')].filter(r => r.querySelector('.tree-label')?.textContent === ${JSON.stringify(label)});
  if (!els[${nth}]) return false; els[${nth}].click(); return true; })()`;

async function waitUntil(app, what, expr, ms = 8000) {
  const deadline = Date.now() + ms;
  let last;
  while (Date.now() < deadline) {
    last = await app.evaluate(expr);
    if (last) return last;
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${what}; last: ${JSON.stringify(last)}`);
}

/** Rects of every dock group, in a stable (top, left) order. */
const groupRects = (app) =>
  app.evaluate(`[...document.querySelectorAll('.dv-groupview')].map(g => { const r = g.getBoundingClientRect();
    return { x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) }; })
    .sort((a, b) => a.y - b.y || a.x - b.x)`);
const sashes = (app) =>
  app.evaluate(`[...document.querySelectorAll('.dv-sash')].map(s => { const r = s.getBoundingClientRect();
    return { x: r.x + r.width / 2, y: r.y + r.height / 2, w: r.width, h: r.height }; }).filter(s => s.w > 0 && s.h > 0)`);

async function drag(app, from, to) {
  await app.mouse("mouseMoved", from.x, from.y);
  await app.mouse("mousePressed", from.x, from.y);
  for (let i = 1; i <= 10; i++) {
    await app.mouse("mouseMoved", from.x + ((to.x - from.x) * i) / 10, from.y + ((to.y - from.y) * i) / 10);
    await sleep(15);
  }
  await app.mouse("mouseReleased", to.x, to.y);
  await sleep(500);
}

let a1;
let a2;
let before;
try {
  // ================= launch 1: explorer =================
  a1 = await launch();

  await step("folder workspace shows A, B and notes.txt", async () => {
    await a1.evaluate(`window.__forgeTest.openWorkspace(${JSON.stringify(work)})`);
    await waitUntil(a1, "root entries", `(() => { const l = ${labels}; return ['A','B','notes.txt'].every(x => l.includes(x)); })()`);
  });

  await step("expanding A then clicking A.sln shows its project node", async () => {
    assert(await a1.evaluate(clickLabel("A")), "A row not found");
    await waitUntil(a1, "A.sln", `${labels}.includes('A.sln')`);
    assert(await a1.evaluate(clickLabel("A.sln")), "A.sln row not found");
    await waitUntil(a1, "project node under A.sln", `document.querySelectorAll('.explorer .node-project').length >= 1`);
  });

  await step("both solutions can be expanded at once", async () => {
    assert(await a1.evaluate(clickLabel("B")), "B row not found");
    await waitUntil(a1, "B.sln", `${labels}.includes('B.sln')`);
    assert(await a1.evaluate(clickLabel("B.sln")), "B.sln row not found");
    await waitUntil(a1, "two project nodes", `document.querySelectorAll('.explorer .node-project').length >= 2`);
    const l = await a1.evaluate(labels);
    assert(l.includes("A.sln") && l.includes("B.sln"), `labels: ${l.join(",")}`);
  });

  await step("opening notes.txt opens an editor tab", async () => {
    assert(await a1.evaluate(clickLabel("notes.txt")), "notes.txt row not found");
    await waitUntil(a1, "notes.txt document state", `window.__forgeTest.docs.state(${JSON.stringify(notes)})`);
    await waitUntil(a1, "doc tab", `window.__forgeTest.dock.panels().some(p => p.id.startsWith('doc:'))`);
  });

  // ================= layout persistence =================
  let after;
  await step("resize dock groups with the mouse", async () => {
    await sleep(1000);
    before = await groupRects(a1);
    const s = await sashes(a1);
    const vert = s.filter((x) => x.h > x.w); // vertical bar -> changes a width
    const horiz = s.filter((x) => x.w > x.h); // horizontal bar -> changes a height
    assert(vert.length || horiz.length, `no sashes found (groups: ${JSON.stringify(before)})`);
    if (vert.length) await drag(a1, vert[0], { x: vert[0].x + 70, y: vert[0].y });
    const mid = await groupRects(a1);
    const s2 = await sashes(a1);
    const h2 = s2.filter((x) => x.w > x.h);
    if (h2.length) await drag(a1, h2[h2.length - 1], { x: h2[h2.length - 1].x, y: h2[h2.length - 1].y - 60 });
    after = await groupRects(a1);
    assert(JSON.stringify(after) !== JSON.stringify(before), `drag changed nothing: ${JSON.stringify(before)}`);
    console.log(`      before ${JSON.stringify(before)}\n      after  ${JSON.stringify(after)}`);
    console.log(`      panels ${await a1.evaluate(`JSON.stringify(window.__forgeTest.dock.panels())`)}`);
    await sleep(1000); // let the layout save
    console.log(`      layout at close ${await a1.evaluate(`localStorage.getItem('forge.layout.v4')`)}`);
  });

  await step("graceful close", () => a1.closeGracefully());

  // ================= launch 2: restored sizes =================
  a2 = await launch();
  await step("group sizes restored within 4 px after relaunch", async () => {
    assert(after, "no recorded sizes (resize step failed)");
    await sleep(2500);
    const now = await groupRects(a2);
    const docsOpen = await a2.evaluate(`window.__forgeTest.dock.panels().filter(p => p.id.startsWith('doc:')).length`);
    // Documents aren't restored, so compare only the non-document chrome: same group count.
    console.log(`      restored ${JSON.stringify(now)} (doc panels: ${docsOpen})`);
    console.log(`      panels ${await a2.evaluate(`JSON.stringify(window.__forgeTest.dock.panels())`)}`);
    console.log(`      saved layout ${await a2.evaluate(`(() => { const k = Object.keys(localStorage).filter(k => /layout/i.test(k)); return k.map(x => x + '=' + localStorage.getItem(x)).join('\\n').slice(0, 1500); })()`)}`);
    assert(now.length >= 1, "no groups after relaunch");
    // Match each recorded group to the restored group nearest in position, compare sizes.
    const bad = [];
    for (const r of after) {
      const m = now.find((n) => Math.abs(n.x - r.x) <= 4 && Math.abs(n.y - r.y) <= 4);
      if (!m) bad.push(`no group near (${r.x},${r.y})`);
      else if (Math.abs(m.w - r.w) > 4 || Math.abs(m.h - r.h) > 4) bad.push(`group (${r.x},${r.y}) ${r.w}x${r.h} -> ${m.w}x${m.h}`);
    }
    assert(!bad.length, bad.join("; "));
  });
} catch (e) {
  failures++;
  console.log(`FAIL  harness: ${e.message}`);
} finally {
  a1?.kill();
  a2?.kill();
  await sleep(500);
  fs.rmSync(work, { recursive: true, force: true });
  try {
    fs.rmSync(profile, { recursive: true, force: true });
  } catch {}
}
console.log(failures ? `\n${failures} failure(s)` : "\nall workspace checks passed");
process.exit(failures ? 1 : 0);
