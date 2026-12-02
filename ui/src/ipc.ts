// Typed wrappers over the Rust commands in crates/forge-app/src/{workspace,docs}.rs.
import { invoke } from "@tauri-apps/api/core";

export type TierLevel = "supported" | "degraded" | "unsupported";
export interface Tier {
  level: TierLevel;
  reason: string | null;
}
export interface Support {
  load: Tier;
  build: Tier;
  run: Tier;
  debug: Tier;
}
export interface TreeNode {
  kind: "dir" | "solution" | "folder" | "project";
  name: string;
  path: string | null;
  dir: string | null;
  children: TreeNode[];
  support: Support | null;
  missing: boolean;
}
export interface Workspace {
  root: string;
  solution: string | null;
  tree: TreeNode;
  startup: string | null;
  toolchain: string;
}
export interface DirEntry {
  name: string;
  path: string;
  isDir: boolean;
}
/** 0-based line, UTF-16 character offsets (LSP convention). */
export interface EditDto {
  startLine: number;
  startCharacter: number;
  endLine: number;
  endCharacter: number;
  text: string;
}
export interface DocDto {
  id: number;
  /** LSP file: URI. */
  uri: string;
  path: string;
  text: string;
  version: number;
  languageId: string;
  dirty: boolean;
  deleted: boolean;
  encoding: string;
  lineEnding: string;
}
export interface SaveResult {
  saved: boolean;
  conflict: boolean;
  version: number;
}
export interface ExternalChange {
  id: number;
  kind: "reloaded" | "conflict" | "deleted" | "restored";
  version: number;
  edits: EditDto[];
}

export const ipc = {
  openWorkspace: (path: string) => invoke<Workspace>("open_workspace", { path }),
  solutionTree: (path: string) => invoke<TreeNode>("open_solution_tree", { path }),
  listDir:(path: string) => invoke<DirEntry[]>("list_dir", { path }),
  searchFiles: (root: string, query: string) =>
    invoke<{ name: string; path: string; relative: string }[]>("search_files", { root, query, limit: 100 }),
  docOpen: (path: string) => invoke<DocDto>("doc_open", { path }),
  docEdit: (id: number, edits: EditDto[], expectedLen: number) =>
    invoke<number>("doc_edit", { id, edits, expectedLen }),
  docSetText: (id: number, text: string) => invoke<number>("doc_set_text", { id, text }),
  docSave: (id: number) => invoke<SaveResult>("doc_save", { id }),
  docClose: (id: number) => invoke<void>("doc_close", { id }),
  docDiskText: (id: number) => invoke<string>("doc_disk_text", { id }),
  docAcceptDisk: (id: number) => invoke<{ version: number; edits: EditDto[] }>("doc_accept_disk", { id }),
  docKeepLocal: (id: number) => invoke<void>("doc_keep_local", { id }),
};
