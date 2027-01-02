import type { ProjectManifest } from "./contracts/protocol";
import { pathKey } from "./hdl";
import { inside } from "./transport/workspace";

const refers = (value: string, path: string) => inside(pathKey(value), path);
// A folder can share its name with an option such as "typical". Only treat
// config text as a path when it looks like one.
const pathLike = (value: string) => /[\\/.]/.test(value);

type Move = (path: string) => string;

function configHits(value: unknown, path: string): string[] {
  if (typeof value === "string") return value.split(/\s+/).filter(v => pathLike(v) && refers(v, path));
  if (Array.isArray(value)) return value.flatMap(v => configHits(v, path));
  if (value && typeof value === "object") return Object.values(value).flatMap(v => configHits(v, path));
  return [];
}

/** Every place the project uses a file, or any file inside a folder. */
export function projectReferences(project: ProjectManifest, path: string) {
  const refs: { label: string; path: string }[] = [];
  const add = (label: string, files: (string | null | undefined)[]) => {
    for (const file of new Set(files)) if (file && refers(file, path)) refs.push({ label, path: file });
  };
  add("Design source", project.source_files);
  add("Simulation source", project.sim_files ?? []);
  for (const profile of project.sim_profiles ?? [])
    add("Simulation profile", [profile.testbench_file, ...(profile.extra_sources ?? []), ...(profile.source_files_override ?? [])]);
  for (const [key, value] of Object.entries(project.config))
    for (const file of new Set(configHits(value, path))) refs.push({ label: "Flow Config " + key, path: file });
  for (const macro of project.macros ?? []) {
    add(`Macro ${macro.name} LEF`, [macro.lef_path]);
    add(`Macro ${macro.name} GDS`, [macro.gds_path]);
    add(`Macro ${macro.name} Liberty`, [macro.lib_path]);
  }
  add("Co-simulation", [project.cosim_setup?.analog_netlist, ...(project.cosim_setup?.digital_sources ?? [])]);
  add("Analog layout", [project.analog_setup?.layout_path]);
  add("PEX netlist", [project.analog_setup?.pex_netlist_path]);
  return refs;
}

function remapConfig(value: unknown, path: string, move: Move): unknown {
  if (typeof value === "string") {
    if (!configHits(value, path).length) return value;
    const next = value.split(/(\s+)/).map(v => pathLike(v) && refers(v, path) ? move(v) : v).join("").trim();
    return next || undefined;
  }
  if (Array.isArray(value)) return value.map(v => remapConfig(v, path, move)).filter(v => v !== undefined);
  if (value && typeof value === "object") return remapObject(value as Record<string, unknown>, path, move);
  return value;
}

function remapObject(value: Record<string, unknown>, path: string, move: Move) {
  return Object.fromEntries(Object.entries(value).flatMap(([key, v]) => {
    const next = remapConfig(v, path, move);
    return next === undefined && v !== undefined ? [] : [[key, next]];
  }));
}

/**
 * Follow a rename, or drop a deleted file. Returns the same object when the
 * project does not use the path. Macros keep a deleted LEF or GDS path because
 * both are required and placed instances still depend on the macro.
 */
export function remapProject(project: ProjectManifest, path: string, to?: string): ProjectManifest {
  if (!projectReferences(project, path).length) return project;
  const move: Move = file => !refers(file, path) ? file : to ? to + pathKey(file).slice(path.length) : "";
  const list = (files: string[]) => [...new Set(files.map(move).filter(Boolean))];
  const optional = (file?: string | null) => file ? move(file) || null : file;
  const next: ProjectManifest = {
    ...project,
    config: remapObject(project.config, path, move),
    source_files: list(project.source_files),
    macros: (project.macros ?? []).map(m => ({
      ...m, lef_path: move(m.lef_path) || m.lef_path, gds_path: move(m.gds_path) || m.gds_path,
      ...(m.lib_path ? { lib_path: optional(m.lib_path) } : {}),
    })),
  };
  if (project.sim_files) next.sim_files = list(project.sim_files);
  if (project.sim_profiles) next.sim_profiles = project.sim_profiles.flatMap(profile => {
    const testbench_file = move(profile.testbench_file);
    return testbench_file ? [{ ...profile, testbench_file,
      ...(profile.extra_sources ? { extra_sources: list(profile.extra_sources) } : {}),
      ...(profile.source_files_override ? { source_files_override: list(profile.source_files_override) } : {}),
    }] : [];
  });
  if (project.cosim_setup) next.cosim_setup = {
    ...project.cosim_setup,
    ...(project.cosim_setup.digital_sources ? { digital_sources: list(project.cosim_setup.digital_sources) } : {}),
    ...(project.cosim_setup.analog_netlist ? { analog_netlist: optional(project.cosim_setup.analog_netlist) } : {}),
  };
  if (project.analog_setup) next.analog_setup = {
    ...project.analog_setup,
    ...(project.analog_setup.layout_path ? { layout_path: optional(project.analog_setup.layout_path) } : {}),
    ...(project.analog_setup.pex_netlist_path ? { pex_netlist_path: optional(project.analog_setup.pex_netlist_path) } : {}),
  };
  return next;
}
