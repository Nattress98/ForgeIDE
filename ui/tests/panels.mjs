// End-to-end test of panel behaviour: moving/closing documents and panels, and
// that a shell terminal survives a move. Same harness as smoke.mjs.
//
// Usage (repo root): node ui/tests/panels.mjs [path/to/forge.exe]
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const exe = path.resolve(process.argv[2] ?? "target/release/forge.exe");
const port = 9333 + Math.floor(Math.random() * 500);
const fixture = path.resolve("spikes/msbuild/modern");
const work = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "forge-panels-")));
for (const f of fs.readdirSync(fixture)) {
  if (fs.statSync(path.join(fixture, f)).isFile()) fs.copyFileSync(path.join(fixture, f), path.join(work, f));
}
const file = path.join(work, "Program.cs");
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const app = spawn(exe, [], {
  env: {
    ...process.env,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    WEBVIEW2_USER_DATA_FOLDER: fs.mkdtempSync(path.join(os.tmpdir(), "forge-wv2-")),
    FORGE_DATA_DIR: fs.mkdtempSync(path.join(os.tmpdir(), "forge-data-")),
  },
  stdio: "ignore",
});

let ws;
let nextId = 1;
const pending = new Map();
let failures = 0;
let dragData;

async function connect() {
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    try {
      const pages = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
      const page = pages.find((p) => p.type === "page" && /tauri\.localhost/.test(p.url));
      if (page) {
        ws = new WebSocket(page.webSocketDebuggerUrl);
        await new Promise((res, rej) => ((ws.onopen = res), (ws.onerror = rej)));
        ws.onmessage = (m) => {
          const msg = JSON.parse(m.data);
          if (msg.method === "Input.dragIntercepted") dragData = msg.params.data;
          pending.get(msg.id)?.(msg);
          pending.delete(msg.id);
        };
        return;
      }
    } catch {}
    await sleep(250);
  }
  throw new Error("Forge page did not appear on the DevTools port");
}

async function cdp(method, params = {}) {
  const id = nextId++;
  const reply = new Promise((r) => pending.set(id, r));
  ws.send(JSON.stringify({ id, method, params }));
  return reply;
}

async function evaluate(expression) {
  const msg = await cdp("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (msg.result?.exceptionDetails) {
    throw new Error(msg.result.exceptionDetails.exception?.description ?? JSON.stringify(msg.result.exceptionDetails));
  }
  return msg.result?.result?.value;
}

const T = "window.__forgeTest";
const state = () => evaluate(`${T}.docs.state(${JSON.stringify(file)})`);
const has = (id) => evaluate(`${T}.dock.has(${JSON.stringify(id)})`);
const groupOf = async (id) => (await evaluate(`${T}.dock.panels()`)).find((p) => p.id === id)?.group;
const docPanelId = () => evaluate(`${T}.dock.panels().find((p) => p.id.startsWith("doc:"))?.id`);

async function waitFor(what, pred, ms = 8000) {
  const deadline = Date.now() + ms;
  let last;
  while (Date.now() < deadline) {
    last = await pred();
    if (last) return last;
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${what}`);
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

const lf = (s) => s.replace(/\r\n/g, "\n").replace(/^﻿/, "");

try {
  await connect();
  const start = Date.now();
  while (!(await evaluate("!!window.__forgeTest"))) {
    if (Date.now() - start > 15_000) throw new Error("test hooks not available");
    await sleep(100);
  }
  await evaluate(`${T}.openWorkspace(${JSON.stringify(work)})`);

  await step("document move: split right and back keeps the document alive and in sync", async () => {
    await evaluate(`${T}.openDocument(${JSON.stringify(file)})`);
    await evaluate(`${T}.docs.type(${JSON.stringify(file)}, "// moved edit\\n")`);
    const before = await state();
    assert(before.dirty, "should be dirty after typing");
    const id = await docPanelId();
    const g0 = await groupOf(id);
    await evaluate(`${T}.dock.splitRight(${JSON.stringify(id)})`);
    await sleep(500);
    assert((await groupOf(id)) !== g0, "panel did not move to a new group");
    let s = await state();
    assert(s && s.text === before.text && s.dirty, `document lost after split: ${JSON.stringify(s)?.slice(0, 200)}`);
    // Typing still syncs: a clean round-trip through save proves the core buffer matches.
    await evaluate(`${T}.docs.type(${JSON.stringify(file)}, "// after split\\n")`);
    await evaluate(`${T}.dock.moveInto(${JSON.stringify(id)}, "welcome")`).catch(() => {});
    await sleep(500);
    s = await state();
    assert(s && s.text.endsWith("// after split\n"), "text lost after second move");
    await evaluate(`${T}.docs.save(${JSON.stringify(file)})`);
    s = await state();
    assert(!s.dirty, "should be clean after save");
    assert(lf(fs.readFileSync(file, "utf8")) === s.text, "disk != buffer after move + save");
    const hasEditor = await evaluate(`!!${T}.docs.find(${JSON.stringify(file)}).editors.size`);
    assert(hasEditor, "no live editor for the moved document");
  });

  await step("document close: clean close then reopen", async () => {
    const id = await docPanelId();
    await evaluate(`${T}.dock.close(${JSON.stringify(id)})`);
    await waitFor("document closed", async () => !(await state()));
    await evaluate(`${T}.openDocument(${JSON.stringify(file)})`);
    const s = await state();
    assert(s && !s.dirty && s.text.includes("// after split"), "reopened document wrong");
    const nid = await docPanelId();
    assert(nid, "no panel after reopen");
  });

  await step("side panels: close Output and Problems, reopen via showPanel", async () => {
    for (const id of ["output", "problems", "solution", "welcome"]) {
      await evaluate(`${T}.dock.close(${JSON.stringify(id)})`);
      assert(!(await has(id)), `${id} still present after close`);
      await evaluate(`${T}.showPanel(${JSON.stringify(id)})`);
      assert(await has(id), `${id} not reopened`);
    }
  });

  await step("shell terminal survives a move and echoes exactly once", async () => {
    await evaluate(`${T}.showPanel("terminal")`);
    const rows = () => evaluate(`document.querySelector(".term-panel:not(.claude-panel) .xterm-rows")?.innerText ?? ""`);
    await waitFor("shell prompt", async () => (await rows()).trim().length > 0, 15_000);
    await evaluate(`${T}.dock.splitRight("terminal")`);
    await sleep(800);
    await evaluate(`document.querySelector(".term-panel:not(.claude-panel) .xterm-helper-textarea")?.focus()`);
    await cdp("Input.insertText", { text: "echo zq9" });
    for (const type of ["rawKeyDown", "keyUp"]) {
      await cdp("Input.dispatchKeyEvent", { type, key: "Enter", code: "Enter", windowsVirtualKeyCode: 13, text: type === "rawKeyDown" ? "\r" : undefined });
    }
    const out = await waitFor("echo output", async () => {
      const lines = (await rows()).split("\n").map((l) => l.trim());
      return lines.includes("zq9") ? lines : null;
    });
    assert(out.filter((l) => l === "zq9").length === 1, `output not exactly once: ${JSON.stringify(out.slice(-6))}`);
    assert(out.some((l) => l.endsWith("echo zq9")), `typed command garbled (duplicate subscriptions?): ${JSON.stringify(out.slice(-6))}`);
  });

  await step("real mouse drag of a tab onto a group's right edge splits the group", async () => {
    await evaluate(`${T}.openDocument(${JSON.stringify(file)})`);
    const id = await docPanelId();
    // Make sure the group holds another panel so a split is meaningful.
    await evaluate(`${T}.dock.moveInto(${JSON.stringify(id)}, "welcome")`);
    await sleep(500);
    const g0 = await groupOf(id);
    const rect = (js) => evaluate(`(() => { const e = ${js}; if (!e) return null; const r = e.getBoundingClientRect(); return { x: r.x, y: r.y, w: r.width, h: r.height }; })()`);
    const tab = await rect(`[...document.querySelectorAll(".doc-tab")].find((t) => t.textContent.includes("Program.cs"))`);
    const grp = await rect(`document.querySelector(".doc-panel")?.closest(".dv-groupview")`);
    assert(tab && grp, "tab or group not found");
    const from = { x: tab.x + tab.w / 2, y: tab.y + tab.h / 2 };
    const to = { x: grp.x + grp.w - 12, y: grp.y + grp.h / 2 };
    dragData = undefined;
    await cdp("Input.setInterceptDrags", { enabled: true });
    const mouse = (type, p, extra = {}) =>
      cdp("Input.dispatchMouseEvent", { type, x: p.x, y: p.y, button: "left", buttons: 1, clickCount: 1, ...extra });
    await mouse("mouseMoved", from, { button: "none", buttons: 0 });
    await mouse("mousePressed", from);
    for (let i = 1; i <= 8; i++) await mouse("mouseMoved", { x: from.x + 4 * i, y: from.y + 2 * i });
    await waitFor("drag intercepted", async () => dragData, 3000);
    for (const type of ["dragEnter", "dragOver", "dragOver"]) {
      await cdp("Input.dispatchDragEvent", { type, x: to.x, y: to.y, data: dragData, modifiers: 0 });
      await sleep(150);
    }
    const overlay = await evaluate(`!!document.querySelector(".dv-drop-target-dropzone .dv-drop-target-selection, .dv-drop-target-anchor")`);
    await cdp("Input.dispatchDragEvent", { type: "drop", x: to.x, y: to.y, data: dragData, modifiers: 0 });
    await mouse("mouseReleased", to);
    await cdp("Input.setInterceptDrags", { enabled: false });
    await sleep(500);
    assert(overlay, "no drop overlay shown while dragging");
    assert((await groupOf(id)) !== g0, "tab was not moved into a new group by the drag");
    const s = await state();
    assert(s && s.text.length > 0, "document lost after drag");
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
console.log(failures ? `\n${failures} failure(s)` : "\nall panel checks passed");
process.exit(failures ? 1 : 0);
