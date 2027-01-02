import { workSlug } from "../savedLec";
import type {
  DynamicPowerRequest, DynamicPowerResult, CdcAuditRequest, CdcAuditResponse, HeatmapKind, LayoutHeatmap, LayoutInspectHit, LayoutInspectRequest,
  LayoutSignoffOverlays, SdcAuditRequest, SdcAuditResponse, SignoffOverlayMarker, TrrReportRequest, TrrReportResponse,
} from "../contracts/protocol";
import { MockDigital } from "./mockDigital";
import { workspacePath } from "./workspace";

function grid(kind: HeatmapKind, label: string, peak: number, cx: number, cy: number): LayoutHeatmap {
  const values = Array.from({ length: 256 }, (_, i) => {
    const distance = Math.hypot(i % 16 - cx, Math.floor(i / 16) - cy);
    return Math.round(peak * (.12 + .88 * Math.exp(-(distance ** 2) / 30)));
  });
  return { kind, label, unit: kind.endsWith("ir_drop") ? "mV" : "%", bounds_um: [0, 0, 200, 200],
    cols: 16, rows: 16, values, min_value: Math.min(...values), max_value: Math.max(...values) };
}

// Use the same die, cell pitches and metal tracks as the mock RGBA renderer.
export function inspectPoint({ document_id, x_um: x, y_um: y, visible_layers, radius_um }: LayoutInspectRequest) {
  const hits: LayoutInspectHit[] = [];
  const r = radius_um ?? .5;
  function hit(layer: number, item: LayoutInspectHit) {
    if (visible_layers?.length && !visible_layers.some(([l, d]) => l === layer && d === 20)) return;
    const [a, b, c, d] = item.bounds_um;
    if (x >= a - r && x <= c + r && y >= b - r && y <= d + r) hits.push(item);
  }
  const a = Math.floor((x + Math.min(1, r)) / 7) * 7;
  const b = Math.floor((y + Math.min(1, r)) / 6) * 6;
  if (a < 190 && a + 5 > 10 && b < 110 && b + 4 > 10) {
    hit(65, { kind: "instance", name: `u_alu/U${b / 6}_${a / 7}`, cell_type: "sky130_fd_sc_hd__dfxtp_1",
      layer: "diff", bounds_um: [Math.max(10, a), Math.max(10, b), Math.min(190, a + 5), Math.min(110, b + 4)],
      orientation: b % 12 ? "FS" : "N", nets: ["clk", "sum_d", "sum_q"], worst_slack_ns: -.15 });
  }
  for (const left of [10, 115]) hit(65, { kind: "macro", name: "u_sram_" + Number(left > 10),
    cell_type: "SRAM_1K", bounds_um: [left, 120, left + 75, 190], orientation: "N", layer: "diff", nets: ["clk", "addr"] });
  const u = 10 * Math.floor(x / 10), v = 13 * Math.floor(y / 13);
  if (a >= 0 && b >= 0 && a < 200 && b < 200)
    hit(68, { kind: "shape", layer: "met1", name: "sum_d", bounds_um: [a, b, a + 5, b + 1.5] });
  if (u >= 0 && u < 200) hit(69, { kind: "shape", layer: "met2", name: "VDD", bounds_um: [u, 0, u + 1.2, 200] });
  if (v >= 0 && v < 200) hit(70, { kind: "shape", layer: "met3", name: "VSS", bounds_um: [0, v, 200, v + 1.6] });
  return { document_id, x_um: x, y_um: y, hits };
}

const routes: [number, number][][] = [
  [[37, 32], [51, 68], [72, 62], [86, 86], [100, 98]],
  [[115, 56], [138, 44], [162, 66]],
  [[100, 98], [117, 105], [130, 94], [156, 104]],
];

const escapeHtml = (text: string) => text.replaceAll("&", "&amp;").replaceAll("<", "&lt;")
  .replaceAll(">", "&gt;").replaceAll('"', "&quot;").replaceAll("'", "&#39;");

export abstract class MockSignoff extends MockDigital {
  private powerJob?: AbortController;

  async getDynamicPower(id: string): Promise<DynamicPowerResult | null> {
    const path = ".openhighway-work/" + workSlug(id) + "/power/dynamic_power.json";
    const saved = await this.readWorkspaceFile(path).catch(() => null);
    return saved ? JSON.parse(saved.content) : null;
  }

  async cancelDynamicPower() {
    const job = this.powerJob;
    job?.abort();
    return { cancelled: !!job };
  }

  async runDynamicPower(req: DynamicPowerRequest): Promise<DynamicPowerResult> {
    if (this.powerJob) throw new Error("Dynamic power is already running.");
    const job = this.powerJob = new AbortController();
    try {
      const { project, run_dynamic_ir_drop } = req;
      const activity_path = workspacePath(req.activity_path);
      if (!/\.(vcd|saif)$/i.test(activity_path)) throw new Error("Choose a VCD or SAIF activity file.");
      await this.readWorkspaceFile(activity_path);
      const { dynamic_power_fingerprint } = await this.fingerprintProject({ project });
      const dir = ".openhighway-work/" + workSlug(project.id) + "/power/";
      const net = req.supply_net || (/^sky130/i.test(project.pdk) ? "VPWR" : "VDD");
      const supply = /^sky130/i.test(project.pdk) ? 1.8 : 1;
      const worst = supply * 32;
      const result: DynamicPowerResult = {
        project_id: project.id, activity_path, sources_fingerprint: dynamic_power_fingerprint, engine: "Mock OpenSTA", stage: "post_pnr",
        time_window_ns: req.time_window_ns ?? undefined,
        scope: req.scope || "tb/" + project.top_module, format: req.format ?? (/\.saif$/i.test(activity_path) ? "saif" : "vcd"),
        dynamic_power: { internal_mw: 2.4, switching_mw: 3.6, leakage_mw: 0.12, total_mw: 6.12 },
        static_power: { internal_mw: 2, switching_mw: 2.1, leakage_mw: 0.12, total_mw: 4.22 },
        toggle_coverage_pct: 92.5, annotated_nets: 1850, total_nets: 2000,
        report_path: dir + "dynamic_power.rpt", duration_ms: 650,
        warnings: ["Simulated activity and power values."],
      };
      if (run_dynamic_ir_drop) {
        result.dynamic_ir_drop = [{ net_name: net, supply_v: supply, worst_drop_mv: worst,
          avg_drop_mv: supply * 8, drop_pct: 3.2, passed: true }];
        result.heatmap = grid("dynamic_ir_drop", "Dynamic IR Drop (" + net + ")", worst, 10, 8);
      }
      await new Promise(resolve => setTimeout(resolve, result.duration_ms));
      if (job.signal.aborted) throw new Error("Dynamic power cancelled.");
      const report = [result.engine, activity_path, "Scope: " + result.scope, "Toggle coverage: 92.5%",
        "Dynamic power: 6.12 mW", "Vectorless power: 4.22 mW"];
      if (run_dynamic_ir_drop) report.push(net + " worst drop: " + worst + " mV");
      await this.writeWorkspaceFile(result.report_path!, report.join("\n"), true);
      await this.writeWorkspaceFile(dir + "dynamic_power.json", JSON.stringify(result), true);
      return result;
    } finally { this.powerJob = undefined; }
  }

  async getLayoutOverlays(project_id: string): Promise<LayoutSignoffOverlays> {
    const report = await this.getDesignReport(project_id);
    const map = (await this.getDynamicPower(project_id))?.heatmap;
    const dynamic = map ? [map] : [];
    if (!report.critical_paths.length) return { project_id, markers: [], heatmaps: dynamic };
    const markers: SignoffOverlayMarker[] = report.backend_id === "librelane" ? [] : [
      { id: "drc-1", kind: "drc_violation", severity: "error", rule: "met2.2", label: "M2 spacing",
        bounds_um: [39, 51, 42, 54], details: "0.11 µm gap below 0.14 µm minimum" },
      { id: "drc-2", kind: "drc_violation", severity: "error", rule: "via.4", label: "Via enclosure",
        bounds_um: [149, 76, 153, 79] },
      { id: "ant-1", kind: "antenna_violation", severity: "warning", label: "u_decode/rd_q",
        bounds_um: [55, 96, 61, 101], details: "Gate area ratio exceeds 400" },
    ];
    report.critical_paths.forEach((p, i) => {
      const waypoints_um = routes[i];
      const xs = waypoints_um.map(([x]) => x), ys = waypoints_um.map(([, y]) => y);
      markers.push({ id: "timing-" + p.rank, kind: "timing_path", severity: p.slack_ns < 0 ? "error" : "info",
        label: `#${p.rank} ${p.startpoint} → ${p.endpoint}`, details: p.slack_ns + " ns · " + p.corner,
        bounds_um: [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)], waypoints_um });
    });
    return { project_id, markers, heatmaps: [grid("ir_drop", "IR Drop", 108, 8, 5),
      grid("congestion", "Congestion", 94, 5, 9), grid("density", "Density", 87, 11, 12), ...dynamic] };
  }

  private async latestAudit<T extends CdcAuditResponse | SdcAuditResponse>({ project }: CdcAuditRequest | SdcAuditRequest, kind: "cdc" | "sdc") {
    const saved = await this.savedResult<{ inputs: string; result: T }>(project.id, kind + "_audit");
    if (!saved) return null;
    if (saved.inputs === await this.auditInputs(project, kind))
      saved.result.sources_fingerprint = (await this.fingerprintProject({ project })).sources_fingerprint;
    return saved.result;
  }

  getCdcAudit(req: CdcAuditRequest) { return this.latestAudit<CdcAuditResponse>(req, "cdc"); }
  getSdcAudit(req: SdcAuditRequest) { return this.latestAudit<SdcAuditResponse>(req, "sdc"); }

  async runCdcAudit(req: CdcAuditRequest) {
    const [inputs, result] = await Promise.all([this.auditInputs(req.project, "cdc"), this.checkCdc(req)]);
    await this.saveResult(req.project.id, "cdc_audit", { inputs, result });
    return result;
  }

  async runSdcAudit(req: SdcAuditRequest) {
    const [inputs, result] = await Promise.all([this.auditInputs(req.project, "sdc"), this.checkSdc(req)]);
    await this.saveResult(req.project.id, "sdc_audit", { inputs, result });
    return result;
  }

  private async checkCdc({ project }: CdcAuditRequest): Promise<CdcAuditResponse> {
    const { sources_fingerprint } = await this.fingerprintProject({ project });
    const file_path = project.source_files[0];
    if (project.id === "demo-counter") return { sources_fingerprint, engine: "rust_structural", clocks: ["clk"], resets: ["rst"],
      incomplete: false,
      coverage_note: "Advisory RTL structural pre-check without a synthesized netlist. Check latches, unexpanded macros and post-synthesis clock or reset gating with a synthesized Yosys netlist or formal CDC tools.",
      duration_ms: 6, matrix: [], violations: [], passed: true };
    return { sources_fingerprint, engine: "yosys_netlist", duration_ms: 38, clocks: ["clk", "mem_clk"], resets: ["resetn", "mem_rst_n"],
      incomplete: false,
      coverage_note: "Advisory structural CDC/RDC check on the synthesized Yosys netlist. Use a dedicated formal CDC tool for signoff.",
      matrix: [
        { src_clock: "clk", dst_clock: "mem_clk", crossing_count: 5, synced_count: 3, violation_count: 2 },
        { src_clock: "mem_clk", dst_clock: "clk", crossing_count: 2, synced_count: 1, violation_count: 1 },
      ], passed: false, violations: [
        { id: "addr", severity: "error", rule_id: "cdc_unsync_multi_bit", src_clock: "clk", dst_clock: "mem_clk",
          signal: "mem_addr", bit_width: 32, file_path, line: 19, message: "Bus sampled across asynchronous clocks",
          recommendation: "Use an asynchronous FIFO or a request/acknowledge handshake." },
        { id: "ready", severity: "error", rule_id: "cdc_unsync_single_bit", src_clock: "mem_clk", dst_clock: "clk",
          signal: "mem_ready", bit_width: 1, file_path, line: 18, message: "Missing synchronizer",
          recommendation: "Add a two-stage synchronizer in clk." },
        { id: "valid", severity: "warning", rule_id: "rdc_async_reset_crossing", src_clock: "clk", dst_clock: "mem_clk",
          signal: "mem_valid", bit_width: 1, file_path, line: 17, message: "Different async reset domains",
          recommendation: "Synchronize reset deassertion in mem_clk." },
      ] };
  }

  private async checkSdc({ project }: SdcAuditRequest): Promise<SdcAuditResponse> {
    const clean = project.id === "demo-counter";
    const defined_clocks = [{ name: "clk", period_ns: 8, ports: ["clk"] }];
    if (!clean) defined_clocks.push({ name: "mem_clk", period_ns: 12, ports: ["mem_clk"] });
    const { sources_fingerprint } = await this.fingerprintProject({ project });
    return { sources_fingerprint, sdc_path: "constraint.sdc", defined_clocks, passed: clean, missing_clock_groups: !clean,
      coverage_note: "Advisory static SDC pre-check for completeness and hazards. Verify final timing closure in OpenSTA.",
      unconstrained_inputs: clean ? [] : ["mem_ready"], unconstrained_outputs: clean ? [] : ["mem_addr", "mem_valid"],
      unconstrained_endpoints: clean ? 0 : 34, summary: clean ? "All endpoints constrained." : "Three ports need delays.",
      issues: clean ? [] : [
        { code: "missing_input_delay", severity: "error", title: "Missing input delay", detail: "Set input delay relative to clk.", port_or_pin: "mem_ready" },
        { code: "missing_output_delay", severity: "error", title: "Missing output delays", detail: "Constrain mem_addr and mem_valid." },
        { code: "missing_clock_groups", severity: "warning", title: "Clock relationship unspecified", detail: "Group asynchronous clocks." },
      ] };
  }

  async generateTrrReport(req: TrrReportRequest): Promise<TrrReportResponse> {
    const { project, include_cdc_audit = true, include_sdc_audit = true, include_layout_snapshot = true } = req;
    const stamp = new Date().toISOString().slice(0, 19).replace(/[-:]/g, "").replace("T", "_");
    const html_path = workspacePath(req.output_path || `outputs/${project.top_module}_trr_${stamp}.html`);
    if (!html_path.endsWith(".html")) throw new Error("Output path must end in .html.");
    const stages = await this.listCheckpoints(project.id);
    const { checklist, report } = await this.signoffChecklist(project.id, stages.find(c => c.gds_path)?.gds_path ?? undefined);
    const sections_included = ["Signoff Checklist"];
    const details: string[] = [];
    function section(name: string, data: unknown) {
      sections_included.push(name);
      details.push(`<h2>${name}</h2><pre>${escapeHtml(JSON.stringify(data, null, 2))}</pre>`);
    }
    if (include_layout_snapshot && stages.some(c => c.def_path || c.gds_path)) {
      sections_included.push("Layout Snapshot");
      details.push(`<h2>Layout Snapshot</h2><svg width="300" viewBox="0 0 200 200">
        <pattern id="cells" width="7" height="6" patternUnits="userSpaceOnUse"><rect width="5" height="4" fill="#8076cb"/></pattern>
        <rect width="200" height="200" fill="#343d52"/><path fill="#8076cb" d="M10 10h75v70H10zM115 10h75v70h-75z"/>
        <rect x="10" y="90" width="180" height="100" fill="url(#cells)"/></svg>`);
    }
    section("Design Report", report);
    if (include_cdc_audit) {
      const audit = await this.runCdcAudit({ project });
      checklist.push({ name: "CDC/RDC Audit", status: audit.passed ? "pass" : "fail", detail: audit.violations.length + " violations" });
      section("CDC/RDC Audit", audit);
    }
    if (include_sdc_audit) {
      const audit = await this.runSdcAudit({ project });
      checklist.push({ name: "SDC Audit", status: audit.passed ? "pass" : "fail", detail: audit.summary });
      section("SDC Audit", audit);
    }
    const ready_for_tapeout = !checklist.some(c => c.status === "fail" || c.name === "Final GDSII" && c.status === "missing");
    const html = `<!doctype html><meta charset="utf-8"><title>Mock TRR</title>
      <style>body{font:15px system-ui;margin:3em}pre{white-space:pre-wrap}@media print{h2{break-after:avoid}}</style>
      <h1>${escapeHtml(project.top_module)} · Mock tapeout review</h1>
      <strong>${ready_for_tapeout ? "Ready for Tapeout" : "Signoff Issues Found"}</strong>
      <h2>Signoff Checklist</h2>${checklist.map(c => `<p>${escapeHtml(c.name + " · " + c.status + " · " + c.detail)}</p>`).join("")}
      ${details.join("")}`;
    const { size_bytes } = await this.writeWorkspaceFile(html_path, html, true);
    if (html_path.startsWith("outputs/")) this.reports.set(project.top_module, html_path);
    return { html_path, size_bytes, sections_included, checklist, ready_for_tapeout };
  }
}
