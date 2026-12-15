// App-chrome icons: Lucide (ISC licence), imported per icon as raw SVG so only
// the icons used are bundled. (Monaco keeps its own codicons internally.)
import arrowDownToLine from "lucide-static/icons/arrow-down-to-line.svg?raw";
import arrowDown from "lucide-static/icons/arrow-down.svg?raw";
import arrowUp from "lucide-static/icons/arrow-up.svg?raw";
import arrowLeft from "lucide-static/icons/arrow-left.svg?raw";
import arrowRight from "lucide-static/icons/arrow-right.svg?raw";
import minus from "lucide-static/icons/minus.svg?raw";
import plus from "lucide-static/icons/plus.svg?raw";
import refreshCw from "lucide-static/icons/refresh-cw.svg?raw";
import arrowUpFromLine from "lucide-static/icons/arrow-up-from-line.svg?raw";
import bug from "lucide-static/icons/bug.svg?raw";
import pause from "lucide-static/icons/pause.svg?raw";
import stepForward from "lucide-static/icons/step-forward.svg?raw";
import chevronDown from "lucide-static/icons/chevron-down.svg?raw";
import chevronRight from "lucide-static/icons/chevron-right.svg?raw";
import file from "lucide-static/icons/file.svg?raw";
import fileCode from "lucide-static/icons/file-code.svg?raw";
import fileImage from "lucide-static/icons/file-image.svg?raw";
import fileJson from "lucide-static/icons/file-json.svg?raw";
import fileText from "lucide-static/icons/file-text.svg?raw";
import files from "lucide-static/icons/files.svg?raw";
import folder from "lucide-static/icons/folder.svg?raw";
import folderOpen from "lucide-static/icons/folder-open.svg?raw";
import gitBranch from "lucide-static/icons/git-branch.svg?raw";
import hammer from "lucide-static/icons/hammer.svg?raw";
import layers from "lucide-static/icons/layers.svg?raw";
import loader from "lucide-static/icons/loader-circle.svg?raw";
import pkg from "lucide-static/icons/package.svg?raw";
import play from "lucide-static/icons/play.svg?raw";
import save from "lucide-static/icons/save.svg?raw";
import saveAll from "lucide-static/icons/save-all.svg?raw";
import scrollText from "lucide-static/icons/scroll-text.svg?raw";
import search from "lucide-static/icons/search.svg?raw";
import settings from "lucide-static/icons/settings.svg?raw";
import sparkles from "lucide-static/icons/sparkles.svg?raw";
import square from "lucide-static/icons/square.svg?raw";
import sunMoon from "lucide-static/icons/sun-moon.svg?raw";
import terminal from "lucide-static/icons/square-terminal.svg?raw";
import triangleAlert from "lucide-static/icons/triangle-alert.svg?raw";
import x from "lucide-static/icons/x.svg?raw";
import archive from "lucide-static/icons/archive.svg?raw";
import archiveRestore from "lucide-static/icons/archive-restore.svg?raw";
import trash2 from "lucide-static/icons/trash-2.svg?raw";
import undo2 from "lucide-static/icons/undo-2.svg?raw";
import flaskConical from "lucide-static/icons/flask-conical.svg?raw";
import hexagon from "lucide-static/icons/hexagon.svg?raw";
import folderGit2 from "lucide-static/icons/folder-git-2.svg?raw";
import cloudDownload from "lucide-static/icons/cloud-download.svg?raw";

const ICONS = {
  "arrow-down-to-line": arrowDownToLine,
  "arrow-up-from-line": arrowUpFromLine,
  "arrow-down": arrowDown,
  "arrow-up": arrowUp,
  "arrow-left": arrowLeft,
  "arrow-right": arrowRight,
  minus,
  plus,
  "refresh-cw": refreshCw,
  pause,
  "step-forward": stepForward,
  bug,
  "chevron-down": chevronDown,
  "chevron-right": chevronRight,
  file,
  "file-code": fileCode,
  "file-image": fileImage,
  "file-json": fileJson,
  "file-text": fileText,
  files,
  folder,
  "folder-open": folderOpen,
  "git-branch": gitBranch,
  hammer,
  layers,
  loader,
  package: pkg,
  play,
  save,
  "save-all": saveAll,
  "scroll-text": scrollText,
  search,
  settings,
  sparkles,
  square,
  "sun-moon": sunMoon,
  terminal,
  "triangle-alert": triangleAlert,
  x,
  archive,
  "archive-restore": archiveRestore,
  "trash-2": trash2,
  "undo-2": undo2,
  "flask-conical": flaskConical,
  hexagon,
  "folder-git-2": folderGit2,
  "cloud-download": cloudDownload,
} as const;

export type IconName = keyof typeof ICONS;

export function Icon(props: { name: IconName; class?: string; title?: string }) {
  return <span class={`ic ${props.class ?? ""}`} title={props.title} innerHTML={ICONS[props.name]} />;
}

/** Plain-DOM variant for code outside Solid (e.g. dockview tabs). */
export function iconElement(name: IconName, cls = ""): HTMLElement {
  const el = document.createElement("span");
  el.className = `ic ${cls}`;
  el.innerHTML = ICONS[name];
  return el;
}
