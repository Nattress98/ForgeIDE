// Navigate Backward / Forward (Visual Studio: Ctrl+- / Ctrl+Shift+-, mouse
// back/forward buttons, toolbar arrows).
//
// Like VS, a navigation point is recorded when the caret:
// - moves to another document (tab switch, Go To Definition into another file,
//   Go To All, Find in Files, Problems list, ...), or
// - jumps a long way within a document (Go To Definition in the same file,
//   Ctrl+G, find, a mouse click far away).
// Small moves (typing, arrow keys, clicks nearby) update the current point in
// place, so going back returns to where you actually were.
import { createSignal } from "solid-js";
import { monaco } from "./monaco";
import { docOfModel, onEditorCreated, openDocument } from "./documents";
import { registerShortcut } from "./commands";

interface Loc {
  path: string;
  line: number;
  column: number;
}

/** Lines the caret must jump within a file to count as a navigation. */
const JUMP_LINES = 10;
const MAX = 100;

const back: Loc[] = [];
const forward: Loc[] = [];
let current: Loc | undefined;
/** Set while Back/Forward is moving the caret, so that move is not recorded. */
let navigating = false;

const [canBack, setCanBack] = createSignal(false);
const [canForward, setCanForward] = createSignal(false);
export { canBack, canForward };

const sync = () => (setCanBack(back.length > 0), setCanForward(forward.length > 0));
const same = (a: string, b: string) => a.replace(/\//g, "\\").toLowerCase() === b.replace(/\//g, "\\").toLowerCase();

function locOf(ed: monaco.editor.ICodeEditor): Loc | undefined {
  const m = ed.getModel();
  const d = m && docOfModel(m);
  const p = ed.getPosition();
  return d && p ? { path: d.path, line: p.lineNumber, column: p.column } : undefined;
}

function record(loc: Loc) {
  if (current) {
    back.push(current);
    if (back.length > MAX) back.shift();
  }
  forward.length = 0;
  current = loc;
  sync();
}

/** `small`: keyboard/edit-driven moves, which never count as a jump within a file. */
function visit(ed: monaco.editor.ICodeEditor, small: boolean) {
  if (navigating) return;
  const loc = locOf(ed);
  if (!loc) return;
  if (!current) {
    current = loc;
    return;
  }
  if (same(loc.path, current.path)) {
    if (small || Math.abs(loc.line - current.line) <= JUMP_LINES) current = loc;
    else record(loc);
  } else {
    record(loc);
  }
}

async function go(from: Loc[], to: Loc[]) {
  const target = from.pop();
  if (!target) return;
  if (current) to.push(current);
  current = target;
  sync();
  navigating = true;
  try {
    await openDocument(target.path, { line: target.line, column: target.column });
  } catch {
    // File gone (deleted, other branch): drop the point and keep going.
    current = to.pop();
    navigating = false;
    return go(from, to);
  }
  // The caret is placed on the next tick (documents.ts `reveal`).
  setTimeout(() => (navigating = false), 150);
}

export const navigateBackward = () => void go(back, forward);
export const navigateForward = () => void go(forward, back);

/** Forget all points (workspace switch). */
export function clearNavHistory() {
  back.length = forward.length = 0;
  current = undefined;
  sync();
}

export function initNavHistory() {
  registerShortcut({ keys: "Ctrl+-", title: "Navigate Backward", category: "Forge" });
  registerShortcut({ keys: "Ctrl+Shift+-", title: "Navigate Forward", category: "Forge" });
  registerShortcut({ keys: "Mouse Back / Forward", title: "Navigate Backward / Forward", category: "Forge" });

  const { CursorChangeReason: R } = monaco.editor;
  onEditorCreated((ed) => {
    ed.onDidChangeCursorPosition((e) => {
      // Edits (typing, paste, undo, reloads) and other views of the same
      // model following an edit are not navigation.
      const edit = e.source === "model" || (e.reason !== R.Explicit && e.reason !== R.NotSet);
      if (edit && !ed.hasTextFocus()) return;
      visit(ed, edit || e.source === "keyboard");
    });
    // Tab switch / click into another editor (after the click's own caret move).
    ed.onDidFocusEditorText(() => setTimeout(() => visit(ed, true), 0));
  });

  window.addEventListener(
    "keydown",
    (e) => {
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.code !== "Minus") return;
      e.preventDefault();
      e.stopPropagation();
      if (e.shiftKey) navigateForward();
      else navigateBackward();
    },
    true,
  );
  // Mouse side buttons (3 = back, 4 = forward). Swallow the down/up so the
  // webview doesn't try to navigate its own history.
  const side = (e: MouseEvent) => e.button === 3 || e.button === 4;
  window.addEventListener("mousedown", (e) => side(e) && e.preventDefault(), true);
  window.addEventListener(
    "mouseup",
    (e) => {
      if (!side(e)) return;
      e.preventDefault();
      e.stopPropagation();
      if (e.button === 3) navigateBackward();
      else navigateForward();
    },
    true,
  );
}
