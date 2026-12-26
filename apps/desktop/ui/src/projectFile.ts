import type { BackendInfo, DesignDomain, ExecutionTargetConfig, MacroReference, ProjectManifest, SimProfile } from "./contracts/protocol";
import { workspacePath } from "./transport/workspace";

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

export function exportProject(project: ProjectManifest) {
  const link = document.createElement("a");
  const file = new Blob([JSON.stringify(project, null, 2) + "\n"], { type: "application/json" });
  link.href = URL.createObjectURL(file);
  link.download = "project.json";
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 1000);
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

/** Project files that Save can overwrite. Imported JSON projects need Save As first. */
export const isProjectFile = (path: string) => /\.ohw$/i.test(path);

export function suggestedSavePath(path: string, project?: Pick<ProjectManifest, "top_module">) {
  return (path || project?.top_module || "project").replace(/\.(ohw|json)$/i, "") + (isProjectFile(path) ? "-copy" : "") + ".ohw";
}

export function saveDestination(input: string, native: boolean) {
  if (!input.trim()) throw new Error("Enter a project file name.");
  const path = isProjectFile(input.trim()) ? input.trim() : input.trim() + ".ohw";
  return native ? path : workspacePath(path);
}
