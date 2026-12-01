// Visual check: launch Forge, optionally open a workspace and a file, and
// save a screenshot of the page (Windows/WebView2, via the DevTools protocol).
//
// Usage (repo root):
//   node ui/tests/screenshot.mjs <out.png> [workspace] [file-to-open] [theme]
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const [out = "forge.png", workspace, file, themeName] = process.argv.slice(2);
const exe = path.resolve(process.env.FORGE_EXE ?? "target/release/forge.exe");
const port = 9333 + Math.floor(Math.random() * 500);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const app = spawn(exe, [], {
  env: {
    ...process.env,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    // Own WebView2 profile: works alongside a running Forge and isolates
    // tests from saved layouts.
    WEBVIEW2_USER_DATA_FOLDER: fs.mkdtempSync(path.join(os.tmpdir(), "forge-wv2-")),
  },
  stdio: "ignore",
});

let ws;
let nextId = 1;
const pending = new Map();
const send = (method, params = {}) => {
  const id = nextId++;
  const p = new Promise((r) => pending.set(id, r));
  ws.send(JSON.stringify({ id, method, params }));
  return p;
};
const evaluate = async (expression) => {
  const msg = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (msg.result?.exceptionDetails) throw new Error(msg.result.exceptionDetails.exception?.description);
  return msg.result?.result?.value;
};

try {
  const deadline = Date.now() + 30_000;
  while (!ws && Date.now() < deadline) {
    try {
      const pages = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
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
    } catch {}
    if (!ws) await sleep(250);
  }
  while (!(await evaluate("!!window.__forgeTest"))) await sleep(100);
  if (themeName) await evaluate(`document.documentElement.dataset.theme !== ${JSON.stringify(themeName)} && document.querySelector('.topbar-right .icon-btn[title^="Toggle"]').click()`);
  if (workspace) await evaluate(`window.__forgeTest.openWorkspace(${JSON.stringify(path.resolve(workspace))})`);
  if (file) await evaluate(`window.__forgeTest.openDocument(${JSON.stringify(path.resolve(file))})`);
  if (process.env.SHOT_EVAL) console.log(JSON.stringify(await evaluate(process.env.SHOT_EVAL)));
  if (process.env.SHOT_CLAUDE) {
    await evaluate("document.querySelector('.claude-hint button')?.click()");
    await sleep(9000);
  }
  await sleep(2500);
  const shot = await send("Page.captureScreenshot", { format: "png" });
  fs.writeFileSync(out, Buffer.from(shot.result.data, "base64"));
  console.log(`saved ${out}`);
} finally {
  ws?.close();
  try {
    execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" });
  } catch {}
}
process.exit(0);
