import type { BackendInfo, ProjectManifest } from "./contracts/protocol";

const aliases = new Map([
  ["gf180mcuD", "gf180"], ["gf180", "gf180mcuD"],
  ["sky130A", "sky130hd"], ["sky130hd", "sky130A"],
]);

const equivalents = [
  ["clock_period_ns", "CLOCK_PERIOD"], ["clock_port", "CLOCK_PORT"],
  ["core_utilization", "FP_CORE_UTIL"], ["custom_sdc_file", "PNR_SDC_FILE"],
  ["die_area", "DIE_AREA"], ["core_area", "CORE_AREA"],
];

// The backend being left was edited last, so its shared settings replace the ones from an earlier visit.
function carryOver({ backend_id, config }: ProjectManifest, next: string, earlier: ProjectManifest["config"] = {}) {
  const result = { ...earlier };
  if (![backend_id, next].every(id => id === "orfs" || id === "librelane")) return result;
  for (const pair of equivalents) {
    const [from, to] = backend_id === "orfs" ? pair : [pair[1], pair[0]];
    if (Object.hasOwn(config, from)) result[to] = config[from];
    else delete result[to];
  }
  return result;
}

export function createBackendSwitcher() {
  // Only PDK preferences are session-local. Configs belong to the manifest.
  const projects = new Map<string, Map<string, string>>();
  return (project: ProjectManifest, next: BackendInfo, ask: (message: string) => boolean | Promise<boolean>) => {
    if (next.id === project.backend_id) return;
    const cache = projects.get(project.id) ?? new Map<string, string>();
    const priorPdk = cache.get(next.id);
    const saved = project.backend_configs?.[next.id];
    const supported = next.supported_pdks;
    const compatible = supported.includes(project.pdk) ? project.pdk :
      supported.find(pdk => pdk === aliases.get(project.pdk));
    const pdk = compatible ?? (priorPdk && supported.includes(priorPdk) ? priorPdk : supported[0]);
    if (!pdk) return;

    const changes = [];
    if (!compatible) changes.push(`Change PDK from ${project.pdk} to ${pdk}?`);
    if (!saved && Object.keys(project.config).length)
      changes.push(`Carry over compatible settings and use defaults for other fields in ${next.display_name || next.id}? Your ${project.backend_id} settings will be saved with the project.`);
    const apply = (approved: boolean) => {
      if (!approved) return;
      cache.set(project.backend_id, project.pdk);
      projects.set(project.id, cache);
      return { ...project, backend_id: next.id, pdk,
        backend_configs: { ...project.backend_configs, [project.backend_id]: project.config },
        config: carryOver(project, next.id, saved) };
    };
    const decision = changes.length ? ask(changes.join("\n")) : true;
    return typeof decision === "boolean" ? apply(decision) : decision.then(apply);
  };
}
