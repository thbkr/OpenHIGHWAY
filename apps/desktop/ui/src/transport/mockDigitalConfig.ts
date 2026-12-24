import { floorplanConfig } from "./mockFloorplan";
import { libreSettings, orfsSettings } from "./mockProConfig";
import type { GeneratedConfigBundle, ProjectManifest } from "../contracts/protocol";

type Rect = [number, number, number, number];

function area(input: unknown, label: string): Rect | undefined {
  const raw = String(input ?? "").trim();
  if (!raw) return;
  const coords = raw.split(/\s+/).map(Number);
  const [x0, y0, x1, y1] = coords;
  if (coords.length !== 4 || !coords.every(Number.isFinite) || x1 <= x0 || y1 <= y0)
    throw new Error(label + " requires x0 y0 x1 y1 in µm with positive width and height.");
  return [x0, y0, x1, y1];
}

function inset([x0, y0, x1, y1]: Rect) {
  // Mock margin: 5% of the shorter die dimension on all sides.
  const gap = Math.min(x1 - x0, y1 - y0) * 0.05;
  return [x0 + gap, y0 + gap, x1 - gap, y1 - gap].map(n => +n.toPrecision(12));
}

export function mockDigitalConfig(project: ProjectManifest, config: ProjectManifest["config"]): GeneratedConfigBundle {
  const { top_module, source_files, backend_id } = project;
  const libre = backend_id === "librelane";
  const sv = source_files.some(path => /\.svh?$/i.test(path));
  const dieKey = libre ? "DIE_AREA" : "die_area";
  const coreKey = libre ? "CORE_AREA" : "core_area";
  const plan = floorplanConfig(project);
  const die = project.floorplan?.die_area_um ?? area(config[dieKey], dieKey);
  const core = project.floorplan?.core_area_um ?? area(config[coreKey], coreKey);
  if (core && !die) throw new Error(coreKey + " requires " + dieKey + ".");

  if (libre) {
    const { USE_SLANG, DIE_AREA, CORE_AREA, FP_CORE_UTIL, ...settings } = config;
    const slang = String(USE_SLANG);
    const output = {
      ...settings, ...plan.settings,
      DESIGN_NAME: top_module,
      VERILOG_FILES: source_files,
      USE_SLANG: slang === "auto" ? sv : slang === "true",
      ...(die ? { FP_SIZING: "absolute", DIE_AREA: die, CORE_AREA: core } : { FP_CORE_UTIL }),
    };
    return { files: { "config.json": JSON.stringify(libreSettings(output), null, 2), ...plan.files } };
  }

  const slang = config.hdl_frontend === "slang" || (config.hdl_frontend === "auto" && sv);
  const lines = [
    "# Mock ORFS config",
    "export DESIGN_NAME = " + top_module,
    "export PLATFORM = " + project.pdk,
    "export VERILOG_FILES = " + source_files.join(" "),
  ];
  if (slang) lines.push("export SYNTH_HDL_FRONTEND = slang");
  if (die) {
    lines.push("export DIE_AREA = " + die.join(" "), "export CORE_AREA = " + (core ?? inset(die)).join(" "));
  } else lines.push("export CORE_UTILIZATION = " + config.core_utilization);
  lines.push("export PLACE_DENSITY = " + config.place_density);
  lines.push(...orfsSettings(config, project.pdk, !!die));
  const files: Record<string, string> = { "config.mk": [...lines, ...plan.lines].join("\n"), ...plan.files };
  if (!config.custom_sdc_file)
    files["constraint.sdc"] = `create_clock -name core_clock -period ${config.clock_period_ns} [get_ports ${config.clock_port}]\n`;
  return { files };
}
