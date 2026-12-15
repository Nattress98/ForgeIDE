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
/** SLICE-14: a detected workspace root. `path` = .sln/.slnx file (dotnet) or package directory (node). */
export interface RootInfo {
  kind: "dotnet" | "node";
  path: string;
  name: string;
  /** dotnet only: project files listed by the solution. */
  projects: string[];
}
export interface Workspace {
  roots: RootInfo[];
  rootsTruncated: boolean;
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

export interface GitEntry {
  path: string;
  abs: string;
  origPath: string | null;
  /** Porcelain status letters; null = unchanged on that side. */
  index: string | null;
  worktree: string | null;
}
export interface GitStash {
  index: number;
  message: string;
}

export interface GitWorktree {
  path: string;
  branch: string | null;
  head: string;
  current: boolean;
  prunable: boolean;
}

export interface GitStatus {
  state: "ready" | "noGit" | "noRepo";
  message: string;
  root: string;
  branch: string | null;
  detachedAt: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  entries: GitEntry[];
}
export const ipc = {
  openWorkspace: (path: string) => invoke<Workspace>("open_workspace", { path }),
  solutionTree: (path: string) => invoke<TreeNode>("open_solution_tree", { path }),
  refreshWorkspaceView: (path: string) => invoke<Workspace>("refresh_workspace_view", { path }),
  forgeignoreAdd: (root: string, path: string, isDir: boolean) => invoke<void>("forgeignore_add", { root, path, isDir }),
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
  gitDiscoverRepos: (root: string) => invoke<string[]>("git_discover_repos", { root }),
  gitStatus: (root: string) => invoke<GitStatus>("git_status", { root }),
  gitShowHead: (root: string, path: string) => invoke<string>("git_show_head", { root, path }),
  gitStage: (root: string, paths: string[]) => invoke<void>("git_stage", { root, paths }),
  gitUnstage: (root: string, paths: string[]) => invoke<void>("git_unstage", { root, paths }),
  gitDiscard: (root: string, paths: string[]) => invoke<void>("git_discard", { root, paths }),
  gitStashList: (root: string) => invoke<GitStash[]>("git_stash_list", { root }),
  gitStashPush: (root: string, message: string) => invoke<string>("git_stash_push", { root, message }),
  gitStashApply: (root: string, index: number) => invoke<string>("git_stash_apply", { root, index }),
  gitStashPop: (root: string, index: number) => invoke<string>("git_stash_pop", { root, index }),
  gitStashDrop: (root: string, index: number) => invoke<string>("git_stash_drop", { root, index }),
  gitCommit: (root: string, message: string) => invoke<void>("git_commit", { root, message }),
  gitBranches: (root: string) => invoke<{ names: string[]; current: string | null }>("git_branches", { root }),
  gitSwitch: (root: string, name: string) => invoke<void>("git_switch", { root, name }),
  gitCreateBranch: (root: string, name: string) => invoke<void>("git_create_branch", { root, name }),
  gitPull: (root: string) => invoke<string>("git_pull", { root }),
  gitPush: (root: string) => invoke<string>("git_push", { root }),
  gitFetch: (root: string) => invoke<string>("git_fetch", { root }),
  gitWorktrees: (root: string) => invoke<GitWorktree[]>("git_worktrees", { root }),
  gitWorktreeTarget: (root: string, target: string, ws: string) => invoke<string>("git_worktree_target", { root, target, ws }),
  newProjectOptions: () => invoke<NewProjectOptions>("new_project_options"),
  validateProjectName: (name: string) => invoke<string | null>("validate_project_name", { name }),
  projectCreate: (req: CreateProjectRequest) => invoke<{ project: string; output: string }>("project_create", { req }),
  solutionAddProject: (solution: string, project: string) => invoke<string>("solution_add_project", { solution, project }),
  nugetInstalled: (project: string) => invoke<NugetInstalled[]>("nuget_installed", { project }),
  nugetSearch: (query: string, prerelease: boolean) => invoke<NugetHit[]>("nuget_search", { query, prerelease }),
  nugetVersions: (id: string, prerelease: boolean) => invoke<string[]>("nuget_versions", { id, prerelease }),
  nugetAdd: (project: string, id: string, version?: string) => invoke<string>("nuget_add", { project, id, version }),
  nugetRemove: (project: string, id: string) => invoke<string>("nuget_remove", { project, id }),
  userSecretsOpen: (project: string) => invoke<string>("user_secrets_open", { project }),
  userSecretsList: (project: string) => invoke<{ id: string | null; secrets: Secret[] }>("user_secrets_list", { project }),
  userSecretsParse: (text: string) => invoke<Secret[]>("user_secrets_parse", { text }),
  userSecretsSet: (text: string, key: string, json: string, replace: boolean) => invoke<string>("user_secrets_set", { text, key, json, replace }),};

/** A flattened user secret; `top` = literal top-level key of the file (replaceable in place). */
export interface Secret {
  key: string;
  value: string;
  json: string;
  top: boolean;
}

export interface NewProjectOptions {
  templates: { id: string; name: string; description: string }[];
  frameworks: { default: string; options: string[] };
  dotnet: boolean;
}
export interface CreateProjectRequest {
  template: string;
  name: string;
  location: string;
  framework: string | null;
  solution: string | null;
}
export interface NugetInstalled {
  id: string;
  requested: string;
  resolved: string | null;
  latest: string | null;
  frameworks: string[];
}
export interface NugetHit {
  id: string;
  version: string;
  description: string;
  authors: string;
  downloads: number;
  verified: boolean;
  versions: string[];
}