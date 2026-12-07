// Visual Studio keyboard shortcuts inside the editor (SLICE-10).
import { monaco } from "./monaco";
import { onEditorCreated } from "./documents";
import { cleanupDocument } from "./lsp";

const { KeyMod: M, KeyCode: K } = monaco;
/** Registry of app-level shortcuts (the keyboard shortcuts viewer reads this,
 * together with Monaco's own keybinding service). */
export interface Shortcut {
  keys: string;
  title: string;
  category: string;
}
export const appShortcuts: Shortcut[] = [];
export const registerShortcut = (s: Shortcut) => void appShortcuts.push(s);

const chord = (second: number) => M.chord(M.CtrlCmd | K.KeyK, M.CtrlCmd | second);

/** Brief message in the bottom-right corner. */
export function toast(message: string) {
  const el = document.createElement("div");
  el.className = "toast";
  el.textContent = message;
  document.body.append(el);
  setTimeout(() => el.classList.add("gone"), 1800);
  setTimeout(() => el.remove(), 2300);
}

export function initEditorCommands() {
  for (const [keys, title] of [
    ["Ctrl+K, Ctrl+C", "Comment selection"],
    ["Ctrl+K, Ctrl+U", "Uncomment selection"],
    ["Ctrl+K, Ctrl+D", "Format document"],
    ["Ctrl+K, Ctrl+F", "Format selection"],
    ["Ctrl+K, Ctrl+E", "Code cleanup (remove unnecessary usings + format)"],
    ["F12", "Go to definition"],
    ["Ctrl+F12", "Go to implementation"],
    ["Shift+F12", "Find all references"],
    ["Alt+F12", "Peek definition"],
    ["Ctrl+R, Ctrl+R", "Rename symbol (also F2)"],
  ]) registerShortcut({ keys, title, category: "Editor (Visual Studio)" });
  onEditorCreated((ed) => {
    const run = (id: string) => () => ed.trigger("keyboard", id, {});
    // Ctrl+K, Ctrl+C / Ctrl+K, Ctrl+U: comment / uncomment selection (VS).
    ed.addCommand(chord(K.KeyC), run("editor.action.addCommentLine"));
    ed.addCommand(chord(K.KeyU), run("editor.action.removeCommentLine"));
    // Ctrl+K, Ctrl+D: format document; Ctrl+K, Ctrl+F: format selection (VS).
    ed.addCommand(chord(K.KeyD), run("editor.action.formatDocument"));
    ed.addCommand(chord(K.KeyF), run("editor.action.formatSelection"));
    // Ctrl+K, Ctrl+E: Code Cleanup (remove unnecessary usings + format).
    ed.addCommand(chord(K.KeyE), () => {
      void cleanupDocument(ed).then((done) => toast(done ? `Code cleanup: ${done}` : "Code cleanup: nothing to do"));
    });
    // Navigation (VS): bound explicitly so they do not depend on Monaco's defaults.
    ed.addCommand(K.F12, run("editor.action.revealDefinition"));
    ed.addCommand(M.CtrlCmd | K.F12, run("editor.action.goToImplementation"));
    ed.addCommand(M.Shift | K.F12, run("editor.action.goToReferences"));
    ed.addCommand(M.Alt | K.F12, run("editor.action.peekDefinition"));
    // F2 renames (Monaco default); Ctrl+R, Ctrl+R is handled with the Ctrl+R chords
    // in main.tsx. Ctrl+. opens quick actions.
  });
}

/** Rename the symbol at the caret of the focused editor. False when no editor has focus. */
export function renameAtCaret(): boolean {
  const ed = monaco.editor.getEditors().find((e) => e.hasTextFocus());
  ed?.trigger("keyboard", "editor.action.rename", {});
  return !!ed;
}
