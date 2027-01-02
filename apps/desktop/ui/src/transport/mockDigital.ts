import { workSlug } from "../savedLec";
import type {
  AppEvent, CoverageSummary, FileCoverageEntry, LecRequest, LecResult, ProjectManifest, RegressionRecord,
  RegressionRequest, RegressionTestItem, TapeoutChecklistItem, TapeoutExportRequest, TapeoutExportResponse,
} from "../contracts/protocol";
import { regressionTests } from "../regressionModel";
import { MockAnalysis } from "./mockAnalysis";
import { workspacePath } from "./workspace";

const now = () => new Date().toISOString();
const bytes = (text: string) => new TextEncoder().encode(text);
async function sha256(text: string) {
  const hash = await crypto.subtle.digest("SHA-256", bytes(text));
  return Array.from(new Uint8Array(hash), byte => byte.toString(16).padStart(2, "0")).join("");
}

export abstract class MockDigital extends MockAnalysis {
  private checks = new Map<string, AbortController>();
  private latest = new Map<string, LecResult>();
  private regressions = new Map<string, RegressionRecord[]>();
  private workers = new Map<string, AbortController>();

  private emit(event: AppEvent) {
    this.listeners.forEach(listener => listener(structuredClone(event)));
  }

  protected cleanDigitalWork(id: string, keep: boolean) {
    if (this.checks.has(id) || this.regressions.get(id)?.some(run => !run.completed))
      throw new Error("Cancel active LEC or regression jobs before cleaning.");
    const result = this.cleanSweepWork(id, keep);
    this.latest.delete(id);
    if (!keep) this.regressions.delete(id);
    return result;
  }

  async cancelFormalLec(id: string) {
    const job = this.checks.get(id);
    job?.abort();
    return { cancelled: !!job };
  }

  async runFormalLec({ project, target_stage = "post_synth", netlist_path, hierarchical_blackbox, use_svf_guidance }: LecRequest): Promise<LecResult> {
    const { id } = project;
    if (this.checks.has(id)) throw new Error("LEC already running.");
    const job = new AbortController();
    this.checks.set(id, job);
    try {
      const synth = target_stage === "post_synth";
      const dir = ".openhighway-work/" + workSlug(id);
      if (netlist_path) await this.readWorkspaceFile(netlist_path);
      else if (!(await this.listCheckpoints(id)).some(c => synth ? c.node_id === "synth" : c.gds_path))
        throw new Error(synth ? "Run Synthesis first." : "Run Finish or Signoff first.");
      const engine = synth ? "eqy" : "yosys_equiv";
      const log = ["Reading golden RTL…", "Matching gate outputs…", engine + " · Proving equivalence…"];
      for (const [seq, text] of log.entries()) {
        if (job.signal.aborted) throw new Error("LEC cancelled.");
        this.emit({ event: "log_batch", run_id: "lec-" + id,
          lines: [{ node_id: "lec", text, seq, timestamp: now(), severity: "info" }] });
        await new Promise<void>(resolve => setTimeout(resolve, 350));
      }
      if (job.signal.aborted) throw new Error("LEC cancelled.");
      const mismatches = synth ? [] : [{ signal: "mem_valid", reason: "Reset value differs in gate netlist." }];
      const detail = synth ? "All compare points proven." : "One output remains unproven.";
      const report_path = dir + "/lec/lec_" + target_stage + ".rpt";
      await this.writeWorkspaceFile(report_path, [...log, detail, ...mismatches.map(m => m.signal + " " + m.reason)].join("\n"), true);
      const inputs = await this.fingerprintProject({ project });
      const result = { sources_fingerprint: synth ? inputs.lec_post_synth_fingerprint : inputs.lec_post_pnr_fingerprint,
        target_stage, engine, passed: synth, checked_points: 128, unproven_points: mismatches.length,
        blackboxed_macros: hierarchical_blackbox === false ? [] : project.macros.map(m => m.name),
        svf_guidance_used: use_svf_guidance ?? true,
        netlist_path: netlist_path || dir + (synth ? "/1_synth.v" : "/6_final.v"), report_path, mismatches, duration_ms: 1050, detail };
      await this.writeWorkspaceFile(dir + "/lec/lec_" + target_stage + ".json", JSON.stringify({ result }));
      this.latest.set(id, result);
      return result;
    } finally { this.checks.delete(id); }
  }

  async listRtlRegressions(id: string) {
    return structuredClone(this.regressions.get(id) ?? []);
  }

  async startRtlRegression({ project, tests, collect_coverage = false, max_parallel }: RegressionRequest) {
    if (!tests?.length) {
      const benches = project.sim_profiles?.length ? [] : (await this.inspectTestbenches({ project })).testbenches;
      tests = regressionTests(project, benches);
    }
    if (!tests.length) throw new Error("No testbenches found.");
    const history = this.regressions.get(project.id) ?? [];
    if (history.some(run => !run.completed)) throw new Error("Regression already running.");
    const run: RegressionRecord = {
      project_id: project.id, reg_id: crypto.randomUUID(), started_at: now(), completed: false, cancelled: false,
      collect_coverage, total_tests: tests.length, completed_tests: 0, passed_tests: 0, failed_tests: 0,
      results: tests.map(({ testbench_file, top_module, simulator }, index) => ({
        index, testbench_file, top_module, simulator_used: simulator, status: "pending",
      })),
    };
    this.regressions.set(project.id, [run, ...history.slice(0, 19)]);
    const job = new AbortController();
    this.workers.set(run.reg_id, job);
    void this.execute(project, run, tests, Math.min(16, Math.max(1, Math.trunc(max_parallel ?? 2))), job.signal);
    return structuredClone(run);
  }

  async cancelRtlRegression(id: string) {
    const run = [...this.regressions.values()].flat().find(r => r.reg_id === id);
    if (!run) throw new Error("Regression not found.");
    if (!run.completed) {
      this.workers.get(id)?.abort();
      for (const test of run.results) {
        if (test.status === "running" || test.status === "pending") test.status = "cancelled";
      }
      run.cancelled = true;
      this.finish(run);
    }
    return structuredClone(run);
  }

  private finish(run: RegressionRecord) {
    this.workers.delete(run.reg_id);
    run.completed = true;
    run.finished_at = now();
    this.emit({ event: "regression_updated", run });
  }

  private async execute(project: ProjectManifest, run: RegressionRecord, tests: RegressionTestItem[],
    parallel: number, signal: AbortSignal) {
    for (let i = 0; i < tests.length; i += parallel) {
      await Promise.all(run.results.slice(i, i + parallel).map(async result => {
        const test = tests[result.index];
        result.status = "running";
        this.emit({ event: "regression_updated", run });
        const path = `.openhighway-work/${project.id}/regressions/${run.reg_id}/tb_${result.index}.vcd`;
        try {
          const simulator = run.collect_coverage && test.simulator === "auto" ? "verilator" : test.simulator;
          const sim = await this.simulate({ project, ...test, simulator, extra_sources: test.extra_sources ?? [] }, signal, path);
          if (signal.aborted) return;
          result.simulator_used = sim.simulator_used;
          result.duration_ms = sim.duration_ms;
          result.waveform_path = sim.waveform_path;
          result.status = sim.succeeded ? "passed" : "failed";
          result.error = sim.error;
        } catch (e) {
          if (signal.aborted) return;
          result.status = "failed";
          result.error = String(e);
        }
        run.completed_tests++;
        if (result.status === "passed") run.passed_tests++;
        else run.failed_tests++;
        this.emit({ event: "regression_updated", run });
      }));
      if (signal.aborted) return;
    }
    if (run.collect_coverage) {
      const coverage = await this.coverage(project, run);
      if (signal.aborted) return;
      run.coverage = coverage;
    }
    this.finish(run);
  }

  private async coverage(project: ProjectManifest, run: RegressionRecord): Promise<CoverageSummary> {
    const files: FileCoverageEntry[] = [];
    const pct = (hit: number, total: number) => total ? 100 * hit / total : 0;
    if (run.results.some(r => r.status === "passed" && r.simulator_used === "verilator")) {
      for (const file_path of project.source_files) {
        if (!/\.s?v$/i.test(file_path)) continue;
        const file = await this.readWorkspaceFile(file_path).catch(() => undefined);
        if (!file) continue;
        const lines = file.content.split("\n").flatMap((line, i) => /<=|\balways\b|\bassign\b/.test(line) ? [i + 1] : []);
        if (!lines.length) continue;
        const uncovered_lines = lines.slice(-1);
        const lines_total = lines.length, lines_hit = lines_total - uncovered_lines.length;
        files.push({ file_path, lines_hit, lines_total, line_pct: pct(lines_hit, lines_total), uncovered_lines,
          toggles_hit: lines_total * 3, toggles_total: lines_total * 4, toggle_pct: 75 });
      }
    }
    const total_lines = files.reduce((sum, f) => sum + f.lines_total, 0);
    const total_lines_hit = files.reduce((sum, f) => sum + f.lines_hit, 0);
    return { files, total_lines_hit, total_lines, line_coverage_pct: pct(total_lines_hit, total_lines),
      total_toggles_hit: total_lines * 3, total_toggles: total_lines * 4, toggle_coverage_pct: total_lines ? 75 : 0,
      warning: run.results.some(r => r.simulator_used === "iverilog") ? "Icarus Verilog tests do not contribute coverage." : null };
  }

  protected readonly reports = new Map<string, string>();

  protected async signoffChecklist(id: string, gds?: string) {
    const report = await this.getDesignReport(id);
    const metrics = (await this.listRuns(id)).at(-1)?.metrics.digital;
    const lec = this.latest.get(id);
    const violations = (name: string, count?: number | null) => ({
      name, status: count == null ? "missing" : count ? "fail" : "pass", detail: count == null ? "No report" : String(count) + " violations",
    });
    const checklist: TapeoutChecklistItem[] = [
      { name: "Final GDSII", status: gds ? "pass" : "missing", detail: gds ?? "No layout" },
      violations("DRC Clean", metrics?.drc_violations), violations("LVS Clean", metrics?.lvs_errors),
      violations("Antenna Clean", metrics?.antenna_violations),
      { name: "Timing Signoff (STA)", status: report.sta_corners?.every(c => c.passed) ? "pass" : "fail", detail: "Setup and hold across corners" },
      { name: "IR Drop (PSM <= 5%)", status: report.ir_drop?.every(n => n.passed) ? "pass" : "warn", detail: "Worst drop across supply nets" },
      { name: "Formal LEC", status: !lec ? "missing" : lec.passed ? "pass" : "fail", detail: lec?.detail ?? "No LEC report" },
    ];
    return { report, checklist, lec };
  }

  async exportTapeoutPackage({ project, output_path, include_netlists, include_sources, include_reports }: TapeoutExportRequest): Promise<TapeoutExportResponse> {
    const { id, top_module: top } = project;
    const stamp = now().slice(0, 19).replace(/[-:]/g, "").replace("T", "_");
    const zip_path = workspacePath(output_path || `outputs/${top}_tapeout_${stamp}.zip`);
    if (!zip_path.endsWith(".zip")) throw new Error("Output must end in .zip.");
    const gds = (await this.listCheckpoints(id)).find(c => c.gds_path)?.gds_path;
    if (!gds) throw new Error("Run signoff to generate final GDSII first.");
    const { report, checklist, lec } = await this.signoffChecklist(id, gds);
    const entries: Record<string, string> = { ["gds/" + top + ".gds"]: (await this.readWorkspaceFile(gds)).content };
    if (include_netlists) {
      entries["netlists/" + top + ".v"] = "module " + top + "; endmodule";
      entries["netlists/" + top + ".spef"] = "*DESIGN " + top;
    }
    if (include_reports) {
      entries["reports/design_report.json"] = JSON.stringify(report);
      if (lec?.report_path) entries["reports/lec.rpt"] = (await this.readWorkspaceFile(lec.report_path)).content;
    }
    const trr = this.reports.get(top);
    if (trr) entries["reports/trr_signoff_report.html"] = (await this.readWorkspaceFile(trr)).content;
    if (include_sources) {
      entries["sources/" + top + ".ohw"] = JSON.stringify(project);
      for (const path of project.source_files) entries["sources/" + path] = (await this.readWorkspaceFile(path)).content;
    }
    const artifact = async (archive_path: string, content: string) => ({
      archive_path, category: archive_path.includes("/") ? archive_path.split("/")[0] : "manifest",
      size_bytes: bytes(content).length, sha256: await sha256(content),
    });
    const files = await Promise.all(Object.entries(entries).map(([path, text]) => artifact(path, text)));
    const manifest = JSON.stringify({ project_id: id, pdk: project.pdk, backend_id: project.backend_id, checklist, files });
    files.push(await artifact("tapeout_manifest.json", manifest));
    const sums = files.map(f => f.sha256 + "  " + f.archive_path).join("\n");
    files.push(await artifact("SHA256SUMS.txt", sums));
    // The in-memory mock workspace stores text files only.
    const archive = JSON.stringify({ manifest, sums, entries });
    const { size_bytes } = await this.writeWorkspaceFile(zip_path, archive, true);
    return { zip_path, size_bytes, archive_sha256: await sha256(archive), files, checklist,
      ready_for_tapeout: !checklist.some(item => item.status === "fail") };
  }
}
