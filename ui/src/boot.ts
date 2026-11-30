// Loaded as its own module before the main bundle, so UI errors reach the Rust
// log even if the main bundle fails to evaluate. No imports on purpose.
type TauriInternals = { invoke: (cmd: string, args?: unknown) => Promise<unknown> };

function forward(kind: string, message: string) {
  const internals = (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__;
  internals?.invoke("ui_log", { level: "error", message: `${kind}: ${message}` }).catch(() => {});
}

window.addEventListener("error", (e) => {
  forward("error", `${e.message} at ${e.filename}:${e.lineno}:${e.colno}`);
});
window.addEventListener("unhandledrejection", (e) => {
  const r = e.reason;
  forward("unhandledrejection", r instanceof Error ? `${r.message}\n${r.stack ?? ""}` : String(r));
});
