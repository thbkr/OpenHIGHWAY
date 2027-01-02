import { physicalLayout } from "../layoutFormats";
import type {
  AnalogPexRequest, AnalogPexResult, AnalogSimView, AnalogVerifyRequest, AnalogVerifyResult, AppEvent,
  PackageDigitalMacroRequest, PackageDigitalMacroResponse,
  MacroPinSpec, PackageAnalogMacroRequest, PackageAnalogMacroResponse, RunMetrics,
} from "../contracts/protocol";
import { corners } from "../demo";
import { analogTop } from "../signoffModel";
import type { OpenHighwayClient } from "./client";
import { workspacePath, type WorkspaceClient } from "./workspace";

export function simulationMetrics(sim_view: AnalogSimView = "schematic", succeeded = true): RunMetrics {
  const analog_corners = !succeeded ? [] : sim_view === "schematic" ? corners : corners.map((c, i) => ({
    ...c, dc_gain_db: c.dc_gain_db! - .7, ugbw_hz: c.ugbw_hz! * [.88, .82, .94][i],
    phase_margin_deg: c.phase_margin_deg! - [4, 8, 3][i], gain_margin_db: c.gain_margin_db! - 1.5,
    power_mw: c.power_mw! * 1.025, integrated_noise_uvrms: c.integrated_noise_uvrms! * 1.07,
  }));
  // The slow corner misses its gain. With parasitics, the fast corner also misses its phase margin.
  const checked = analog_corners.map(c => !c.passed ? { ...c, failed_specs: ["dc_gain_db: " + c.dc_gain_db!.toFixed(1) + " < 60"] }
    : c.phase_margin_deg! < 60 ? { ...c, passed: false, failed_specs: ["phase_margin_deg: " + c.phase_margin_deg!.toFixed(1) + " < 60"] } : c);
  return { analog_corners: checked, extra: { sim_view } };
}

type Job = "verify" | "pex";
const ports = ["INP", "INN", "OUT", "VDD", "VSS"];
function layoutPorts(path: string) {
  return /missing_pin/i.test(path) ? ["INP", "OUT", "VDD", "VSS", "SUB"] : ports;
}
const verifyFile = (id: string) => ".openhighway-work/" + id + "/analog-verify/result.json";
const supported = (pdk: string) => /^(sky130|gf180mcu|ihp-sg13g2)/i.test(pdk);

export class MockPhysical {
  private jobs = new Map<string, { kind: Job; abort: () => void }>();
  constructor(private workspace: WorkspaceClient & Pick<OpenHighwayClient, "fingerprintProject">, private emit: (event: AppEvent) => void) {}

  private async layout(path: string) {
    if (!physicalLayout.test(path)) throw new Error("Choose a GDS, OASIS or Magic layout.");
    return this.workspace.readWorkspaceFile(path);
  }

  cancel(projectId: string, kind: Job) {
    const job = this.jobs.get(projectId);
    if (job?.kind !== kind) return { cancelled: false };
    job.abort();
    return { cancelled: true };
  }

  private async execute<T>(id: string, kind: Job, path: string, steps: string[], finish: () => Promise<T>) {
    if (this.jobs.has(id)) throw new Error("Verification or PEX already running.");
    let seq = 0;
    const log = (text: string) => this.emit({ event: "log_batch", run_id: "analog-" + kind + "-" + id,
      lines: [{ seq: ++seq, timestamp: new Date().toISOString(), node_id: "analog_" + kind, severity: "info", text }] });
    let rejectStep: (() => void) | undefined;
    let cancelled = false;
    this.jobs.set(id, { kind, abort() { cancelled = true; rejectStep?.(); } });
    try {
      await this.layout(path);
      for (const step of steps) {
        if (cancelled) break;
        log(step);
        await new Promise<void>(resolve => {
          const timer = setTimeout(resolve, 280);
          rejectStep = () => { clearTimeout(timer); resolve(); };
        });
      }
      if (cancelled) {
        log("Cancelled");
        throw new Error("Cancelled");
      }
      const result = await finish();
      log("Finished");
      return result;
    } finally { this.jobs.delete(id); }
  }

  async verify({ project, layout_path, cell_name, run_drc = true, run_lvs = true }: AnalogVerifyRequest): Promise<AnalogVerifyResult> {
    if (!run_drc && !run_lvs) throw new Error("Select DRC or LVS.");
    const { id, pdk } = project;
    const base = { cell_name: cell_name ?? analogTop(project), layout_path, supported: supported(pdk) };
    if (!base.supported) return { ...base, passed: false, detail: "Unsupported PDK", duration_ms: 0 };
    const steps = ["Magic · Loading " + layout_path, ...(run_drc ? ["Magic · Checking design rules"] : []),
      ...(run_lvs ? ["Magic · Extracting devices", "Netgen · Comparing schematic and layout"] : [])];
    const inputs = this.workspace.fingerprintProject({ project });
    return this.execute(id, "verify", layout_path, steps, async () => {
      const dir = ".openhighway-work/" + id + "/analog-verify/";
      const mismatch = /missing_pin/i.test(layout_path);
      const { analog_verify_fingerprint } = await inputs;
      const rules = mismatch ? [{ rule: "Metal1 spacing", count: 2 }, { rule: "Contact enclosure", count: 1 }] : [];
      const drc = run_drc ? { passed: !mismatch, rules, violation_count: mismatch ? 3 : 0, duration_ms: 312,
        report_path: dir + "drc.rpt", detail: "Magic design rule check" } : null;
      const lvs = run_lvs ? { supported: true, passed: !mismatch, error_count: mismatch ? 1 : 0, duration_ms: 426,
        report_path: dir + "lvs.rpt", matched_nets: mismatch ? 17 : 18, matched_devices: 12,
        mismatches: mismatch ? [{ kind: "port", summary: "INN is missing in the layout." }] : [],
        detail: mismatch ? "Port mismatch" : "Circuits match uniquely." } : null;
      if (drc) await this.workspace.writeWorkspaceFile(drc.report_path,
        [drc.detail, ...rules.map(r => r.rule + " · " + r.count), "Violations: " + drc.violation_count].join("\n"), true);
      if (lvs) await this.workspace.writeWorkspaceFile(lvs.report_path,
        ["Netgen LVS", lvs.detail, ...lvs.mismatches.map(m => m.summary)].join("\n"), true);
      const result = { ...base, drc, lvs, pdk_mapped: pdk, passed: !mismatch, duration_ms: steps.length * 280,
        sources_fingerprint: analog_verify_fingerprint,
        detail: mismatch ? "Review the layout reports." : "Requested checks passed." };
      await this.workspace.writeWorkspaceFile(verifyFile(id), JSON.stringify(result), true);
      return result;
    });
  }

  async latestVerify(id: string): Promise<AnalogVerifyResult | null> {
    return this.workspace.readWorkspaceFile(verifyFile(id)).then(file => JSON.parse(file.content), () => null);
  }

  async extract({ project, layout_path, cell_name, mode = "c_only", cthresh_ff, rthresh_ohm, output_path }: AnalogPexRequest): Promise<AnalogPexResult> {
    const { id, pdk } = project;
    if ([cthresh_ff, rthresh_ohm].some(n => n != null && (!Number.isFinite(n) || n < 0)))
      throw new Error("Thresholds must be finite and non-negative.");
    const cell = cell_name ?? analogTop(project);
    const base = { mode, cell_name: cell, supported: supported(pdk) };
    if (!base.supported) return { ...base, pex_netlist_path: "", parasitic_caps: 0, parasitic_resistors: 0,
      port_order_matched: false, warnings: ["Unsupported PDK"], duration_ms: 0 };
    const steps = ["Magic · Loading " + layout_path, "Extracting coupling capacitances",
      ...(mode === "rc" ? ["Extracting distributed resistance"] : []), "Matching subcircuit ports"];
    return this.execute(id, "pex", layout_path, steps, async () => {
      const path = output_path ?? `.openhighway-work/${id}/pex/${cell}_pex_${mode}.spice`;
      const matched = !/missing_pin/i.test(layout_path);
      const extracted = layoutPorts(layout_path);
      const caps = Math.round(92 / (1 + (cthresh_ff ?? .01)));
      const resistors = mode === "rc" ? Math.round(140 / (1 + (rthresh_ohm ?? 10) / 50)) : 0;
      const netlist = [".subckt " + cell + " " + extracted.join(" "),
        ...Array.from({ length: caps }, (_, i) => `C${i} OUT VSS ${(cthresh_ff ?? .01) + i / 10}f`),
        ...Array.from({ length: resistors }, (_, i) => `R${i} OUT n${i} ${(rthresh_ohm ?? 10) + i}`), ".ends " + cell];
      await this.workspace.writeWorkspaceFile(path, netlist.join("\n"), true);
      return { ...base, pdk_mapped: pdk, pex_netlist_path: path, parasitic_caps: caps, parasitic_resistors: resistors,
        port_order_matched: matched, schematic_ports: ports, extracted_ports: extracted, duration_ms: steps.length * 280,
        warnings: matched ? [] : ["Check the INN and SUB labels in the layout."] };
    });
  }

  async packageMacro(req: PackageAnalogMacroRequest): Promise<PackageAnalogMacroResponse> {
    const layout = await this.layout(req.layout_path);
    const name = req.macro_name ?? analogTop(req.project);
    const overrides = req.pins ?? [];
    const inferred: MacroPinSpec[] = layoutPorts(req.layout_path).filter(p => !overrides.some(o => o.name.toUpperCase() === p)).map(name => ({
      name, role: name === "VDD" ? "power" : name === "VSS" ? "ground" : "analog_io",
    }));
    const pins = [...overrides, ...inferred].map(pin => ({ ...pin, capacitance_pf: pin.capacitance_pf ?? .02 }));
    const result = await this.writePackage(req, name, layout, pins, "analog");
    return { ...result, warnings: inferred.length ? ["Review inferred roles for " + inferred.map(p => p.name).join(", ") + "."] : [] };
  }

  async packageDigitalMacro(req: PackageDigitalMacroRequest): Promise<PackageDigitalMacroResponse> {
    const { project } = req;
    const gds = (await this.workspace.listCheckpoints(project.id)).find(cp => cp.gds_path)?.gds_path;
    if (!gds || project.backend_id === "spice") throw new Error("Run to GDSII before packaging a digital macro.");
    const name = req.macro_name ?? project.top_module;
    const pins: MacroPinSpec[] = [
      { name: "clk", role: "digital_in" }, { name: "out", role: "digital_out" },
      { name: "VPWR", role: "power" }, { name: "VGND", role: "ground" },
    ];
    const result = await this.writePackage(req, name, await this.layout(gds), pins, "digital");
    const { lib_path, macro_reference, blackbox_verilog_path, width_um, height_um, duration_ms } = result;
    return { macro_name: name, lef_path: result.lef_path, gds_path: result.gds_path, width_um, height_um,
      macro_reference, blackbox_verilog_path, lib_paths: lib_path ? [lib_path] : [], pin_count: pins.length, duration_ms };
  }

  private async writePackage(
    req: Pick<PackageDigitalMacroRequest, "output_dir" | "generate_liberty" | "include_blackbox_stub"> &
      Pick<PackageAnalogMacroRequest, "leakage_power_mw" | "add_obstructions">,
    name: string, layout: { path: string; content: string }, pins: MacroPinSpec[], kind: "digital" | "analog",
  ) {
    const stem = workspacePath(req.output_dir ?? "macros/" + name) + "/" + name;
    const direction = (p: MacroPinSpec) => p.role === "digital_in" ? "input" : p.role === "digital_out" ? "output" : "inout";
    const lef = [`MACRO ${name}`, "  CLASS BLOCK ;", "  SIZE 72 BY 46 ;",
      ...pins.map((p, i) => `  PIN ${p.name}
    DIRECTION ${direction(p).toUpperCase()} ;
    USE ${["power", "ground"].includes(p.role) ? p.role.toUpperCase() : "SIGNAL"} ;
    PORT
      LAYER met3 ;
      RECT ${i * 3} 0 ${i * 3 + 1} 2 ;
    END
  END ${p.name}`),
      ...(req.add_obstructions !== false ? ["  OBS\n    LAYER met2 ;\n    RECT 1 3 71 45 ;\n  END"] : []), "END " + name];
    const lib = [`library (${name}) {\n  time_unit : "1ns";\n  leakage_power_unit : "1mW";\n  capacitive_load_unit (1,pf);\n  voltage_unit : "1V";\n  cell (${name}) {\n    cell_leakage_power : ${req.leakage_power_mw ?? .1};`,
      ...pins.map(p => p.role === "power" || p.role === "ground" ?
        `    pg_pin (${p.name}) { pg_type : primary_${p.role}; }` :
        `    pin (${p.name}) { direction : ${direction(p)}; capacitance : ${p.capacitance_pf}; }`), "  }\n}"];
    const stub = `(* blackbox *) module ${name}(\n  ${pins.map(p => direction(p) + " " + p.name).join(",\n  ")}\n);\nendmodule\n`;
    const lef_path = stem + ".lef", gds_path = stem + ".gds", lib_path = req.generate_liberty === false ? "" : stem + ".lib";
    const blackbox_verilog_path = req.include_blackbox_stub === false ? "" : stem + ".bb.v";
    for (const [file, content] of [[lef_path, lef.join("\n")], [gds_path, /\.gds$/i.test(layout.path) ? layout.content : "Mock GDSII"],
      [lib_path, lib.join("\n")], [blackbox_verilog_path, stub]]) if (file) await this.workspace.writeWorkspaceFile(file, content, true);
    const vdd_pin = pins.find(p => p.role === "power")?.name, gnd_pin = pins.find(p => p.role === "ground")?.name;
    const power = vdd_pin && gnd_pin ? { vdd_pin, gnd_pin, connect_pdn: true } : null;
    return { macro_name: name, lef_path, gds_path, lib_path, blackbox_verilog_path, pins,
      macro_reference: { name, lef_path, gds_path, lib_path: lib_path || null, power, kind },
      width_um: 72, height_um: 46, duration_ms: 680 };
  }
}
