import { extraSettings } from "../signoffModel";
import { configuredNames, measuredNames, renameSpec, unknownSpecs } from "../specCheck";
import { needsSdc } from "../rtlTools";
import type {
  InspectTestbenchesRequest, TestbenchInfo,
  ImportFilelistResponse, PreflightIssue, ProjectManifest, RtlPortInfo, RtlScanReport, WorkspaceEntry,
} from "../contracts/protocol";
import { inside, parentDir, workspacePath } from "./workspace";

type Files = ReadonlyMap<string, WorkspaceEntry & { content?: string }>;
export const ignored = /(^|\/)(\.[^/]+|node_modules|target)(\/|$)/;
const uncomment = (text: string) => text.replace(/\/\*[\s\S]*?\*\/|\/\/[^\n]*/g, "");
function clockRank(name: string) {
  const index = ["clk", "clock", "clk_i"].indexOf(name.toLowerCase());
  return index >= 0 ? index : /_clk$/i.test(name) ? 3 : 4;
}

// Lightweight ANSI port parsing for the in-memory demo, including grouped bus declarations.
function moduleInfo(name: string, body: string) {
  const params = Array.from(body.matchAll(/\bparameter\s+[^,;=]*?\b(\w+)\s*=\s*([^,;)]+)/g),
    m => ({ name: m[1], default_value: m[2].trim() }));
  const inputs: string[] = [];
  const clocks: string[] = [];
  const ports: RtlPortInfo[] = [];
  for (const m of body.matchAll(/\b(input|output|inout)\b([^;)]*?)(?=\b(?:input|output|inout)\b|[;)])/g)) {
    const width = m[2].match(/\[\s*(\w+)\s*(?:-\s*(\d+))?\s*:\s*(\d+)\s*\]/);
    const high = width && Number(params.find(p => p.name === width[1])?.default_value ?? width[1]) - Number(width[2] ?? 0);
    const bits = width && high != null && Number.isFinite(high) ? Math.abs(high - Number(width[3])) + 1 : 1;
    for (const part of m[2].split(",")) {
      const port = part.trim().match(/(\w+)$/)?.[1];
      if (!port) continue;
      if (m[1] === "input") inputs.push(port);
      if (m[1] === "input" && !width && /^(?:[a-z0-9_]*clk|clock)(?:_i)?$/i.test(port)
          && !/(?:^|_)(?:en|enable|rst|reset|sel|select)_/i.test(port)) clocks.push(port);
      ports.push({ name: port, direction: m[1], width: bits });
    }
  }
  // Match direct instantiations after the module header, including parameter overrides.
  const instances = Array.from(body.slice(body.indexOf(";") + 1).matchAll(
    /(?:^|;|\b(?:begin|end)\b)\s*([a-zA-Z_]\w*)(?:\s*#\s*\([^;]*?\)\s*|\s+)([a-zA-Z_]\w*)\s*\(/g),
    ([, module_name, instance_name]) => ({ module_name, instance_name }))
    .filter(m => !["if", "for", "always_comb", "assert", "else", "assign"].includes(m.module_name));
  const pins = ports.reduce((total, p) => total + (p.width ?? 1), 0);
  return { name, params, inputs, pins, ports, instances, clocks: clocks.sort((a,b) => clockRank(a) - clockRank(b)) };
}

function analyze(files: Files, paths: string[], target?: string) {
  const report: RtlScanReport = {
    rtl_files: [], package_files: [], testbench_files: [], sim_helper_files: [],
    detected_modules: [], top_parameters: [], top_ports: [], macro_instances: [],
  };
  const modules: ReturnType<typeof moduleInfo>[] = [];
  const roots = paths.map(path => workspacePath(path, true));
  for (const [path, file] of files) {
    if (file.is_dir || ignored.test(path) || !/\.s?vh?$/i.test(path)) continue;
    if (roots.length && !roots.some(root => !root || inside(path, root))) continue;
    const name = file.name;
    const text = uncomment(file.content ?? "");
    if (/^(tb[._]|testbench)|_tb\.|testbench/i.test(name) ||
        (!/\b(input|output|inout)\b/.test(text) && /\binitial\b/.test(text) && /\$(finish|dumpvars)\b/.test(text))) {
      report.testbench_files.push(path);
    } else if (/assertion|scoreboard/i.test(name) || /\bassert\s+property\b/.test(text)) {
      report.sim_helper_files.push(path);
    } else {
      if (/pkg.*\.sv$|\.s?vh$/i.test(name) || /\bpackage\s+\w+\s*;/.test(text)) report.package_files.push(path);
      else report.rtl_files.push(path);
      for (const m of text.matchAll(/\bmodule\s+(\w+)\b([\s\S]*?)(?:\bendmodule\b|$)/g)) modules.push(moduleInfo(m[1], m[2]));
    }
  }
  report.rtl_files.unshift(...report.package_files);
  report.detected_modules = [...new Set(modules.map(m => m.name))];
  const instantiated = new Set(modules.flatMap(m => m.instances.map(i => i.module_name)));
  const top = modules.find(m => m.name === target) ?? modules.find(m => !instantiated.has(m.name));
  if (top) {
    report.suggested_top_module = top.name;
    report.detected_clocks = top.clocks;
    report.suggested_clock_port = top.clocks[0];
    report.top_ports = top.ports;
    report.macro_instances = top.instances;
    report.estimated_io_pins = top.pins;
    report.top_parameters = top.params;
  }
  return { report, modules };
}

export function scan(files: Files, paths: string[] = [], target?: string) {
  return analyze(files, paths, target).report;
}

export function preflight(files: Files, project: ProjectManifest) {
  const issues: PreflightIssue[] = [];
  const { source_files: sources, config, top_module } = project;
  for (const path of sources) {
    if (files.get(path)?.content == null) issues.push({
      code: "missing_source", severity: "error", title: "Missing source", detail: path,
    });
  }
  if (project.backend_id === "librelane" && /^(sky130|gf180mcu)/i.test(project.pdk) && project.macros.length) {
    const settings = extraSettings(config.extra_json);
    if (!Object.hasOwn(settings, "PRIMARY_GDSII_STREAMOUT_TOOL")) issues.push({
      code: "librelane_macro_streamout_tool", severity: "warning",
      title: "LibreLane macro streamout may stall KLayout.Render with default Magic GDSII",
      detail: "Use KLayout for GDSII streamout when integrating hard macros.",
      quick_fix: { id: "set_librelane_klayout_streamout", label: "Use KLayout as Primary GDSII Streamout",
        description: "Set PRIMARY_GDSII_STREAMOUT_TOOL to klayout in Extra JSON.",
        action: { kind: "set_config", key: "extra_json",
          value: JSON.stringify({ ...settings, PRIMARY_GDSII_STREAMOUT_TOOL: "klayout" }) } },
    });
  }
  if (project.backend_id === "spice" && project.analog_setup?.sim_view === "post_layout_pex" &&
    !files.has(project.analog_setup.pex_netlist_path ?? "")) issues.push({
      code: "missing_pex", severity: "error", title: "Missing PEX netlist",
      detail: "Extract PEX or select a schematic simulation.",
    });
  if (project.backend_id === "spice") {
    const specs = String(config.specs ?? "");
    const measured = sources.flatMap(path => measuredNames(files.get(path)?.content ?? "")).concat(configuredNames(project));
    for (const { name, meant } of unknownSpecs(specs, measured)) issues.push({
      code: "unknown_spec", severity: "error", title: `Nothing measures '${name}'`,
      detail: `The specification '${name}' is neither a built-in metric nor the name of a measurement, so that every corner would fail it.`
        + (meant ? ` Did you mean '${meant}'?` : ""),
      quick_fix: meant ? { id: "rename_spec", label: "Use " + meant, description: "Correct the name in Specifications",
        action: { kind: "set_config", key: "specs", value: renameSpec(specs, name, meant) } } : null,
    });
  }
  if (project.backend_id !== "spice") {
    const { report, modules } = analyze(sources.length ? files : new Map(), sources);
    for (const path of [...report.testbench_files, ...report.sim_helper_files]) issues.push({
      code: "simulation_source", severity: "warning", title: "Simulation file in synthesis",
      detail: path + " · Remove it from Project Sources and select it in Run RTL Sim.",
    });
    const firstDesign = sources.findIndex(path => !report.package_files.includes(path));
    if (firstDesign >= 0 && report.package_files.some(path => sources.indexOf(path) > firstDesign)) issues.push({
      code: "package_order", severity: "warning", title: "Package follows design RTL",
      detail: "Use Packages First in Sources to move packages and headers before dependent modules.",
    });
    const top = modules.find(m => m.name === top_module);
    if (!top) issues.push({ code: "missing_top", severity: "error", title: "Top module not found", detail: top_module });
    else {
      const key = project.backend_id === "librelane" ? "CLOCK_PORT" : "clock_port";
      const clock = String(config[key] ?? "clk");
      const suggestion = top.clocks[0];
      if (needsSdc(project, top.clocks)) issues.push({
        severity: "warning", code: "multiple_clocks_without_sdc",
        title: "Multiple clock inputs detected without a custom SDC file",
        detail: "Detected clocks: " + top.clocks.join(", ") + ". Define clock periods and asynchronous clock groups.",
      });
      if (!top.inputs.includes(clock)) issues.push({
        code: "clock_port", severity: "warning", title: "Clock port not found", detail: top_module + " · " + clock,
        quick_fix: suggestion ? { id: "clock", label: "Use " + suggestion, description: "Set the detected clock port",
          action: { kind: "set_config", key, value: suggestion } } : null,
      });
      if (top.pins >= 250 && !(config.die_area || config.DIE_AREA)) issues.push({
        code: "high_io", severity: "warning", title: "High IO count",
        detail: top.pins + " estimated pins. Consider setting an explicit die area in Flow Config.",
      });
    }
  }
  return { issues, ready: !issues.some(issue => issue.severity === "error") };
}

export function parseFilelist(files: Files, path: string, text: string): ImportFilelistResponse {
  const result: ImportFilelistResponse = { source_files: [], include_dirs: [], defines: [], warnings: [] };
  function resolve(token: string) {
    const stack = parentDir(path).split("/").filter(Boolean);
    if (/^([\\/]|[a-z]:)/i.test(token)) throw new Error("Use workspace-relative paths.");
    for (const part of token.replaceAll("\\", "/").split("/")) {
      if (part === "..") {
        if (!stack.pop()) throw new Error("Filelist path escapes the workspace.");
      } else if (part && part !== ".") stack.push(part);
    }
    const relative = workspacePath(stack.join("/"), true);
    if (files.has(relative) || token.includes("..")) return relative;
    return files.has(token) ? token : relative;
  }
  const tokens = text.replace(/(\/\/|#).*$/gm, "").trim().split(/\s+/).filter(Boolean);
  for (const token of tokens) {
    if (token.startsWith("+incdir+")) result.include_dirs.push(...token.slice(8).split("+").map(resolve));
    else if (token.startsWith("+define+")) result.defines.push(...token.slice(8).split("+"));
    else if (token.startsWith("-D")) result.defines.push(token.slice(2));
    else if (/^[-+]/.test(token)) result.warnings.push("Unsupported option " + token);
    else {
      const file = resolve(token);
      if (!files.has(file)) result.warnings.push("File not found: " + file);
      result.source_files.push(file);
    }
  }
  return result;
}

// A small Verilog subset for offline fixtures. Live modes use openhighway-rtl.
export function inspect(files: Files, { project, extra_paths = [] }: InspectTestbenchesRequest) {
  const legacy = (path: string) => /(?:^|[./_-])(legacy|old|stub|deprecated|bak)(?=[./_-]|$)/i.test(path);
  const body = (path: string) => uncomment(files.get(path)?.content ?? "");
  const instances = (text: string) => [...new Set(Array.from(
    text.matchAll(/\b(\w+)(?=(?:\s*#\s*\([^;]*?\)\s*|\s+)\w+\s*\()/g), m => m[1],
  ).filter(name => !["module", "if", "else", "begin"].includes(name)))];
  const modules = (paths: string[]) => {
    const result = new Map<string, string>();
    for (const path of [...paths].sort((a,b) => +legacy(a) - +legacy(b))) {
      for (const [, name] of body(path).matchAll(/\bmodule\s+(\w+)/g))
        if (!result.has(name)) result.set(name, path);
    }
    return result;
  };
  const all = scan(files);
  const design = modules(project.source_files);
  const sim = project.sim_files ?? [];
  const helpers = modules([...sim, ...all.sim_helper_files]);
  const packages = project.source_files.filter(path => all.package_files.includes(path));
  const candidates = new Set([...sim, ...extra_paths, ...all.testbench_files]);
  const testbenches: TestbenchInfo[] = [];
  for (const path of candidates) {
    const text = body(path);
    if (!text || (!all.testbench_files.includes(path) && !/\binitial\b|\$dump/.test(text))) continue;
    const instantiated_modules = instances(text);
    const target_dut = instantiated_modules.find(m => design.has(m));
    const closure = new Set<string>();
    function visit(name: string) {
      const file = design.get(name);
      if (!file || closure.has(file)) return;
      closure.add(file);
      instances(body(file)).forEach(visit);
    }
    if (target_dut) visit(target_dut);
    const recommended_sources = target_dut ? [...packages, ...closure] : project.source_files;
    const recommended_helpers = instantiated_modules.flatMap(m => helpers.has(m) && !design.has(m) ? [helpers.get(m)!] : []);
    testbenches.push({
      path, top_module: text.match(/\bmodule\s+(\w+)/)?.[1], instantiated_modules, target_dut,
      recommended_sources: [...new Set(recommended_sources)], recommended_helpers: [...new Set(recommended_helpers)],
      is_legacy: legacy(path), has_dumpfile: /\$dump(file|vars)\b/.test(text),
      detected_plusargs: [...new Set(Array.from(text.matchAll(/\$(?:test|value)\$plusargs\s*\(\s*"(\w+)/g), m => m[1]))],
    });
  }
  return { testbenches: testbenches.sort((a,b) => +a.is_legacy - +b.is_legacy ||
    +(b.target_dut === project.top_module) - +(a.target_dut === project.top_module)) };
}
