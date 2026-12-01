// End-to-end IntelliSense check against the real Roslyn language server
// (Windows/WebView2). Uses its own Forge data dir (FORGE_DATA_DIR), so licence
// consent recorded by the test never touches the user's profile.
//
// Usage (repo root): node ui/tests/intellisense.mjs [out-dir-for-screenshots]
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const shots = process.argv[2] ?? os.tmpdir();
const exe = path.resolve(process.env.FORGE_EXE ?? "target/release/forge.exe");
const dataDir = process.env.FORGE_DATA_DIR ?? path.join(os.homedir(), "AppData", "Local", "ForgeDev", "e2e-data");
const port = 9333 + Math.floor(Math.random() * 500);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Two-project solution: App references Lib.
const ws = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "forge-is-")));
const write = (rel, text) => {
  fs.mkdirSync(path.dirname(path.join(ws, rel)), { recursive: true });
  fs.writeFileSync(path.join(ws, rel), text);
};
write("Lib/Lib.csproj", `<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net10.0</TargetFramework><Nullable>enable</Nullable></PropertyGroup></Project>`);
write(
  "Lib/Greeter.cs",
  `namespace Lib;

/// <summary>Greets people.</summary>
public interface IGreeter { string Greet(string name); }

public enum Tone { Plain, Excited }

public readonly record struct Greeting(string Text, Tone Tone);

public sealed class Greeter : IGreeter
{
    public const string Default = "World";
    public static int Count { get; private set; }

    public string Greet(string name)
    {
        Count++;
        return $"Hello, {name}!\\n";
    }
}
`,
);
write("App/App.csproj", `<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework><Nullable>enable</Nullable><ImplicitUsings>enable</ImplicitUsings></PropertyGroup><ItemGroup><ProjectReference Include="../Lib/Lib.csproj" /></ItemGroup></Project>`);
const programText = `using Lib;

var greeter = new Greeter();
IGreeter g = greeter;
foreach (var name in args)
{
    if (name.Length > 0)
        Console.WriteLine(g.Greet(name));
}
var greeting = new Greeting(greeter.Greet(Greeter.Default), Tone.Excited);
Console.WriteLine(greeting.Text);
greeter.
`;
write("App/Program.cs", programText);
write("Demo.slnx", `<Solution>\n  <Project Path="App/App.csproj" />\n  <Project Path="Lib/Lib.csproj" />\n</Solution>\n`);
const program = path.join(ws, "App", "Program.cs");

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
  let last;
  while (Date.now() < end) {
    last = await evaluate(expr);
    if (last) return last;
    await sleep(500);
  }
  throw new Error(`timed out waiting for ${what}`);
};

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

  await step("open solution and accept the language-server licence (test profile)", async () => {
    await evaluate(`window.__forgeTest.openWorkspace(${JSON.stringify(path.join(ws, "Demo.slnx"))})`);
    const s = await waitFor("consent or start", "(s => s.state !== 'off' && s.state)(window.__forgeTest.lspStatus())", 20_000);
    if (s === "needsConsent") await evaluate("window.__forgeTest.lspConsent(true)");
  });

  await step("language server becomes ready", async () => {
    const t0 = Date.now();
    const s = await waitFor("ready", "(s => (s.state === 'ready' || s.state === 'error') && s)(window.__forgeTest.lspStatus())", 300_000);
    assert(s.state === "ready", `state ${s.state}: ${s.message}`);
    console.log(`      ready after ${((Date.now() - t0) / 1000).toFixed(1)} s`);
  });

  await step("hover on a type from the referenced project (via the Rust bridge)", async () => {
    await evaluate(`window.__forgeTest.openDocument(${JSON.stringify(program)})`);
    await sleep(800);
    const uri = await evaluate(`window.__forgeTest.docs.uri(${JSON.stringify(program)})`);
    const h = await evaluate(
      `window.__TAURI_INTERNALS__.invoke("lsp_request", { method: "textDocument/hover", params: { textDocument: { uri: ${JSON.stringify(uri)} }, position: { line: 2, character: 20 } }, timeoutMs: 10000 })`,
    );
    const text = JSON.stringify(h);
    assert(text.includes("Greeter"), `hover: ${text.slice(0, 300)}`);
  });

  if (process.env.IS_DEBUG) {
    const uri = await evaluate(`window.__forgeTest.docs.uri(${JSON.stringify(program)})`);
    const st = await evaluate("window.__forgeTest.lspStatus()");
    console.log(`      legend types: ${st.legend?.tokenTypes?.length ?? "none"}`);
    const req = (method, params) =>
      evaluate(`window.__TAURI_INTERNALS__.invoke("lsp_request", { method: ${JSON.stringify(method)}, params: ${JSON.stringify(params)}, timeoutMs: 15000 })`);
    {
      const t = await req("textDocument/semanticTokens/full", { textDocument: { uri } });
      const lines = programText.split("\n");
      let line = 0, ch = 0;
      const out = [];
      for (let i = 0; i < (t?.data?.length ?? 0) && out.length < 30; i += 5) {
        const [dl, dc, len, type, mods] = t.data.slice(i, i + 5);
        line += dl;
        ch = dl ? dc : ch + dc;
        out.push(`${lines[line]?.substr(ch, len)}:${st.legend.tokenTypes[type]}${mods ? "+" + mods : ""}`);
      }
      console.log(`      decoded: ${out.join("  ")}`);
    }
    for (let i = 0; i < 1; i++) {
      const t = await req("textDocument/semanticTokens/full", { textDocument: { uri } });
      const d = await req("textDocument/diagnostic", { textDocument: { uri } });
      console.log(`      t+${i * 3}s semantic data len=${t?.data?.length ?? "null"}; diagnostics kind=${d?.kind} items=${d?.items?.length} codes=${JSON.stringify((d?.items ?? []).map((x) => x.code))}`);
      await sleep(3000);
    }
    const spans = await evaluate(`[...document.querySelectorAll('.view-line span span')].filter(s => ['Greeter','IGreeter','Greeting','Tone','Console','greeter','Greet'].includes(s.textContent)).map(s => s.textContent + '=' + getComputedStyle(s).color + '/' + s.className).slice(0, 12)`);
    console.log(`      rendered colours: ${JSON.stringify(spans)}`);
    console.log(`      page console (${consoleLog.length}):\n        ${consoleLog.slice(0, 12).join("\n        ")}`);
    console.log(`      lspDebug: ${JSON.stringify(await evaluate("window.__forgeTest.lspDebug()"))}`);
    const mk = await evaluate(`window.__forgeTest.markers("roslyn")`);
    console.log(`      roslyn markers now: ${JSON.stringify(mk).slice(0, 300)}`);
  }

  await step("semantic colouring: classes, interfaces, structs, methods, locals differ (VS-style)", async () => {
    await sleep(2500);
    const colours = await evaluate(`(() => {
      const out = {};
      for (const s of document.querySelectorAll('.view-line span span')) {
        const t = s.textContent;
        if (['Greeter','IGreeter','Greeting','Tone','Greet','greeter','Console','WriteLine'].includes(t) && !out[t])
          out[t] = getComputedStyle(s).color + ' ' + s.className;
      }
      return out;
    })()`);
    console.log(`      ${JSON.stringify(colours)}`);
    const col = (k) => colours[k]?.split(" ").slice(0, 3).join(" ");
    assert(colours.Greeter?.includes("sem-class"), "Greeter not classified as class");
    assert(colours.IGreeter?.includes("sem-interface"), "IGreeter not classified as interface");
    assert(colours.Greeting?.includes("sem-recordStruct") || colours.Greeting?.includes("sem-struct"), "Greeting not a struct");
    assert(col("Greeter") !== col("greeter") && col("Greet") !== col("Greeter"), "types, locals and methods should differ");
    await shot("is-semantic.png");
  });

  await step("completion list after 'greeter.' (screenshot)", async () => {
    await evaluate(`window.__forgeTest.docs.at(${JSON.stringify(program)}, 12, 9, "editor.action.triggerSuggest")`);
    await sleep(2500);
    await shot("is-completion.png");
    const items = await evaluate("[...document.querySelectorAll('.suggest-widget .monaco-list-row')].map(r => r.getAttribute('aria-label'))");
    assert(items?.some((l) => l && l.includes("Greet")), `suggestions: ${JSON.stringify(items?.slice(0, 8))}`);
  });

  await step("pulled diagnostics show CS0029 as an editor marker", async () => {
    await evaluate(`window.__forgeTest.docs.type(${JSON.stringify(program)}, "\\nint broken = \\"oops\\";\\n")`);
    if (process.env.IS_DEBUG) {
      await sleep(4000);
      const uri = await evaluate(`window.__forgeTest.docs.uri(${JSON.stringify(program)})`);
      const d = await evaluate(`window.__TAURI_INTERNALS__.invoke("lsp_request", { method: "textDocument/diagnostic", params: { textDocument: { uri: ${JSON.stringify(uri)} } }, timeoutMs: 15000 }).catch((e) => ({ kind: "ERROR " + e }))`);
      console.log(`      raw diagnostic after edit: kind=${d?.kind} codes=${JSON.stringify((d?.items ?? []).map((x) => x.code))}`);
      const log = await evaluate("window.__TAURI_INTERNALS__.invoke('lsp_log')");
      console.log(`      server stderr (last 25):\n        ${log.slice(-25).join("\n        ")}`);
      const txt = await evaluate(`window.__forgeTest.docs.state(${JSON.stringify(program)}).text.slice(-60)`);
      console.log(`      editor tail: ${JSON.stringify(txt)}`);
      console.log(`      roslyn markers: ${JSON.stringify(await evaluate("window.__forgeTest.markers('roslyn')")).slice(0, 400)}`);
    }
    const m = await waitFor(
      "CS0029 marker",
      `window.__forgeTest.markers("roslyn").find(m => m.code === "CS0029") ?? null`,
      30_000,
    );
    assert(m.resource.endsWith("Program.cs"), `marker on ${m.resource}`);
    await sleep(500);
    await shot("is-diagnostics.png");
  });
  // ------------------------------------------------------------- SLICE-10
  const lib = path.join(ws, "Lib", "Greeter.cs");
  const key = async (k, code, vk, modifiers = 2) => {
    await send("Input.dispatchKeyEvent", { type: "keyDown", modifiers, key: k, code, windowsVirtualKeyCode: vk });
    await send("Input.dispatchKeyEvent", { type: "keyUp", modifiers, key: k, code, windowsVirtualKeyCode: vk });
  };

  await step("Go to All finds both symbols and files", async () => {
    await evaluate("window.__forgeTest.openGoTo()");
    await sleep(200);
    await evaluate(`(() => { const i = document.querySelector('.palette-input input'); i.value = 'Greet'; i.dispatchEvent(new Event('input', { bubbles: true })); })()`);
    const rows = await waitFor(
      "palette results",
      `(r => r.length >= 2 && r)([...document.querySelectorAll('.palette-row')].map(r => (r.querySelector('.sym-badge')?.className ?? 'file') + '|' + r.querySelector('.palette-name').textContent))`,
      15_000,
    );
    console.log(`      ${JSON.stringify(rows.slice(0, 8))}`);
    assert(rows.some((r) => r.includes("sym-class") && r.endsWith("|Greeter")), "no Greeter class symbol");
    assert(rows.some((r) => r.startsWith("file|") && r.endsWith("Greeter.cs")), "no Greeter.cs file");
    await shot("s10-goto.png");
    await evaluate(`document.querySelector('.palette-input input').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))`);
  });

  await step("Find in Files: solution scope, whole word + match case", async () => {
    await evaluate(`window.__forgeTest.find.set({ query: "Greet", scope: "solution", wholeWord: false, matchCase: false, regex: false, patterns: "" })`);
    const all = await evaluate("window.__forgeTest.find.findAll()");
    const files = new Set(all.matches.map((m) => m.path.split(/[\\\\/]/).pop()));
    assert(files.has("Greeter.cs") && files.has("Program.cs"), `files: ${[...files]}`);
    await evaluate(`window.__forgeTest.find.set({ wholeWord: true, matchCase: true })`);
    const exact = await evaluate("window.__forgeTest.find.findAll()");
    assert(exact.matches.length > 0 && exact.matches.length < all.matches.length, `whole word ${exact.matches.length} vs ${all.matches.length}`);
    assert(exact.matches.every((m) => m.preview.slice(m.previewStart, m.previewEnd) === "Greet"), "non-exact match");
    await evaluate("document.querySelector('.activity[title^=\"Find\"]').click()");
    await evaluate("window.__forgeTest.find.set({ wholeWord: false, matchCase: false })");
    await evaluate("window.__forgeTest.find.findAll()");
    await sleep(600);
    await shot("s10-find.png");
  });

  await step("Replace in Files: closed file saved on disk, open file edited (unsaved)", async () => {
    await evaluate(`window.__forgeTest.find.set({ query: '"World"', replacement: '"Forge"', wholeWord: false, matchCase: true, scope: "solution" })`);
    const r1 = await evaluate("window.__forgeTest.find.replaceAllNoConfirm()");
    assert(r1.filesChanged === 1 && fs.readFileSync(lib, "utf8").includes('"Forge"'), `closed file: ${JSON.stringify(r1)}`);
    await evaluate(`window.__forgeTest.find.set({ query: "greeting.Text", replacement: "greeting.Text.Trim()" })`);
    const r2 = await evaluate("window.__forgeTest.find.replaceAllNoConfirm()");
    const st = await evaluate(`window.__forgeTest.docs.state(${JSON.stringify(program)})`);
    assert(r2.openDocs === 1 && st.text.includes("greeting.Text.Trim()") && st.dirty, `open doc: ${JSON.stringify(r2)}`);
    assert(!fs.readFileSync(program, "utf8").includes("Trim()"), "open doc must not be saved by Replace");
  });

  await step("Ctrl+K, Ctrl+E (Code Cleanup) removes an unused using", async () => {
    // Insert an unused using at the top by typing (real input path).
    await evaluate(`window.__forgeTest.docs.at(${JSON.stringify(program)}, 1, 1)`);
    await send("Input.insertText", { text: "using System.Text;\n" });
    await sleep(1500); // let the server see it
    const before = (await evaluate(`window.__forgeTest.docs.state(${JSON.stringify(program)})`)).text;
    assert(before.startsWith("using System.Text;"), "setup failed");
    await key("k", "KeyK", 75);
    await key("e", "KeyE", 69);
    const after = await waitFor(
      "using removed",
      `(t => !t.includes("using System.Text;") && t)(window.__forgeTest.docs.state(${JSON.stringify(program)}).text)`,
      20_000,
    );
    assert(after.includes("using Lib;"), "needed using was removed");
  });

  await step("Ctrl+K, Ctrl+C / Ctrl+K, Ctrl+U comment and uncomment the line", async () => {
    await evaluate(`window.__forgeTest.docs.at(${JSON.stringify(program)}, 3, 1)`);
    await key("k", "KeyK", 75);
    await key("c", "KeyC", 67);
    await sleep(300);
    let line = (await evaluate(`window.__forgeTest.docs.state(${JSON.stringify(program)})`)).text.split("\n")[2];
    assert(line.trimStart().startsWith("//"), `not commented: ${line}`);
    await key("k", "KeyK", 75);
    await key("u", "KeyU", 85);
    await sleep(300);
    line = (await evaluate(`window.__forgeTest.docs.state(${JSON.stringify(program)})`)).text.split("\n")[2];
    assert(!line.trimStart().startsWith("//"), `not uncommented: ${line}`);
  });

  await step("middle-click closes a (clean) document tab", async () => {
    await evaluate(`window.__forgeTest.openDocument(${JSON.stringify(lib)})`);
    await sleep(500);
    const tabs = () => evaluate(`[...document.querySelectorAll('.doc-tab .doc-tab-label')].map(l => l.textContent)`);
    assert((await tabs()).includes("Greeter.cs"), "tab not open");
    await evaluate(`(() => { const t = [...document.querySelectorAll('.doc-tab')].find(t => t.querySelector('.doc-tab-label').textContent === 'Greeter.cs'); t.dispatchEvent(new MouseEvent('auxclick', { button: 1, bubbles: true })); })()`);
    await sleep(500);
    assert(!(await tabs()).includes("Greeter.cs"), "tab still open");
  });
} catch (e) {
  failures++;
  console.log(`FAIL  harness: ${e.message}`);
} finally {
  sock?.close();
  try {
    execFileSync("taskkill", ["/T", "/F", "/PID", String(app.pid)], { stdio: "ignore" });
  } catch {}
  fs.rmSync(ws, { recursive: true, force: true });
}
console.log(failures ? `\n${failures} failure(s)` : "\nall IntelliSense checks passed");
process.exit(failures ? 1 : 0);
