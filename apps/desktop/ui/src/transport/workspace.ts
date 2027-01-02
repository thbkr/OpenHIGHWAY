import type {
  DoctorReport, ExecutionTargetConfig, ExternalViewerKind, ExternalViewerLaunchOptions, OpenedProject, ProjectManifest,
  ProjectTemplateInfo, RecentProjectEntry, RunRecord, SaveProjectResponse, StageCheckpoint,
  WorkspaceEntry, WorkspaceFileContent, WriteFileResponse,
} from "../contracts/protocol";

export interface WorkspaceClient {
  openProject(path: string): Promise<OpenedProject>;
  /** With the `file_hash` that this window last saw, a file that changed since then is refused as a conflict. */
  saveProject(path: string, project: ProjectManifest, expectedFileHash?: string | null): Promise<SaveProjectResponse>;
  saveProjectAs(path: string, project: ProjectManifest): Promise<SaveProjectResponse>;
  listRecentProjects(): Promise<RecentProjectEntry[]>;
  listRuns(projectId: string): Promise<RunRecord[]>;
  listWorkspaceTree(dir?: string): Promise<WorkspaceEntry[]>;
  readWorkspaceFile(path: string): Promise<WorkspaceFileContent>;
  writeWorkspaceFile(path: string, content: string, createDirs?: boolean): Promise<WriteFileResponse>;
  /** Offline windows keep separate files. Copy one that another window saved. */
  mirrorWorkspaceFile?(path: string, content: string): void;
  createWorkspaceDir(path: string): Promise<WorkspaceEntry>;
  renameWorkspaceEntry(from: string, to: string): Promise<WorkspaceEntry>;
  deleteWorkspaceEntry(path: string, recursive?: boolean): Promise<{ deleted: boolean }>;
  runDoctor(target: ExecutionTargetConfig, backendId?: string): Promise<DoctorReport>;
  listTemplates(): Promise<ProjectTemplateInfo[]>;
  createFromTemplate(templateId: string, destinationDir: string, projectName: string): Promise<OpenedProject>;
  listCheckpoints(projectId: string): Promise<StageCheckpoint[]>;
  openExternalViewer(viewer: ExternalViewerKind, artifactPath: string, options?: ExternalViewerLaunchOptions): Promise<{ launched: boolean; command: string }>;
}

export function workspacePath(input: string, allowRoot = false) {
  const path = input.replaceAll("\\", "/");
  const parts = path.split("/");
  if (path.startsWith("/") || /^[a-z]:/i.test(path) || parts.includes("..") || path.includes("\0"))
    throw new Error("Use a workspace-relative path without '..'.");
  const normalized = parts.filter((part) => part && part !== ".").join("/");
  if (!normalized && !allowRoot) throw new Error("Enter a path inside the workspace.");
  return normalized;
}

export function inside(path: string, parent: string) {
  return path === parent || path.startsWith(parent + "/");
}

export function parentDir(path: string) {
  return path.substring(0, path.lastIndexOf("/"));
}
