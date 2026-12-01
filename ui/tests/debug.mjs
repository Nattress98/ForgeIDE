// End-to-end debugger check against the real netcoredbg (Windows/WebView2).
// Uses its own Forge data dir (FORGE_DATA_DIR) and WebView2 profile, so the
// netcoredbg download never touches the user's profile.
//
// Usage (repo root): node ui/tests/debug.mjs [out-dir-for-screenshots]
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const shots = process.argv[2] ?? os.tmpdir();
const exe = path.resolve(process.env.FORGE_EXE ?? "target/release/forge.exe");
const dataDir = process.env.FORGE_DATA_DIR ?? path.join(os.homedir(), "AppData", "Local", "ForgeDev", "e2e-data");
const port = 9333 + Math.floor(Math.random() * 500);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const ws = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "forge-dbg-")));
const programText = `namespace Demo;

public static class Program
{
    public static int Main()
    {
        int count = 41;
        string name = "Forge";
        count++; // BREAK
        int result = count * 2; // AFTER
        Console.WriteLine($"{name} {result}");
        return 0;
    }
}
`;
const lineOf = (m) => programText.split("\n").findIndex((l) => l.includes(m)) + 1;
fs.writeFileSync(
  path.join(ws, "Demo.csproj"),
  `<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework><Nullable>enable</Nullable><ImplicitUsings>enable</ImplicitUsings></PropertyGroup></Project>`,
);
fs.writeFileSync(path.join(ws, "Program.cs"), programText);
const csproj = path.join(ws, "Demo.csproj");
const program = path.join(ws, "Program.cs");
const breakLine = lineOf("// BREAK");
const afterLine = lineOf("// AFTER");

fs.mkdirSync(dataDir, { recursive: true });
const app = spawn(exe, [], {
  env: {
    ...process.env,
    FORGE_DATA_DIR: dataDir,
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
    WEBVIEW2_USER_DATA_FOLDER: fs.mkdtempSync(path.join(os.tmpdir(), "forge-wv2-")),
  },
  stdio: "ignore",
});

let sock;
let nextId = 1;
const pending = new Map();
const send = (method, params = {}) => {
  const id = nextId++;
  const p = new Promise((r) => pending.set(id, r));
  sock.send(JSON.stringify({ id, method, params }));
  return p;
};
const evaluate = async (expression) => {
  const msg = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
  if (msg.result?.exceptionDetails) throw new Error(msg.result.exceptionDetails.exception?.description);
  return msg.result?.result?.value;
};
const shot = async (name) => {
  const s = await send("Page.captureScreenshot", { format: "png" });
  const f = path.join(shots, name);
  fs.writeFileSync(f, Buffer.from(s.result.data, "base64"));
  console.log(`      screenshot ${f}`);
};
let failures = 0;
const consoleLog = [];
const step = async (name, fn) => {
  const t0 = Date.now();
  try {
    await fn();
    console.log(`PASS  ${name} (${Date.now() - t0} ms)`);
  } catch (e) {
    failures++;
    console.log(`FAIL  ${name}: ${e.message}`);
  }
};
const assert = (c, m) => {
  if (!c) throw new Error(m);
};
const waitFor = async (what, expr, ms) => {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    const v = await evaluate(expr);
    if (v) return v;
    await sleep(250);
  }
  throw new Error(`timed out waiting for ${what}`);
};
const state = () => evaluate("window.__forgeTest.debug.state()");
const waitPaused = (what, pred = "true") =>
  waitFor(what, `(s => s.state === 'paused' && s.frame && ${pred.replace(/\bs\b/g, "s")} && s)(window.__forgeTest.debug.state())`, 90_000);

try {
  const deadline = Date.now() + 30_000;
  while (!sock && Date.now() < deadline) {
    try {
      const pages = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
      const page = pages.find((p) => p.type === "page" && /tauri\.localhost/.test(p.url));
      if (page) {
        sock = new WebSocket(page.webSocketDebuggerUrl);
        await new Promise((res, rej) => ((sock.onopen = res), (sock.onerror = rej)));
        sock.onmessage = (m) => {
          const msg = JSON.parse(m.data);
          if (msg.method === "Runtime.consoleAPICalled" && ["error", "warning"].includes(msg.params.type)) {
            consoleLog.push(`[${msg.params.type}] ${msg.params.args.map((x) => x.value ?? x.description).join(" ")}`.slice(0, 400));
          } else if (msg.method === "Runtime.exceptionThrown") {
            consoleLog.push(`[exception] ${msg.params.exceptionDetails.exception?.description ?? msg.params.exceptionDetails.text}`.slice(0, 600));
          }
          pending.get(msg.id)?.(msg);
          pending.delete(msg.id);
        };
      }
    } catch {}
    if (!sock) await sleep(250);
  }
  await waitFor("test hooks", "!!window.__forgeTest", 15_000);
  await send("Runtime.enable");
  const key = async (k, code, vk, modifiers = 0) => {
    await send("Input.dispatchKeyEvent", { type: "rawKeyDown", modifiers, key: k, code, windowsVirtualKeyCode: vk });
    await send("Input.dispatchKeyEvent", { type: "keyUp", modifiers, key: k, code, windowsVirtualKeyCode: vk });
  };

  await step("open the project and the file; set a breakpoint", async () => {
    await evaluate(`window.__forgeTest.openWorkspace(${JSON.stringify(ws)})`);
    await evaluate(`window.__forgeTest.openDocument(${JSON.stringify(program)})`);
    await waitFor("editor", "!!document.querySelector('.monaco-editor .view-lines')", 15_000);
    await evaluate(`window.__forgeTest.debug.setBreakpoints(${JSON.stringify(program)}, [${breakLine}])`);
    const s = await state();
    assert(s.breakpointGlyphs === 1, `breakpoint glyphs: ${s.breakpointGlyphs}`);
  });

  await step(`start debugging: stops at line ${breakLine} with the highlight`, async () => {
    // First run may download netcoredbg into the test data dir.
    await evaluate(`window.__forgeTest.debug.start(${JSON.stringify(csproj)})`);
    const s = await waitPaused("paused at breakpoint", "s.stop && s.stop.reason === 'breakpoint'");
    assert(s.frame.line === breakLine, `stopped at line ${s.frame.line}, expected ${breakLine}`);
    assert(s.frame.path.toLowerCase().endsWith("program.cs"), s.frame.path);
    await waitFor("highlight", "window.__forgeTest.debug.state().highlighted", 10_000);
    const s2 = await state();
    assert(s2.current?.line === breakLine, `current line ${JSON.stringify(s2.current)}`);
    assert(s2.glyph, "no current-line arrow glyph");
    assert(s2.label === `Paused at Program.cs:${breakLine}`, `status label: ${s2.label}`);
    await shot("dbg-paused.png");
  });

  await step("Locals shows count = 41 and name = \"Forge\"", async () => {
    const rows = await waitFor(
      "locals",
      `(r => r.some(x => x.name === 'count') && r)(window.__forgeTest.debug.locals())`,
      15_000,
    );
    const by = Object.fromEntries(rows.map((r) => [r.name, r.value]));
    assert(by.count === "41", `count = ${by.count}`);
    assert(by.name?.replace(/"/g, "") === "Forge", `name = ${by.name}`);
  });

  await step("Watch evaluates count + 1 = 42", async () => {
    await evaluate(`window.__forgeTest.debug.addWatch("count + 1")`);
    const r = await evaluate("window.__forgeTest.debug.watchResults()['count + 1']");
    assert(r === "42", `watch = ${r}`);
  });

  await step("F10 (real key input) steps to the next line", async () => {
    await evaluate(`window.__forgeTest.docs.at(${JSON.stringify(program)}, 1, 1)`); // focus the editor
    await key("F10", "F10", 121);
    const s = await waitPaused("paused after F10", `s.frame.line === ${afterLine}`);
    assert(s.stop.reason === "step", `reason ${s.stop.reason}`);
    const rows = await waitFor("locals", `(r => r.some(x => x.name === 'count' && x.value === '42') && r)(window.__forgeTest.debug.locals())`, 15_000);
    assert(rows.length >= 2, "locals after step");
    await shot("dbg-stepped.png");
  });

  await step("continue runs to completion: exit code 0, session ends", async () => {
    await key("F5", "F5", 116);
    const s = await waitFor("session end", "(s => s.state === 'idle' && s.exitCode !== null && s)(window.__forgeTest.debug.state())", 60_000);
    assert(s.exitCode === 0, `exit code ${s.exitCode}`);
    assert(!s.highlighted, "highlight should be cleared");
    const lines = await evaluate("window.__forgeTest.build.lines()");
    assert(lines.some((l) => l.includes("Forge 84")), `program output missing in Output: ${JSON.stringify(lines.slice(-8))}`);
    await shot("dbg-finished.png");
  });
} catch (e) {
  failures++;
  console.log(`FAIL  harness: ${e.stack ?? e.message}`);
} finally {
  if (consoleLog.length) console.log(`page console (${consoleLog.length}):\n  ${consoleLog.slice(0, 10).join("\n  ")}`);
  try {
    sock?.close();
  } catch {}
  app.kill();
  spawn("taskkill", ["/F", "/T", "/PID", String(app.pid)], { stdio: "ignore" });
}
console.log(failures ? `${failures} step(s) failed` : "all steps passed");
process.exit(failures ? 1 : 0);
