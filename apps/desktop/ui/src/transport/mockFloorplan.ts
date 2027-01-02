import type { FloorplanValidationResponse, MacroLefInfo, ProjectManifest } from "../contracts/protocol";
import { editorPlan, geometry, orientations, parseRect } from "../floorplan";
import { workspacePath } from "./workspace";

type Files = ReadonlyMap<string, { content?: string }>;

export function inspectLef(files: Files, path: string): MacroLefInfo {
  const lef_path = workspacePath(path);
  const text = files.get(lef_path)?.content?.replace(/#.*$/gm, "");
  const macro_name = text?.match(/\bMACRO\s+(\S+)/i)?.[1];
  const size = text?.match(/\bSIZE\s+([\d.]+)\s+BY\s+([\d.]+)\s*;/i);
  if (!/\.lef$/i.test(path) || !text || !macro_name || !size || !(+size[1] > 0 && +size[2] > 0))
    throw new Error("Expected a workspace LEF with MACRO and SIZE.");
  const blocks = Array.from(text.matchAll(/\bPIN\s+(\S+)([\s\S]*?)(?=\bPIN\s|\bEND\s+\1\b|$)/gi),
    ([, name, body]) => ({ name, body, use: body.match(/\bUSE\s+(\w+)/i)?.[1].toUpperCase() }));
  const pins = blocks.map(({ name, body }) => ({
    name, direction: body.match(/DIRECTION\s+(\w+)/i)?.[1], layer: body.match(/LAYER\s+(\w+)/i)?.[1],
    bounds_um: parseRect(body.match(/RECT\s+([^;]+)/i)?.[1]),
  }));
  function supplies(use: string, fallback: RegExp) {
    const explicit = blocks.filter(pin => pin.use === use);
    return (explicit.length ? explicit : blocks.filter(pin => !pin.use && fallback.test(pin.name))).map(pin => pin.name);
  }
  return { lef_path, macro_name, width_um: +size[1], height_um: +size[2], pins,
    power_pins: supplies("POWER", /^(vccd1|VPWR|VDD|VDDCE)$/i),
    ground_pins: supplies("GROUND", /^(vssd1|VGND|VSS|VSSE)$/i),
    class_name: text.match(/CLASS\s+(\w+)/i)?.[1] };
}

function overridesPdn({ config, backend_id }: ProjectManifest) {
  const libre = backend_id === "librelane";
  if (!libre && config.PDN_TCL) return true;
  const extra = libre ? config.extra_json : config.extra_mk_vars;
  return Object.hasOwn(extra ?? {}, libre ? "PDN_MACRO_CONNECTIONS" : "PDN_TCL");
}

export function validate(files: Files, project: ProjectManifest): FloorplanValidationResponse {
  const plan = editorPlan(project);
  const library = new Map<string, MacroLefInfo>();
  const issues: FloorplanValidationResponse["issues"] = [];
  for (const m of project.macros) {
    for (const path of [m.lef_path, m.gds_path, ...(m.lib_path ? [m.lib_path] : [])]) {
      if (files.get(path)?.content == null)
        issues.push({ severity: "error", code: "missing_macro_file", message: "Missing file for " + m.name + " · " + path });
    }
    if (files.has(m.lef_path)) library.set(m.name, inspectLef(files, m.lef_path));
  }
  for (const { instance_name, macro_name, orientation } of plan.macro_placements) {
    if (!project.macros.some(m => m.name === macro_name))
      issues.push({ severity: "error", code: "missing_macro_ref", instance_name, message: "Unknown macro " + macro_name });
    if (!orientations.includes(orientation))
      issues.push({ severity: "error", code: "invalid_orientation", instance_name, message: "Invalid orientation " + orientation });
  }
  const seen = new Map<string, string>();
  for (const { edge, patterns } of plan.io_pin_groups) {
    for (const pattern of patterns) {
      if (seen.has(pattern) && seen.get(pattern) !== edge)
        issues.push({ severity: "warning", code: "duplicate_pin_pattern", message: pattern + " occurs on multiple edges." });
      seen.set(pattern, edge);
    }
  }
  const layout = geometry(plan, library);
  issues.push(...layout.issues);
  const [x, y, right, top] = plan.core_area_um;
  const core_area_um2 = (right - x) * (top - y);
  const macro_coverage_pct = 100 * layout.area / core_area_um2;
  if (macro_coverage_pct > 70)
    issues.push({ severity: "warning", code: "high_macro_coverage", message: "Macros occupy over 70% of the core." });
  if (!overridesPdn(project)) {
    for (const { name, power } of project.macros) {
      if (power?.connect_pdn === false || (power?.vdd_pin.trim() && power.gnd_pin.trim())) continue;
      const placed = plan.macro_placements.find(p => p.macro_name === name);
      if (placed) issues.push({ severity: "warning", code: "macro_missing_power_pins", instance_name: placed.instance_name,
        message: "Configure the power and ground pins for " + name + " before running PDN." });
    }
  }
  return { issues, valid: !issues.some(i => i.severity === "error"), macro_area_um2: layout.area, core_area_um2, macro_coverage_pct };
}

// The offline preview shows connections only. The backend builds the platform-specific grid.
function pdnPreview(project: ProjectManifest) {
  const tcl: string[] = [], connections: string[] = [];
  if (overridesPdn(project)) return { tcl, connections };
  const [vdd, gnd] = /^sky130/i.test(project.pdk) ? ["VPWR", "VGND"] : ["VDD", "VSS"];
  for (const { name, power } of project.macros) {
    if (!power || power.connect_pdn === false || !power.vdd_pin.trim() || !power.gnd_pin.trim()) continue;
    const { vdd_pin, gnd_pin } = power;
    if (![vdd_pin, gnd_pin].every(pin => /^[A-Za-z_][A-Za-z0-9_]*$/.test(pin)))
      throw new Error("Invalid supply pin for " + name + ". Use a pin identifier.");
    const instances = project.floorplan?.macro_placements.filter(p => p.macro_name === name) ?? [];
    for (const instance of instances.length ? instances.map(p => p.instance_name) : [".*"]) {
      if (instance !== ".*" && !/^[\w/.\[\]:-]+$/.test(instance)) throw new Error("Invalid macro instance name.");
      if (project.backend_id === "librelane") connections.push([instance, vdd, gnd, vdd_pin, gnd_pin].join(" "));
      else {
        const pattern = instance === ".*" ? instance : "^" + instance.replace(/[.\[\]]/g, "\\$&") + "$";
        tcl.push(
          `add_global_connection -net ${vdd} -inst_pattern {${pattern}} -pin_pattern {^${vdd_pin}$} -power`,
          `add_global_connection -net ${gnd} -inst_pattern {${pattern}} -pin_pattern {^${gnd_pin}$} -ground`,
        );
      }
    }
  }
  return { tcl, connections };
}

export function floorplanConfig(project: ProjectManifest) {
  const { macros, floorplan, backend_id } = project;
  const files: Record<string, string> = {};
  const lines: string[] = [];
  const settings: Record<string, unknown> = {};
  const { tcl, connections } = pdnPreview(project);
  if (connections.length) settings.PDN_MACRO_CONNECTIONS = connections;
  if (tcl.length) {
    lines.push("export PDN_TCL = pdn_macros.tcl");
    files["pdn_macros.tcl"] = ["# Mock macro power connections", ...tcl, "global_connect"].join("\n");
  }
  const placements = floorplan?.macro_placements ?? [];
  const groups = floorplan?.io_pin_groups ?? [];
  if (backend_id === "librelane") {
    if (macros.length) settings.MACROS = Object.fromEntries(macros.map(m => [m.name, {
      lef: [m.lef_path], gds: [m.gds_path], ...(m.lib_path && { lib: { "*": [m.lib_path] } }),
      instances: Object.fromEntries(placements.filter(p => p.macro_name === m.name)
        .map(p => [p.instance_name, { location: [p.x_um, p.y_um], orientation: p.orientation }])),
    }]));
    const halos = placements.flatMap(p => p.halo_um ? [p.halo_um] : []);
    if (halos.length) settings.PL_MACRO_HALO = [Math.max(...halos.flatMap(h => [h[0], h[2]])),
      Math.max(...halos.flatMap(h => [h[1], h[3]]))];
    if (groups.length) {
      settings.FP_PIN_ORDER_CFG = "pin_order.cfg";
      files["pin_order.cfg"] = groups.flatMap(g => ["#" + g.edge[0].toUpperCase(),
        ...(g.spacing_multiplier ? ["#@min_distance=" + g.spacing_multiplier] : []), ...g.patterns]).join("\n");
    }
  } else {
    for (const [key, field] of [["LEFS", "lef_path"], ["GDS", "gds_path"], ["LIBS", "lib_path"]] as const) {
      const paths = macros.map(m => m[field]).filter(Boolean);
      if (paths.length) lines.push("export ADDITIONAL_" + key + " = " + paths.join(" "));
    }
    if (placements.length) {
      lines.push("export MACRO_PLACEMENT_TCL = macro_placement.tcl");
      files["macro_placement.tcl"] = placements.flatMap(p => [
        `place_macro -macro_name ${p.instance_name} -location {${p.x_um} ${p.y_um}} -orientation ${p.orientation}`,
        ...(p.halo_um ? [`set_macro_halo -macro_name ${p.instance_name} -halo {${p.halo_um.join(" ")}}`] : []),
      ]).join("\n");
    }
    if (groups.length) {
      lines.push("export IO_CONSTRAINTS = io_constraints.tcl");
      const region = { north: "top", south: "bottom", east: "right", west: "left" };
      files["io_constraints.tcl"] = groups.map(g =>
        `set_io_pin_constraint -region ${region[g.edge]}:* -pin_names {${g.patterns.join(" ")}}`).join("\n");
    }
  }
  return { files, lines, settings };
}
