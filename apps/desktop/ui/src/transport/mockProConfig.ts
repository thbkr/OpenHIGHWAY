import type { ConfigField, ConfigSection, ProjectManifest } from "../contracts/protocol";
import { workspacePath } from "./workspace";

type Settings = ProjectManifest["config"];
const toggles = ["GRT_REPAIR_ANTENNAS", "RUN_MAGIC_DRC", "RUN_KLAYOUT_DRC", "RUN_LVS"];

export function proControls(orfs: boolean): ConfigSection {
  function field(key: string, label: string, field_type: ConfigField["field_type"] = { type: "string" },
    default_value: unknown = "", unit?: string): ConfigField {
    return { key, label, description: key, field_type, default_value, unit, required: false, advanced: true };
  }
  const number = (key: string, label: string, min: number, max: number, unit?: string) =>
    field(key, label, { type: "float", min, max }, null, unit);
  const choice = (key: string, options: string[]) => field(key, key, {
    type: "enum", options: options.map(value => ({ value, label: value || "PDK default" })),
  }, options[0]);
  return {
    id: "pro", title: "ASIC controls",
    description: "Set routing limits for a hard macro or supply additional tool settings.",
    fields: [
      field(orfs ? "verilog_defines" : "VERILOG_DEFINES", "Verilog Defines"),
      field(orfs ? "synth_hierarchical" : "SYNTH_NO_FLAT", "Preserve Hierarchy", { type: "boolean" }, false),
      field(orfs ? "custom_sdc_file" : "PNR_SDC_FILE", "Custom SDC File"),
      number(orfs ? "core_aspect_ratio" : "FP_ASPECT_RATIO", "Aspect Ratio", 0.2, 5),
      field(orfs ? "min_routing_layer" : "RT_MIN_LAYER", "Min Routing Layer"),
      field(orfs ? "max_routing_layer" : "RT_MAX_LAYER", "Max Routing Layer"),
      number(orfs ? "routing_layer_adjustment" : "GRT_ADJUSTMENT", "Routing Adjustment", 0, 0.95),
      ...(orfs ? [
        field("PDN_TCL", "PDN Script", { type: "file_path", extensions: ["tcl"] }),
        field("FOOTPRINT_TCL", "Footprint Script", { type: "file_path", extensions: ["tcl"] }),
        field("verilog_top_params", "Top Parameters"),
        number("core_margin", "Core Margin", 0, 500, "µm"),
        field("tns_end_percent", "TNS End", { type: "integer", min: 0, max: 100 }, null, "%"),
        number("setup_slack_margin", "Setup Slack Margin", 0, 50, "ns"),
        number("hold_slack_margin", "Hold Slack Margin", 0, 50, "ns"),
      ] : [
        choice("SYNTH_STRATEGY", ["", "AREA 0", "AREA 1", "AREA 2", "AREA 3", "DELAY 0", "DELAY 1", "DELAY 2", "DELAY 3", "DELAY 4"]),
        ...toggles.map(key => choice(key, ["default", "true", "false"])),
      ]),
      { ...field("build_as_macro", "Build as Hard Macro", { type: "boolean" }, false), advanced: false,
        description: "Leave the top power-strap layer free for the parent chip." },
      { ...field(orfs ? "extra_mk_vars" : "extra_json", orfs ? "Extra Make Variables" : "Extra JSON",
        { type: "key_value_map" }, {}), advanced: false },
    ],
  };
}

function words(value: unknown, params = false) {
  const parts = String(value ?? "").trim().split(/\s+/).filter(Boolean);
  if (parts.some(p => !/^[A-Za-z_]\w*(?:=[A-Za-z0-9_.'+-]+)?$/.test(p) || (params && !p.includes("="))))
    throw new Error(params ? "Use NAME=VALUE parameters." : "Use NAME or NAME=VALUE defines.");
  return parts;
}

function constraints(path: unknown) {
  const file = workspacePath(String(path));
  if (!/^[\w./-]+\.sdc$/i.test(file)) throw new Error("Use a workspace-relative .sdc file.");
  return file;
}

function layer(value: unknown) {
  if (!/^[A-Za-z_]\w*$/.test(String(value))) throw new Error("Invalid routing layer identifier.");
  return value;
}

function overrides(value: unknown): Settings {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error("Expected a JSON object.");
  return value as Settings;
}

function macroLayer(pdk: string) {
  if (/^sky130/i.test(pdk)) return "met4";
  if (/^gf180/i.test(pdk)) return "Metal4";
  if (/^ihp-/i.test(pdk)) return "TopMetal1";
  if (/^nangate45/i.test(pdk)) return "metal6";
  if (/^asap7/i.test(pdk)) return "M5";
}

export function libreSettings(config: Settings, pdk: string) {
  const { extra_json, build_as_macro, ...settings } = config;
  for (const [key, value] of Object.entries(settings)) {
    if (value == null || value === "" || (key === "SYNTH_NO_FLAT" && !value)) delete settings[key];
    else if (toggles.includes(key)) {
      if (value === "default") delete settings[key];
      else settings[key] = String(value) === "true";
    } else if (key === "VERILOG_DEFINES") settings[key] = words(value);
    else if (key === "PNR_SDC_FILE") settings[key] = constraints(value);
    else if (key === "RT_MIN_LAYER" || key === "RT_MAX_LAYER") layer(value);
  }
  if (settings.DIE_AREA) delete settings.FP_ASPECT_RATIO;
  if (build_as_macro) {
    settings.PDN_MULTILAYER = false;
    settings.RT_MAX_LAYER ??= macroLayer(pdk);
  }
  const extra = overrides(extra_json);
  if ("DESIGN_NAME" in extra && typeof extra.DESIGN_NAME !== "string") throw new Error("DESIGN_NAME must be a string.");
  if ("VERILOG_FILES" in extra && (!Array.isArray(extra.VERILOG_FILES) || extra.VERILOG_FILES.some(f => typeof f !== "string")))
    throw new Error("VERILOG_FILES must be an array of paths.");
  return { ...settings, ...extra };
}

export function orfsSettings(config: Settings, pdk: string, absolute: boolean, files: Record<string, string> = {}) {
  const lines: string[] = [];
  function emit(key: string, value: unknown) {
    if (value == null || value === "") return;
    if (!/^[A-Z_][A-Z0-9_]*$/.test(key) || !["number", "string", "boolean"].includes(typeof value)
      || /[\r\n`$;&|<>]/.test(String(value))) throw new Error("Unsafe Make setting: " + key);
    lines.push("export " + key + " = " + value);
  }
  for (const key of ["PDN_TCL", "FOOTPRINT_TCL"]) {
    if (config[key]) emit(key, workspacePath(String(config[key])));
  }
  const extra = overrides(config.extra_mk_vars);
  if (config.build_as_macro) {
    if (!config.max_routing_layer && !("MAX_ROUTING_LAYER" in extra)) emit("MAX_ROUTING_LAYER", macroLayer(pdk));
    if (!config.PDN_TCL && !("PDN_TCL" in extra)) {
      const script = files["pdn_macros.tcl"] ? "pdn_macros.tcl" : "pdn_macro_block.tcl";
      if (!files[script]) emit("PDN_TCL", script);
      files[script] = "# Mock macro grid: reserve the top strap layer for the parent chip.\n" + (files[script] ?? "");
    }
  }
  emit("VERILOG_TOP_PARAMS", words(config.verilog_top_params, true).join(" "));
  emit("VERILOG_DEFINES", words(config.verilog_defines).map(d => "-D" + d).join(" "));
  if (config.synth_hierarchical) emit("SYNTH_HIERARCHICAL", 1);
  if (config.custom_sdc_file) emit("SDC_FILE", constraints(config.custom_sdc_file));
  if (!absolute) {
    emit("CORE_ASPECT_RATIO", config.core_aspect_ratio);
    emit("CORE_MARGIN", config.core_margin);
  }
  for (const key of ["min_routing_layer", "max_routing_layer"]) {
    if (config[key]) emit(key.toUpperCase(), layer(config[key]));
  }
  emit("ROUTING_LAYER_ADJUSTMENT", config.routing_layer_adjustment);
  emit("TNS_END_PERCENT", config.tns_end_percent);
  const scale = /^asap7/i.test(pdk) ? 1000 : 1;
  for (const key of ["setup_slack_margin", "hold_slack_margin"]) {
    if (config[key] != null) emit(key.toUpperCase(), Number(config[key]) * scale);
  }
  for (const [key, value] of Object.entries(extra)) emit(key, value);
  return lines;
}
