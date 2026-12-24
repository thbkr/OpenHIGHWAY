import type { ProjectManifest, RtlSimulator, RtlSimRequest } from "./contracts/protocol";

export function topModuleError(name: string) {
  if (!name.trim()) return "Top Module is required.";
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
