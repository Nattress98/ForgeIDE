import { createDockview, themeDark, type DockviewApi, type IContentRenderer } from "dockview-core";
import { render } from "solid-js/web";
import { monaco } from "./monaco";
import { mark, maybeRunMeasurement, reportReady } from "./perf";
import "./styles.css";

// Records whether the embedded bundle or a dev server is being measured.
mark(`ui-modules-loaded (${location.origin})`);

const LAYOUT_KEY = "forge.layout.v1";

const SAMPLE = `using System;

namespace Forge.Sample;

/// <summary>Placeholder document until workspace loading lands (SLICE-04).</summary>
public static class Program
{
    public static void Main(string[] args)
    {
        Console.WriteLine("Hello from Forge");
    }
}
`;

function editorPanel(): IContentRenderer {
  const element = document.createElement("div");
  element.className = "panel-editor";
  return {
    element,
    init() {
      // Defer until dockview has attached and sized the element.
      queueMicrotask(async () => {
        const editor = monaco.editor.create(element, {
          value: SAMPLE,
          language: "csharp",
          theme: "vs-dark",
          automaticLayout: true,
          fontSize: 13,
          minimap: { enabled: false },
        });
        mark("editor-created");
        await reportReady();
        await maybeRunMeasurement(monaco, editor);
      });
    },
  };
}

function solidPanel(view: () => unknown): IContentRenderer {
  const element = document.createElement("div");
  element.className = "panel-solid";
  return {
    element,
    init() {
      render(() => view() as never, element);
    },
  };
}

const Placeholder = (props: { text: string }) => <div class="placeholder">{props.text}</div>;

function defaultLayout(api: DockviewApi) {
  api.addPanel({ id: "editor", component: "editor", title: "Program.cs" });
  api.addPanel({
    id: "explorer",
    component: "explorer",
    title: "Solution Explorer",
    position: { referencePanel: "editor", direction: "left" },
    initialWidth: 260,
  });
  api.addPanel({
    id: "output",
    component: "output",
    title: "Output",
    position: { referencePanel: "editor", direction: "below" },
    initialHeight: 180,
  });
}

const root = document.getElementById("root")!;
const api = createDockview(root, {
  theme: themeDark,
  createComponent: (options) => {
    switch (options.name) {
      case "editor":
        return editorPanel();
      case "explorer":
        return solidPanel(() => <Placeholder text="No solution open (SLICE-04)" />);
      default:
        return solidPanel(() => <Placeholder text="Build output appears here (SLICE-06)" />);
    }
  },
});

const saved = localStorage.getItem(LAYOUT_KEY);
try {
  if (saved) api.fromJSON(JSON.parse(saved));
  else defaultLayout(api);
} catch {
  api.clear();
  defaultLayout(api);
}
api.onDidLayoutChange(() => localStorage.setItem(LAYOUT_KEY, JSON.stringify(api.toJSON())));
