// File-type icons: small text badges for .NET source files (as in VS), and
// Lucide glyphs for everything else.
import { iconElement, type IconName } from "./icon";

export type FileIconSpec = { badge: string; cls: string } | { icon: IconName; cls?: string };

const BY_EXT: Record<string, FileIconSpec> = {
  cs: { badge: "C#", cls: "fi-cs" },
  csx: { badge: "C#", cls: "fi-cs" },
  vb: { badge: "VB", cls: "fi-vb" },
  fs: { badge: "F#", cls: "fi-fs" },
  razor: { badge: "@", cls: "fi-razor" },
  cshtml: { badge: "@", cls: "fi-razor" },
  csproj: { icon: "package", cls: "fi-proj" },
  vbproj: { icon: "package", cls: "fi-proj" },
  fsproj: { icon: "package", cls: "fi-proj" },
  sln: { icon: "layers", cls: "fi-sln" },
  slnx: { icon: "layers", cls: "fi-sln" },
  json: { icon: "file-json", cls: "fi-json" },
  xml: { icon: "file-code" },
  props: { icon: "settings", cls: "fi-build" },
  targets: { icon: "settings", cls: "fi-build" },
  config: { icon: "settings" },
  xaml: { icon: "file-code", cls: "fi-xaml" },
  resx: { icon: "file-text" },
  md: { icon: "file-text" },
  txt: { icon: "file-text" },
  ps1: { icon: "terminal" },
  sh: { icon: "terminal" },
  png: { icon: "file-image" },
  jpg: { icon: "file-image" },
  svg: { icon: "file-image" },
};

export function iconFor(name: string): FileIconSpec {
  const ext = name.includes(".") ? name.split(".").pop()!.toLowerCase() : "";
  return BY_EXT[ext] ?? { icon: "file" };
}

/** DOM element for a file icon (used by non-Solid code such as tabs). */
export function iconEl(name: string): HTMLElement {
  const i = iconFor(name);
  if ("badge" in i) {
    const el = document.createElement("span");
    el.className = `fi fi-badge ${i.cls}`;
    el.textContent = i.badge;
    return el;
  }
  return iconElement(i.icon, `fi ${i.cls ?? ""}`);
}
