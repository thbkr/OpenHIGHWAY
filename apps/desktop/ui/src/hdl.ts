import type { ProjectManifest, RtlSimulator, RtlSimRequest, TestbenchInfo } from "./contracts/protocol";

export function requiresTopModule(project: Pick<ProjectManifest, "domain" | "backend_id">) {
  return project.domain !== "analog" && project.backend_id !== "spice";
}

export function topModuleError(name: string, project?: ProjectManifest) {
  if (!name.trim()) return project && !requiresTopModule(project) ? "" : "Top Module is required.";
  if (!/^[a-z_][a-z0-9_]*$/i.test(name))
    return "Start with a letter or underscore. Use only A–Z, a–z, digits and underscores.";
  return "";
}

export function isPackageOrHeader(path: string) {
  return /pkg.*\.sv$|\.s?vh$/i.test(path.split(/[\\/]/).pop()!);
}

export function packagesFirst(paths: string[]) {
  const packages: string[] = [];
  const rest: string[] = [];
  for (const path of paths) {
    (isPackageOrHeader(path) ? packages : rest).push(path);
  }
  return [...packages, ...rest];
}

export function pathKey(path: string) {
  return path.replaceAll("\\", "/").replace(/^(\.\/)+/, "");
}

export function extraCandidates(files: string[], sources: string[], testbench: string) {
  const used = new Set([...sources, testbench.trim()].map(pathKey));
  return files.filter(file => {
    const key = pathKey(file);
    if (used.has(key) || !/\.s?v$/i.test(key)) return false;
    used.add(key);
    return true;
  });
}

export function simulationErrors({ top_module, plusargs = [] }: RtlSimRequest) {
  const top = top_module?.trim();
  // The executor permits '$' after the first character of a testbench identifier.
  const topError = top && !/^[a-z_][a-z0-9_$]*$/i.test(top) ? "Invalid testbench top module." : "";
  const argsError = plusargs.some(arg => !/^\+[a-z0-9_./:=,+%@-]+$/i.test(arg))
    ? "Each plusarg must start with + and contain no spaces or shell metacharacters."
    : "";
  return { topError, argsError };
}

export function simulationRequest(project: ProjectManifest, simulator: RtlSimulator, path: string,
  top: string, args: string, extras: string[], override?: string[]): RtlSimRequest {
  return {
    project,
    simulator,
    testbench_file: path.trim(),
    top_module: top.trim() || undefined,
    plusargs: args.trim() ? args.trim().split(/\s+/) : [],
    source_files_override: override,
    extra_sources: override === undefined ? extraCandidates(extras, project.source_files, path) : extras,
  };
}

export function simSettings(project: ProjectManifest, path: string, tb?: TestbenchInfo) {
  const saved = project.sim_profiles?.find(p => pathKey(p.testbench_file) === pathKey(path));
  return {
    path, simulator: saved?.simulator ?? "auto",
    mode: saved?.sim_mode ?? "rtl", build: saved?.build_profile ?? "fast_debug",
    args: saved?.plusargs?.join(" ") ?? "", top: saved?.top_module ?? "",
    design: saved?.source_files_override ?? tb?.recommended_sources ?? project.source_files,
    extras: saved?.extra_sources ?? tb?.recommended_helpers ?? [],
  };
}

export function withProfile(project: ProjectManifest, req: RtlSimRequest) {
  const { testbench_file, simulator, top_module, sim_mode, build_profile, extra_sources, source_files_override, plusargs } = req;
  const other = (project.sim_profiles ?? []).filter(p => pathKey(p.testbench_file) !== pathKey(testbench_file));
  return [...other, { testbench_file, simulator, top_module, sim_mode, build_profile, extra_sources, source_files_override, plusargs }];
}

// Link diagnostics back to workspace files even when the tool prints its container path.
export function sourceLinks(text: string, files: string[]) {
  return Array.from(text.matchAll(/((?:[a-z]:)?[^\s:"'()]+?\.s?vh?):(\d+)(?::(\d+))?/gi), match => {
    const path = pathKey(match[1]);
    const matches = files.filter(f => pathKey(f).endsWith("/" + path));
    const known = files.find(f => pathKey(f) === path) ?? files.find(f => path.endsWith("/" + pathKey(f)))
      ?? (matches.length === 1 ? matches[0] : undefined);
    return { index: match.index!, text: match[0], path: known ?? path, line: Number(match[2]), column: Number(match[3]) || 1 };
  });
}
