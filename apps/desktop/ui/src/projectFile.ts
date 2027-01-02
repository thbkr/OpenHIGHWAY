import { normalizeFloorplan } from "./floorplan";
import { invoke } from "@tauri-apps/api/core";
import { save } from "@tauri-apps/plugin-dialog";
import type { BackendInfo, ConfigSchema, DesignDomain, ExecutionTargetConfig, MacroReference, ProjectManifest, SimProfile, WorkspaceEntry } from "./contracts/protocol";
import { inside, parentDir, workspacePath } from "./transport/workspace";

function strings(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((v) => typeof v === "string");
}

function optionalText(value: unknown) {
  return value == null || typeof value === "string";
}

function validTarget(target: ExecutionTargetConfig) {
  switch (target?.kind) {
    case "local":
      return optionalText(target.tool_root);
    case "docker":
      return typeof target.image === "string" && strings(target.mounts);
    case "ssh_remote":
      return (
        strings([target.host, target.user, target.remote_workdir]) &&
        Number.isInteger(target.port) &&
        target.port > 0 &&
        target.port <= 65535 &&
        optionalText(target.apptainer_image) &&
        optionalText(target.slurm_partition)
      );
    default:
      return false;
  }
}

function validMacro(macro: MacroReference) {
  const origin = macro?.origin_um;
  const power = macro?.power;
  return (
    macro &&
    strings([macro.name, macro.lef_path, macro.gds_path]) &&
    optionalText(macro.lib_path) &&
    optionalText(macro.orientation) &&
    (power == null || (strings([power.vdd_pin, power.gnd_pin]) &&
      (power.connect_pdn === undefined || typeof power.connect_pdn === "boolean"))) &&
    (origin == null || (Array.isArray(origin) && origin.length === 2 && origin.every(Number.isFinite)))
  );
}

function validProfile(profile: SimProfile) {
  return profile && typeof profile.testbench_file === "string" && optionalText(profile.top_module) &&
    ["auto", "iverilog", "verilator"].includes(profile.simulator) &&
    (profile.sim_mode === undefined || ["rtl", "post_synth", "post_pnr"].includes(profile.sim_mode)) &&
    (profile.build_profile === undefined || ["fast_debug", "fast_run"].includes(profile.build_profile)) &&
    (profile.plusargs === undefined || strings(profile.plusargs)) &&
    (profile.extra_sources === undefined || strings(profile.extra_sources)) &&
    (profile.source_files_override == null || strings(profile.source_files_override));
}

function timestamp(value: unknown) {
  return typeof value === "string" && /T.+(Z|[+-]\d\d:\d\d)$/i.test(value) && Number.isFinite(Date.parse(value));
}

export function parseProject(text: string, backends: BackendInfo[]): ProjectManifest {
  const project = JSON.parse(text);
  if (
    !project ||
    !strings([project.id, project.name, project.top_module, project.pdk, project.backend_id]) ||
    !strings(project.source_files) ||
    (project.sim_files !== undefined && !strings(project.sim_files)) ||
    (project.sim_profiles !== undefined && (!Array.isArray(project.sim_profiles) || !project.sim_profiles.every(validProfile))) ||
    !project.config ||
    typeof project.config !== "object" ||
    Array.isArray(project.config) ||
    !Array.isArray(project.macros) ||
    !project.macros.every(validMacro) ||
    !timestamp(project.created_at) ||
    !timestamp(project.updated_at)
  )
    throw new Error("Expected an OpenHIGHWAY ProjectManifest with sources, config, macros and timestamps.");
  if (!validTarget(project.target)) throw new Error("Invalid execution target.");
  const backend = backends.find((b) => b.id === project.backend_id);
  if (!backend || !backend.supported_domains.includes(project.domain))
    throw new Error("Unsupported backend or design domain.");
  return project;
}

export async function exportProject(project: ProjectManifest, projectPath?: string): Promise<string | null> {
  return download("project.json", JSON.stringify(project, null, 2) + "\n", "application/json", projectPath);
}

export async function download(name: string, text: string, type: string, projectPath?: string): Promise<string | null> {
  if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
    const filters = type === "application/json"
      ? [{ name: "JSON", extensions: ["json"] }]
      : [{ name: "Text", extensions: ["txt"] }];
    const directory = projectPath && projectDirectory(projectPath);
    const path = await save({ defaultPath: directory ? joinProjectPath(directory, name) : name, filters });
    if (path === null) return null;
    await invoke("save_exported_text", { path, content: text });
    return path;
  }
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([text], { type }));
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  return name;
}

export const projectFolders = ["sources", "sim", "constraints", "logs", "outputs"];

export function projectSlug(name: string) {
  const stem = name.split(/[^a-z0-9-]+/i).map(word => word.replace(/^-+|-+$/g, "").toLowerCase())
    .filter(Boolean).join("_").slice(0, 64);
  if (!name.trim()) return "project";
  if (stem && !Array.from(name).some(c => c.charCodeAt(0) > 127 && /[\p{L}\p{N}]/u.test(c))) return stem;
  // Match the workspace's FNV-1a over trimmed UTF-8, including mixed names.
  let hash = 0x811c9dc5;
  for (const byte of new TextEncoder().encode(name.trim())) hash = Math.imul(hash ^ byte, 0x01000193);
  return (stem || "project") + "-" + (hash >>> 0).toString(16).padStart(8, "0");
}

function joinProjectPath(directory: string, child: string) {
  const separator = directory.includes("\\") && !directory.startsWith("/") ? "\\" : "/";
  return directory.replace(/[\\/]+$/, "") + separator + child;
}

export function effectiveDestination(directory: string, name: string, subdirectory = true) {
  const path = directory.trim();
  if (!subdirectory || !name.trim() || !path) return path;
  const slug = projectSlug(name);
  const base = path.replace(/[\\/]+$/, "");
  return base.split(/[\\/]/).at(-1)?.toLowerCase() === slug ? base : joinProjectPath(path, slug);
}

export function projectFilePath(destination: string, name: string) {
  return joinProjectPath(destination, projectSlug(name) + ".ohw");
}

export function projectDirectory(projectPath: string) {
  const end = Math.max(projectPath.lastIndexOf("/"), projectPath.lastIndexOf("\\"));
  if (end < 0) return projectPath ? "." : "";
  // Include the separator for filesystem roots such as / and C:\.
  if (end === 0 || (end === 2 && projectPath[1] === ":")) return projectPath.slice(0, end + 1);
  return projectPath.slice(0, end);
}

export function projectFolderPreview(domain: DesignDomain) {
  const digital = domain !== "analog";
  return [
    ...(digital ? ["sources/rtl/", "sources/include/"] : []),
    ...(domain !== "digital" ? ["sources/analog/"] : []),
    ...(digital ? ["sim/"] : []),
    "constraints/",
    ...(digital ? ["macros/"] : []),
    "logs/", "outputs/",
  ];
}

export const fileName = (path: string) => path.split(/[\\/]/).pop()!;

/** Project files that Save can overwrite. Imported JSON projects need Save As first. */
export const isProjectFile = (path: string) => /\.ohw$/i.test(path);

export function copyName(path: string, original: string) {
  const parts = path.replaceAll("\\", "/").split("/");
  const stem = parts.pop()!.replace(/\.(ohw|json)$/i, "").trim();
  const folder = parts.pop();
  if (stem && stem.toLowerCase() !== original.trim().toLowerCase()) return stem;
  return original + (folder ? " (" + folder + ")" : " (copy)");
}

export function suggestedSavePath(path: string, project?: Pick<ProjectManifest, "top_module">) {
  return (path || project?.top_module || "project").replace(/\.(ohw|json)$/i, "") + (isProjectFile(path) ? "-copy" : "") + ".ohw";
}

export function saveDestination(input: string, native: boolean) {
  if (!input.trim()) throw new Error("Enter a project file name.");
  const path = isProjectFile(input.trim()) ? input.trim() : input.trim() + ".ohw";
  return native ? path : workspacePath(path);
}

/** Runs, checkpoints and reports are stored by project ID, so a copy needs an ID of its own. */
export function newProjectId(name: string) {
  const random = crypto.getRandomValues(new Uint8Array(6));
  return projectSlug(name) + "-" + Array.from(random, n => n.toString(16).padStart(2, "0")).join("");
}

// Ignores key order, because every save writes the config keys in a different order.
const canonical = (value: unknown) => JSON.stringify(value, (key, item) => key === "updated_at" ? undefined :
  item && typeof item === "object" && !Array.isArray(item)
    ? Object.fromEntries(Object.keys(item).sort().map(name => [name, item[name]])) : item);

const canonicalProject = (project: ProjectManifest) =>
  canonical({ ...project, floorplan: normalizeFloorplan(project.floorplan) });

export const sameProject = (a: ProjectManifest, b: ProjectManifest) => canonicalProject(a) === canonicalProject(b);

/** Editing a field back to its implicit schema default should not dirty the manifest. */
export function normalizeConfig(saved: ProjectManifest, current: ProjectManifest, schema?: ConfigSchema) {
  if (!schema || schema.backend_id !== current.backend_id || current.backend_id !== saved.backend_id)
    return current;
  const config = { ...current.config };
  for (const section of schema.sections) for (const field of section.fields) {
    const { key, field_type, default_value } = field;
    const fallback = default_value ?? (field_type.type === "file_list" ? [] : field_type.type === "key_value_map" ? {} : "");
    if (canonical(config[key] ?? fallback) !== canonical(saved.config[key] ?? fallback)) continue;
    if (key in saved.config) config[key] = saved.config[key];
    else delete config[key];
  }
  return { ...current, config };
}

export function manifestEdited(saved: ProjectManifest, current: ProjectManifest, schema?: ConfigSchema) {
  return !sameProject(saved, normalizeConfig(saved, current, schema));
}

export function savedProject(text: string): ProjectManifest | undefined {
  try {
    const value = JSON.parse(text);
    return value?.project ?? value ?? undefined;
  } catch { /* Not a project. Compare the text itself. */ }
}

/** The project file as this window last read or wrote it. The text is missing when it could not be read. */
export type DiskBaseline = { updated_at: string; text?: string };

/** Keeps the text only if it is the version with this save time. Another window may have written in between. */
export function diskBaseline(updated_at: string, text?: string): DiskBaseline {
  const saved = text === undefined ? undefined : savedProject(text);
  return { updated_at, text: saved && Date.parse(saved.updated_at) !== Date.parse(updated_at) ? undefined : text };
}

/** Whether another window or program changed the project file since then. */
export function changedOnDisk(baseline: DiskBaseline, text: string) {
  const disk = savedProject(text);
  if (baseline.text === undefined) return !disk || Date.parse(disk.updated_at) !== Date.parse(baseline.updated_at);
  const saved = savedProject(baseline.text);
  return disk && saved ? !sameProject(disk, saved) : text !== baseline.text;
}

/** The folder of a project, without the folders inside of it that belong to other projects. */
export function projectScope(projectPath: string, entries: Pick<WorkspaceEntry, "path" | "is_dir">[]) {
  const files = entries.filter(e => !e.is_dir && isProjectFile(e.path)).map(e => e.path);
  const path = projectPath.replaceAll("\\", "/").replace(/^\.\//, "");
  // The desktop app binds absolute paths, but the workspace lists relative ones.
  const own = /^(\/|[a-z]:)/i.test(path)
    ? files.filter(file => path.endsWith("/" + file)).sort((a, b) => b.length - a.length)[0] : path;
  const dir = parentDir(own ?? "");
  const within = (file: string) => !dir || inside(file, dir);
  const others = files.filter(file => file !== own && within(file));
  const nested = others.map(parentDir).filter(other => other !== dir);
  return {
    dir, nested: nested.length > 0,
    /** Project files next to this one. Any of them can own the loose files around it. */
    neighbors: others.filter(file => parentDir(file) === dir),
    has: (file: string) => within(file) && !nested.some(other => inside(file, other)),
  };
}
