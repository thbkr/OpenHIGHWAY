import type { OpenHighwayClient } from "./transport/client";
import type { DeepScanResponse, ProjectManifest, RtlScanReport } from "./contracts/protocol";

export function sdcKey(project: ProjectManifest) {
  return project.backend_id === "librelane" ? "PNR_SDC_FILE" : "custom_sdc_file";
}

export function needsSdc(project: ProjectManifest, clocks?: string[]) {
  return (clocks?.length ?? 0) >= 2 && !String(project.config[sdcKey(project)] ?? "").trim();
}

export function scanBadge({ engine, cache_hit, duration_ms }: DeepScanResponse) {
  const name = engine === "rust_fallback" ? "Rust fallback" : engine.replaceAll("_", " ");
  return name + " · " + (cache_hit ? "cached" : duration_ms + " ms");
}

export function applyDeepScan(project: ProjectManifest, report: RtlScanReport, parameters: boolean) {
  const config = { ...project.config };
  const libre = project.backend_id === "librelane";
  if (report.suggested_clock_port) config[libre ? "CLOCK_PORT" : "clock_port"] = report.suggested_clock_port;
  const values = report.top_parameters.map(p => p.name + "=" + p.default_value);
  if (parameters && values.length) {
    if (libre) config.extra_json = { ...(config.extra_json as object), SYNTH_PARAMETERS: values };
    else config.verilog_top_params = values.join(" ");
  }
  return { ...project, config, top_module: report.suggested_top_module || project.top_module };
}

export async function scanProjectTop(client: OpenHighwayClient, project: ProjectManifest, refresh = false) {
  if (!project.source_files.length) throw new Error("Add RTL sources to the project first.");
  const { report } = await client.deepScanRtl({ project, force_refresh: refresh });
  if (report.suggested_top_module && report.suggested_top_module !== project.top_module)
    throw new Error("RTL scan found " + report.suggested_top_module + " instead of " + project.top_module + ". Check the project top.");
  return report;
}
