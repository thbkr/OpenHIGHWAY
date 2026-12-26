import type {
  ConfigSchema, ExecutionTargetConfig, MixedSignalCosimRequest, MixedSignalCosimResult, SlurmCancelRequest, SlurmClusterStatus,
  SlurmJobInfo, SlurmStatusRequest, WaveformInfo,
} from "../contracts/protocol";
import { MockSignoff } from "./mockSignoff";
import { workspacePath } from "./workspace";
import { mockPadring } from "./mockPadring";
import { MockTuner } from "./mockTuner";
import { missingNodes, readCircuits } from "../netlistNodes";
import type { OpenHighwayClient } from "./client";

function cluster(target: ExecutionTargetConfig) {
  return target.kind === "ssh_remote" ? target.user + "@" + target.host + ":" + target.port : target.kind;
}

const cosimFile = (id: string) => ".openhighway-work/" + id + "/cosim/result.json";

type MockWindow = Window & { openHighwayMockLab?: MockLab };

export abstract class MockLab extends MockSignoff {
  abstract getConfigSchema(id: string): Promise<ConfigSchema>;
  private cancelledJobs = new Set<string>();
  private cosims = new Set<string>();
  private stopping = new Set<string>();
  private tuner = new MockTuner(run => this.listeners.forEach(f => f({ event: "auto_tune_updated", run })));

  constructor() {
    super();
    // Same-origin mock popups share generated files and lab jobs with their opener.
    if (typeof window === "undefined" || !window.location) return;
    const params = new URLSearchParams(window.location.search);
    if (params.get("mode") !== "mock") return;
    if (!params.has("detached")) {
      (window as MockWindow).openHighwayMockLab = this;
      return;
    }
    let host: MockLab | undefined;
    try { host = (window.opener as MockWindow | null)?.openHighwayMockLab; }
    catch { return; } // Cross-origin openers cannot provide a workspace.
    if (!host) return;
    this.shareFiles(host);
    this.cancelledJobs = host.cancelledJobs;
    this.cosims = host.cosims;
    this.stopping = host.stopping;
    this.tuner = host.tuner;
    this.listeners = host.listeners;
  }

  startAutoTune: OpenHighwayClient["startAutoTune"] = async req =>
    this.tuner.start(req, await this.getConfigSchema(req.project.backend_id));
  async cancelAutoTune(id: string) { return this.tuner.cancel(id); }
  async listAutoTunes(id: string) { return this.tuner.list(id); }
  generatePadring: OpenHighwayClient["generatePadring"] = req => mockPadring(this, req);

  protected cleanLabWork(id: string, keep: boolean) {
    if (this.cosims.has(id) || this.tuner.list(id).some(r => !r.completed)) throw new Error("Cancel active co-sim or auto-tune first.");
    const result = this.cleanDigitalWork(id, keep);
    if (!keep) this.tuner.clear(id);
    return result;
  }

  async getSlurmStatus({ target, user_only = true }: SlurmStatusRequest): Promise<SlurmClusterStatus> {
    const checked_at = new Date().toISOString();
    if (target.kind === "docker") return { available: false, host: target.image, checked_at, detail: "Docker target" };
    const ssh = target.kind === "ssh_remote";
    const user = (ssh && target.user) || "designer";
    const partition = (ssh && target.slurm_partition) || "compute";
    const base = { user, partition, nodes: 1, cpus: 16, elapsed: "12:08", time_limit: "02:00:00",
      reason_or_nodelist: "node04", state: "RUNNING", is_openhighway: true };
    const jobs: SlurmJobInfo[] = [
      { ...base, job_id: "18431", name: "openhighway-route" },
      { ...base, job_id: "18432_2", name: "openhighway-sweep", elapsed: "0:00", state: "PENDING", reason_or_nodelist: "(Priority)" },
      { ...base, job_id: "18429", name: "render", user: "lab-peer", is_openhighway: false, reason_or_nodelist: "node03" },
    ];
    const remaining = jobs.filter(j => !this.cancelledJobs.has(cluster(target) + "/" + j.job_id));
    const used = remaining.filter(j => j.state === "RUNNING").length;
    return { available: true, cluster_name: "Silicon Lab", host: ssh ? target.host : "localhost", checked_at,
      detail: "sinfo / squeue", jobs: remaining.filter(j => !user_only || j.user === user),
      partitions: [{ name: partition, state: "up", nodes_total: 8, nodes_idle: 8 - used, nodes_allocated: used,
        cpus_total: 128, cpus_idle: 128 - 16 * used, max_time: "24:00:00" }] };
  }
  async cancelSlurmJob({ target, job_id }: SlurmCancelRequest) {
    if (!/^\d+(?:_\d+)?(?:\.\d+)?$/.test(job_id)) throw new Error("Invalid Slurm job ID.");
    const cancelled = !!(await this.getSlurmStatus({ target })).jobs?.some(j => j.job_id === job_id);
    if (cancelled) this.cancelledJobs.add(cluster(target) + "/" + job_id);
    return { job_id, cancelled, detail: cancelled ? "Cancelled job " + job_id : "Job unavailable or owned by another user." };
  }

  async getMixedSignalCosim(id: string): Promise<MixedSignalCosimResult | null> {
    return this.readWorkspaceFile(cosimFile(id)).then(file => JSON.parse(file.content), () => null);
  }
  async cancelMixedSignalCosim(id: string) {
    const cancelled = this.cosims.has(id);
    if (cancelled) this.stopping.add(id);
    return { cancelled };
  }
  async runMixedSignalCosim(req: MixedSignalCosimRequest): Promise<MixedSignalCosimResult> {
    const { project, bridges, digital_top, tran_stop_ns, tran_step_ns, vdd_v = 1.8 } = req;
    const id = project.id;
    if (this.cosims.has(id)) throw new Error("Co-simulation already active.");
    const sources = req.digital_sources?.length ? req.digital_sources : project.source_files.filter(p => /\.s?v$/i.test(p));
    if (!digital_top || !sources.length || !sources.every(p => /\.s?v$/i.test(workspacePath(p))) ||
      !/\.(spice|sp|cir|sch)$/i.test(workspacePath(req.analog_netlist))) throw new Error("Choose RTL sources and a SPICE or Xschem file.");
    if (!bridges.length || bridges.some(p => !p.name || !p.analog_node || (p.bit_width ?? 1) < 1 || (p.bit_width ?? 1) > 4096))
      throw new Error("Enter bridge ports, nodes and widths from 1 to 4096.");
    if (!(tran_stop_ns >= tran_step_ns && tran_step_ns > 0 && vdd_v > 0)) throw new Error("Invalid transient or supply.");
    this.cosims.add(id);
    const { project: _, ...setup } = req;
    const { cosim_fingerprint } = await this.fingerprintProject({ project: { ...project, cosim_setup: setup } });
    const start = Date.now();
    const engine = "ngspice_d_cosim";
    const dir = ".openhighway-work/" + id + "/cosim/";
    const waveform_path = dir + "cosim.raw", bridge_spice_path = dir + "cosim_wrapper.spice";
    try {
      const messages = ["Verilator · " + digital_top + " · " + sources.join(", "), "Linking d_cosim shared library",
        "Mapping " + bridges.length + " bridge ports", "ngspice · transient to " + tran_stop_ns + " ns"];
      for (const [seq, text] of messages.entries()) {
        this.listeners.forEach(f => f({ event: "log_batch", run_id: "cosim-" + id,
          lines: [{ seq, text, severity: "stdout", timestamp: new Date().toISOString(), node_id: "cosim" }] }));
        await new Promise(resolve => setTimeout(resolve, 240));
        if (this.stopping.has(id)) return { succeeded: false, error: "Cancelled", engine, duration_ms: Date.now() - start };
      }
      const info: WaveformInfo = { document_id: waveform_path, format: "spice_raw", x_axis_label: "Time",
        x_unit: "ns", x_bounds: [0, tran_stop_ns], x_is_log: false, signals: [] };
      const deck = ["* " + digital_top + " co-simulation", '.include "' + req.analog_netlist + '"',
        ".model adc adc_bridge(in_low=" + (req.v_il_v ?? .3 * vdd_v) + " in_high=" + (req.v_ih_v ?? .7 * vdd_v) + ")",
        ".model dac dac_bridge(out_low=0 out_high=" + vdd_v + " t_rise=" + (req.t_rise_ns ?? .1) + "n t_fall=" + (req.t_fall_ns ?? .1) + "n)",
        ".model digital d_cosim(simulation=\"" + digital_top + ".so\")"];
      const inputs: string[] = [], outputs: string[] = [], warnings: string[] = [];
      const circuit = await readCircuits(this, [req.analog_netlist]);
      for (const pin of bridges) {
        const width = pin.bit_width ?? 1;
        const adc = pin.direction === "analog_to_digital";
        for (let i = 0; i < width; i++) {
          const node = pin.analog_node + (width > 1 ? "_" + i : "");
          const port = pin.name + (width > 1 ? "_" + i : "");
          (adc ? inputs : outputs).push(port);
          deck.push("A_" + port + " " + (adc ? "[" + node + "] [" + port + "] adc" : "[" + port + "] [" + node + "] dac"));
          info.signals.push({ id: "analog." + node, scope: "analog", name: "v(" + node + ")", domain: "analog", bit_width: 1, unit: "V", kind: "voltage" });
        }
        const missing = missingNodes(circuit, pin.analog_node, width);
        if (!adc && missing.length) warnings.push(`The port '${pin.name}' drives nothing: the circuit has no node ${missing.join(", ")}.`);
        info.signals.push({ id: digital_top + "." + pin.name, scope: digital_top, name: pin.name, bit_width: width, domain: "digital", kind: "wire" });
      }
      deck.push("A_dig [" + inputs.join(" ") + "] [" + outputs.join(" ") + "] digital", ".tran " + tran_step_ns + "n " + tran_stop_ns + "n", ".end");
      await this.writeWorkspaceFile(bridge_spice_path, deck.join("\n"), true);
      await this.writeWorkspaceFile(waveform_path, JSON.stringify({ info, vdd_v }), true);
      const result = { succeeded: true, engine, duration_ms: Date.now() - start, waveform_path, bridge_spice_path, warnings,
        sources_fingerprint: cosim_fingerprint,
        digital_signals: info.signals.filter(s => s.domain === "digital").map(s => s.name),
        analog_signals: info.signals.filter(s => s.domain === "analog").map(s => s.name),
        measurements: { peak_v: vdd_v, rise_ns: req.t_rise_ns ?? .1 } };
      await this.writeWorkspaceFile(cosimFile(id), JSON.stringify(result), true);
      return result;
    } finally { this.cosims.delete(id); this.stopping.delete(id); }
  }
}
