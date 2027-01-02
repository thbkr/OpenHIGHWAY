import { browserTitle, popup } from "../windows";
import type {
  AnalyzeDiagnosticsRequest, AnalyzeDiagnosticsResponse, AppEvent, FlowDiagnostic, RtlSimRequest,
  OpenDetachedWindowRequest, RunLvsRequest, LvsResult, RtlLintIssue, RtlLintRequest, RtlSimResult, WaveformEdgeRequest,
  RunMetrics, SweepPoint, SweepRecord, SweepRequest, WaveformQueryRequest,
} from "../contracts/protocol";
import { isPackageOrHeader, simulationErrors } from "../hdl";
import { runs } from "../demo";
import { analogAxes, digitalAxes, frontier } from "../pareto";
import { MockWorkspace } from "./mockWorkspace";
import { describe, findEdge, query, waveformFormat, type CosimTrace } from "./mockWaveforms";

function measurements(record: SweepRecord, point: SweepPoint, project: SweepRequest["project"]): RunMetrics {
  const config = { ...project.config, ...point.overrides };
  if (record.backend_id === "spice") {
    const v = Number(config.vdd_v ?? 1.8);
    return { extra: {}, analog_corners: runs[0].metrics.analog_corners.map(c => ({
      ...c, voltage_v: c.voltage_v * v / 1.8, dc_gain_db: c.dc_gain_db! + 15 * Math.log(v / 1.8),
      power_mw: c.power_mw! * (v / 1.8) ** 2, ugbw_hz: c.ugbw_hz! * v / 1.8,
    })) };
  }
  const period = Number(config.clock_period_ns ?? config.CLOCK_PERIOD ?? 10);
  const util = Number(config.core_utilization ?? config.FP_CORE_UTIL ?? 40);
  const fmax = 1000 / period - Math.abs(45 - util) * 0.35;
  return { extra: {}, analog_corners: [], digital: {
    fmax_mhz: fmax, die_area_um2: 1750000 / util + 10 * fmax, wns_ns: period - 8.2,
    total_power_mw: 3 + 0.07 * fmax + (util - 40) ** 2 * 0.006,
    drc_violations: Math.max(0, util - 80), total_wirelength_um: 60000 - 150 * util,
  } };
}

type Listener = (e: AppEvent) => void;

export abstract class MockAnalysis extends MockWorkspace {
  protected listeners = new Set<Listener>();
  private sweeps: SweepRecord[] = [];

  async listWaveforms(projectId: string) {
    const files = await this.listWorkspaceTree();
    const dir = ".openhighway-work/" + projectId;
    if (files.some(f => f.path === ".openhighway-work")) {
      const work = await this.listWorkspaceTree(".openhighway-work");
      files.push(...work.filter(f => f.path.startsWith(dir + "/")));
    }
    return files.flatMap(({ path, name, size_bytes, modified_at, is_dir }) => {
      const format = waveformFormat(path);
      return !is_dir && format ? [{ path, label: name, format, size_bytes: size_bytes ?? 0, modified_at }] : [];
    });
  }
  private async cosimTrace(id: string) {
    if (id.endsWith("/cosim/cosim.raw")) {
      const file = await this.readWorkspaceFile(id);
      return JSON.parse(file.content) as CosimTrace;
    }
  }
  async describeWaveform(documentId: string) {
    const trace = await this.cosimTrace(documentId);
    if (trace) return trace.info;
    // Detached mock windows can reconstruct a generated regression trace from its ID alone.
    const regression = /^\.openhighway-work\/[^/]+\/regressions\/[a-f0-9-]{36}\/tb_\d+\.vcd$/.test(documentId);
    if (!regression && documentId !== "demo_waveform") await this.readWorkspaceFile(documentId);
    return describe(documentId);
  }
  async queryWaveform(req: WaveformQueryRequest) {
    return query(req, await this.cosimTrace(req.document_id));
  }
  async findWaveformEdge(req: WaveformEdgeRequest) {
    return findEdge(req, await this.cosimTrace(req.document_id));
  }

  async lintRtlProject({ project, files }: RtlLintRequest) {
    const issues: RtlLintIssue[] = [];
    for (const file_path of files?.length ? files : project.source_files) {
      if (!/\.s?vh?$/i.test(file_path)) continue;
      const file = await this.readWorkspaceFile(file_path).catch(() => null);
      if (!file || (/\bmodule\b/.test(file.content) && !/\bendmodule\b/.test(file.content))) {
        issues.push({ severity: "error", code: file ? "SYNTAX" : "MISSING", file_path,
          line: 1, message: file ? "Missing endmodule." : "Source file not found." });
      } else if (project.id === "demo-picorv32") {
        issues.push({ severity: "warning", code: "WIDTH", file_path, line: 2, column: 1,
          message: "Mock warning: check the width of this assignment.", snippet: file.content.split("\n")[1] });
      }
    }
    const error_count = issues.filter(i => i.severity === "error").length;
    return { tool_used: "Mock Verilator", passed: !error_count, error_count, warning_count: issues.length - error_count,
      duration_ms: 400, issues, raw_output: issues.map(i => i.message).join("\n") };
  }

  openDetachedWindow(req: OpenDetachedWindowRequest) { return popup(req, "mock"); }
  setWindowTitle = browserTitle;
  async closeDetachedWindow() { window.close(); }

  private lvsJobs = new Map<string, AbortController>();

  async cancelPostLvs(projectId: string) {
    const job = this.lvsJobs.get(projectId);
    job?.abort();
    return { cancelled: !!job };
  }

  getPostLvs(projectId: string) {
    return this.savedResult<LvsResult>(projectId, "lvs_result");
  }

  async runPostLvs(req: RunLvsRequest) {
    const id = req.project.id;
    if (this.lvsJobs.has(id)) throw new Error("LVS already running.");
    const job = new AbortController();
    this.lvsJobs.set(id, job);
    try {
      const result = await this.checkLvs(req, job.signal);
      if (result.supported && !req.gds_path && !req.netlist_path) {
        result.run_id = this.recordLvs(req.project, result.error_count);
        result.sources_fingerprint = (await this.fingerprintProject(req)).sources_fingerprint;
      }
      return await this.saveResult(id, "lvs_result", result);
    }
    finally { this.lvsJobs.delete(id); }
  }

  private async checkLvs({ project, gds_path }: RunLvsRequest, signal: AbortSignal): Promise<LvsResult> {
    const mapping: Record<string, string> = { sky130A: "sky130A", sky130hd: "sky130A", sky130hs: "sky130A",
      gf180: "gf180mcuD", gf180mcuD: "gf180mcuD", "ihp-sg13g2": "ihp-sg13g2" };
    const pdk_mapped = mapping[project.pdk];
    if (!pdk_mapped) return { supported: false, passed: false, error_count: 0, mismatches: [],
      duration_ms: 0, detail: "LVS requires foundry Magic/Netgen PDK techfiles." };
    const gds = gds_path || (await this.listCheckpoints(project.id)).find(c => c.gds_path)?.gds_path;
    if (!gds) throw new Error("Run signoff to generate 6_final.gds.");
    await this.readWorkspaceFile(gds);
    let seq = 0;
    for (const text of ["Exporting power-pin netlist…", "Extracting layout with Magic…", "Comparing with Netgen…"]) {
      if (signal.aborted) throw new Error("LVS cancelled.");
      this.listeners.forEach(listener => listener({ event: "log_batch", run_id: "lvs-" + project.id,
        lines: [{ timestamp: new Date().toISOString(), node_id: "lvs", seq, severity: "info", text }] }));
      seq++;
      await new Promise<void>(resolve => {
        const timer = setTimeout(resolve, 350);
        signal.addEventListener("abort", () => { clearTimeout(timer); resolve(); }, { once: true });
      });
    }
    if (signal.aborted) throw new Error("LVS cancelled.");
    const report_path = "outputs/lvs/" + project.top_module + "_lvs.rpt";
    const detail = "Mock Netgen: Circuits match uniquely.";
    await this.writeWorkspaceFile(report_path, detail, true);
    return { supported: true, passed: true, error_count: 0, mismatches: [], detail,
      duration_ms: 1050, pdk_mapped, matched_nets: 124, matched_devices: 210, report_path };
  }

  private simulations = new Map<string, AbortController>();
  private builds = new Map<string, string[]>();

  async cancelRtlSim(projectId: string) {
    const running = this.simulations.get(projectId);
    running?.abort();
    return { cancelled: !!running };
  }

  async runRtlSim(req: RtlSimRequest): Promise<RtlSimResult> {
    const id = req.project.id;
    if (this.simulations.has(id)) throw new Error("Simulation already running.");
    const controller = new AbortController();
    this.simulations.set(id, controller);
    try {
      return await this.simulate(req, controller.signal);
    } finally {
      this.simulations.delete(id);
    }
  }

  protected async simulate(req: RtlSimRequest, signal: AbortSignal, output?: string): Promise<RtlSimResult> {
    const { simulator, testbench_file, extra_sources, plusargs = [], project } = req;
    const top = req.top_module?.trim() ?? "";
    const { topError, argsError } = simulationErrors(req);
    if (topError || argsError) throw new Error(topError || argsError);
    const files = await Promise.all([...extra_sources, testbench_file].map(path => this.readWorkspaceFile(path)));
    const sim_mode_used = req.sim_mode ?? "rtl";
    const rtl = req.source_files_override ?? project.source_files;
    const design = sim_mode_used === "rtl" ? rtl : rtl.filter(isPackageOrHeader);
    const sources = [...new Set([...design, ...extra_sources, testbench_file])];
    let simulator_used = simulator;
    if (simulator === "auto") {
      const usesSV = (text: string) => /\b(package|import|assert\s+property)\b/.test(text);
      let sv = sources.some(path => /\.svh?$/i.test(path)) || files.some(file => usesSV(file.content));
      for (const path of design) {
        if (sv) break;
        if (/\.vh?$/i.test(path)) {
          const file = await this.readWorkspaceFile(path).catch(() => null);
          sv = !!file && usesSV(file.content);
        }
      }
      simulator_used = sv ? "verilator" : "iverilog";
    }
    const contents = await Promise.all(sources.map(p => this.readWorkspaceFile(p).then(f => f.content)));
    const key = JSON.stringify([project.pdk, project.top_module, simulator_used, sim_mode_used, req.build_profile ?? "fast_debug", top, sources, contents]);
    const builds = this.builds.get(project.id) ?? [];
    const cache_hit = !req.clean_build && builds.includes(key);
    const duration_ms = cache_hit ? 80 : 320;
    const base = { simulator_used, sim_mode_used, duration_ms, cache_hit, stdout: "", stderr: "" };
    if (sim_mode_used !== "rtl") {
      const checkpoints = await this.listCheckpoints(project.id);
      if (!checkpoints.some(cp => sim_mode_used === "post_synth" ? cp.node_id === "synth" : cp.gds_path))
        return { ...base, succeeded: false, error: "Generate the requested gate netlist before simulation." };
    }
    if (!output) this.listeners.forEach(listener => listener({ event: "log_batch", run_id: "sim-" + project.id, lines: [
      { node_id: "sim", seq: 1, timestamp: new Date().toISOString(), severity: "stdout",
        text: (cache_hit ? "Cached build" : "Compiling") + " · " + testbench_file },
    ] }));
    if (!signal.aborted) await new Promise<void>(resolve => {
      const timer = setTimeout(resolve, duration_ms);
      signal.addEventListener("abort", () => { clearTimeout(timer); resolve(); }, { once: true });
    });
    if (signal.aborted) return { ...base, succeeded: false, error: "Simulation cancelled." };
    this.builds.set(project.id, [...builds.filter(k => k !== key), key].slice(-8));
    const waveform_path = output ?? ".openhighway-work/" + project.id + "/simulation.vcd";
    await this.writeWorkspaceFile(waveform_path, "$timescale 1ns $end\n", true);
    const stdout = [
      "Simulated testbench " + testbench_file,
      "Top module: " + (top || "auto"),
      "Compile order: " + sources.join(" "),
      "Extra sources: " + extra_sources.join(" "),
      "Plusargs: " + plusargs.join(" "),
    ].join("\n");
    return { ...base, succeeded: true, waveform_path, stdout };
  }

  protected replaySweeps(listener: Listener) {
    for (const sweep of this.sweeps) {
      if (!sweep.completed && !sweep.cancelled) listener({ event: "sweep_updated", sweep: structuredClone(sweep) });
    }
  }
  private publish(sweep: SweepRecord) {
    const event: AppEvent = { event: "sweep_updated", sweep: structuredClone(sweep) };
    this.listeners.forEach(listener => listener(event));
  }
  protected cleanSweepWork(projectId: string, keepHistory: boolean) {
    if (this.sweeps.some(s => s.project_id === projectId && !s.completed && !s.cancelled))
      throw new Error("Cancel the active sweep before cleaning.");
    if (this.simulations.has(projectId)) throw new Error("Cancel the active simulation before cleaning.");
    this.builds.delete(projectId);
    if (!keepHistory) this.sweeps = this.sweeps.filter(s => s.project_id !== projectId);
    return this.cleanArtifacts(projectId, keepHistory);
  }

  async listSweeps(projectId: string) {
    return structuredClone(this.sweeps.filter(s => s.project_id === projectId));
  }
  async runSweep({ project, name, axes, max_parallel }: SweepRequest) {
    const count = axes.reduce((n, a) => n * a.values.length, 1);
    if (!axes.length || !count || count > 64) throw new Error("Choose 1–64 combinations.");
    const combinations = axes.reduce<Record<string, unknown>[]>((rows, a) =>
      rows.flatMap(row => a.values.map(value => ({ ...row, [a.key]: value }))), [{}]);
    const sweep_id = crypto.randomUUID();
    const sweep: SweepRecord = {
      sweep_id, name, axes, project_id: project.id, backend_id: project.backend_id, pdk: project.pdk,
      started_at: new Date().toISOString(), completed: false, cancelled: false,
      points: combinations.map((overrides, index) => ({
        overrides, index, label: Object.values(overrides).join(" / "), status: "pending", is_pareto: false,
      })),
    };
    this.sweeps.push(sweep);
    const step = () => {
      if (sweep.cancelled) return;
      for (const p of sweep.points) {
        if (p.status === "running") {
          p.status = "succeeded";
          p.metrics = measurements(sweep, p, project);
          p.duration_ms = 650;
        }
      }
      const best = frontier(sweep.points, project.backend_id === "spice" ? analogAxes.slice(0, 2) : digitalAxes.slice(0, 3));
      for (const p of sweep.points) p.is_pareto = best.has(p.index);
      const batch = sweep.points.filter(p => p.status === "pending").slice(0, Math.max(1, max_parallel ?? 2));
      for (const p of batch) p.status = "running";
      if (!batch.length) {
        sweep.completed = true;
        sweep.finished_at = new Date().toISOString();
      } else window.setTimeout(step, 650);
      this.publish(sweep);
    };
    step();
    return { sweep_id };
  }
  async cancelSweep(sweepId: string) {
    const sweep = this.sweeps.find(s => s.sweep_id === sweepId);
    if (!sweep || sweep.completed) throw new Error("Sweep is not running.");
    sweep.cancelled = true;
    sweep.finished_at = new Date().toISOString();
    for (const p of sweep.points) if (p.status === "pending" || p.status === "running") p.status = "cancelled";
    this.publish(sweep);
    return { cancelled: true };
  }

  async analyzeDiagnostics({ project, logs, metrics, failed_node_id }: AnalyzeDiagnosticsRequest): Promise<AnalyzeDiagnosticsResponse> {
    const diagnostics: FlowDiagnostic[] = [];
    const evidence = (pattern: RegExp) => logs.find(l => pattern.test(l.text))?.text;
    const libre = project.backend_id === "librelane";
    const syntax = evidence(/syntax error|missing port|port .*not found/i);
    const location = syntax?.match(/([^\s:]+\.s?v):(\d+)/i);
    const path = location?.[1] ?? project.source_files[0];
    const line = location ? Number(location[2]) : null;
    const image = project.backend_id === "orfs" ? "openroad/orfs:latest" : "hpretl/iic-osic-tools:latest";
    const utilization = libre ? "FP_CORE_UTIL" : "core_utilization";
    const routing = evidence(/routing demand|congestion|overflow/i);
    if (routing) diagnostics.push({
      id: "route", rule_id: "routing.congestion", node_id: "route", title: "Routing congestion", severity: "warning",
      evidence: routing, summary: "Lower core utilization to leave room for routing.",
      quick_fixes: [{ id: "util", label: "Lower utilization", description: "Rebuild the floorplan with more space.",
        action: { kind: "set_config", key: utilization,
          value: Math.max(5, Number(project.config[utilization] ?? 40) - 5), rerun_from_node: "floorplan" } }],
    });
    const wns = metrics?.digital?.wns_ns;
    if (wns != null && wns < 0) diagnostics.push({
      id: "timing", rule_id: "timing.setup_violation", node_id: "synth", severity: "error", title: "Setup violation",
      summary: "Relax the clock period.", evidence: "WNS = " + wns + " ns",
      quick_fixes: [{ id: "clock", label: "Relax clock", description: "Increase period by the negative slack.",
        action: { kind: "set_config", key: libre ? "CLOCK_PERIOD" : "clock_period_ns", rerun_from_node: "synth",
          value: Number(project.config[libre ? "CLOCK_PERIOD" : "clock_period_ns"] ?? 10) - wns } }],
    });
    if (path && syntax) diagnostics.push({
      id: "rtl", rule_id: "rtl.syntax_or_port_error", node_id: failed_node_id ?? "synth", severity: "error",
      title: "Check RTL port", summary: "Inspect the module declaration.", evidence: syntax, file_path: path, line_number: line,
      quick_fixes: [{ id: "open", label: "Open source", description: path, action: { kind: "open_file", path, line } }],
    });
    const drc = metrics?.digital?.drc_violations ?? 0;
    const lvs = evidence(/LVS mismatch/i);
    if (drc > 0 || lvs) diagnostics.push({
      id: "drc", rule_id: "drc.violations_present", severity: "error", title: "Signoff violations",
      summary: "Inspect the violation markers in Layout or relax placement density.",
      evidence: lvs ?? "DRC violations: " + drc, quick_fixes: [],
    });
    const spice = evidence(/timestep too small|missing model|unknown model|convergence failed/i);
    if (spice) diagnostics.push({
      id: "spice", rule_id: "spice.convergence_or_model", severity: "error", title: "SPICE simulation failed",
      summary: "Check model paths and transient step size.", evidence: spice, file_path: path,
      quick_fixes: path ? [{ id: "deck", label: "Open deck", description: path, action: { kind: "open_file", path } }] : [],
    });
    const tool = evidence(/command not found|missing tool|no such image|missing PDK|sh: not found/i);
    if (tool) diagnostics.push({
      id: "env", rule_id: "env.missing_tool_or_shell", severity: "error", title: "Tool unavailable",
      summary: "Use a Docker image with the required tools.", evidence: tool,
      quick_fixes: [
        { id: "docker", label: "Switch to Docker", description: image, action: { kind: "switch_target", target: { kind: "docker", image, mounts: [] } } },
        { id: "pull", label: "Copy command", description: image, action: { kind: "run_command_hint", command: "docker pull " + image } },
      ],
    });
    return { diagnostics };
  }
}
