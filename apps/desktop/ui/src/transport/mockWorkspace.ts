import { workSlug } from "../savedLec";
import { physicalLayout } from "../layoutFormats";
import { runInputs, signature } from "../runSnapshots";
import { simulationMetrics } from "./mockPhysical";
import { inspectLef, validate } from "./mockFloorplan";
import { compareRuns } from "./mockRunDiff";
import { moduleSchematic, pathSchematics, timingReport, type RtlLookup } from "./mockSchematic";
import type {
  FingerprintRequest, FingerprintResponse, DeepScanRequest, ExternalViewerStatus, FloorplanValidationRequest, GenerateSdcRequest, InspectMacroLefRequest,
  CreateProjectRequest, ExtractOdbDefRequest, InspectTestbenchesRequest, LogLine, NetlistSummary,
  DesignReport, ImportFilesRequest, ImportFilelistRequest, PreflightRequest, RtlScanRequest,
  BackendInfo, DoctorCheck, ExecutionTargetConfig, ExternalViewerKind, ExternalViewerLaunchOptions, ProjectFileEnvelope,
  ProjectManifest, ProjectTemplateInfo, RecentProjectEntry, RunRecord, StageCheckpoint, WorkspaceEntry,
  ModuleSchematicRequest, ModuleSchematicResponse, PathSchematicsRequest, PathSchematicsResponse, RunDiffRequest, RunDiffResponse,
} from "../contracts/protocol";
import { corners, examples, projects, runs } from "../demo";
import { ignored, inspect, parseFilelist, preflight, scan } from "./mockRtl";
import { parseProject, projectFolders, projectSlug } from "../projectFile";
import { inside, parentDir, workspacePath, type WorkspaceClient } from "./workspace";

const now = () => new Date().toISOString();
const templates: ProjectTemplateInfo[] = [
  {
    id: "counter_sky130_orfs", name: "8-bit Counter · ORFS", domain: "digital",
    description: "Synthesize and route a synchronous Verilog counter.",
    backend_id: "orfs", pdk: "sky130hd", default_filename: "counter_orfs.ohw",
  },
  {
    id: "counter_sky130_librelane", name: "8-bit Counter · LibreLane", domain: "digital",
    description: "Run the Classic flow through DRC and LVS.",
    backend_id: "librelane", pdk: "sky130A", default_filename: "counter_librelane.ohw",
  },
  {
    id: "opamp_sky130_spice", name: "Two-stage OpAmp · SPICE", domain: "analog",
    description: "Measure gain, bandwidth, phase margin and power across PVT corners.",
    backend_id: "spice", pdk: "sky130A", default_filename: "opamp.ohw",
  },
];

async function sha256(text: string) {
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)));
  return Array.from(hash, n => n.toString(16).padStart(2, "0")).join("");
}

// Browsers only hash in secure contexts. Without a hash, the window compares the file itself.
const fileHash = async (text: string) => crypto.subtle ? sha256(text) : undefined;

type Entry = WorkspaceEntry & { content?: string };

function envelope(project: ProjectManifest) {
  const file: ProjectFileEnvelope = { format_version: 1, project };
  return JSON.stringify(file, null, 2) + "\n";
}

export abstract class MockWorkspace implements WorkspaceClient {
  abstract listBackends(): Promise<BackendInfo[]>;
  private logs = new Map<string, LogLine[]>();
  private opened = new Map<string, ProjectManifest>(projects.map(project => [project.id, project]));
  private entries = new Map<string, Entry>();
  protected shareFiles(other: MockWorkspace) {
    this.entries = other.entries;
  }
  private recent: RecentProjectEntry[] = [];
  private history = [...runs];
  private checkpoints = new Map<string, StageCheckpoint[]>();

  constructor() {
    for (const [path, content] of Object.entries(examples)) this.put(path, content);
    // Let the offline floorplan exercise two placements with the mock SRAM LEF.
    const rtl = "apps/desktop/ui/examples/rtl/picorv32.v";
    this.put(rtl, examples[rtl].replace("endmodule", `    sram u_ram (.clk(clk), .data());
    sram u_cache (.clk(clk), .data());
endmodule`));
    for (const project of projects) {
      this.put(project.top_module + ".ohw", envelope(project));
      this.seedCheckpoints(project.id, project.backend_id);
    }
    this.put("macros/sram.lef", `MACRO sram
  CLASS BLOCK ;
  SIZE 180 BY 100 ;
  PIN clk
    DIRECTION INPUT ;
    PORT
      LAYER met2 ;
      RECT 0 28 3 32 ;
    END
  END clk
  PIN data
    DIRECTION OUTPUT ;
    PORT
      LAYER met2 ;
      RECT 177 68 180 72 ;
    END
  END data
END sram`);
    this.put("macros/sram.gds", "Mock GDS");
    this.put("macros/sram.lib", "Mock Liberty");
    this.put("macros/ram_pdn.lef", `MACRO ram_pdn
  CLASS BLOCK ;
  SIZE 80 BY 60 ;
  PIN vccd1
    DIRECTION INOUT ;
    USE POWER ;
    PORT
      LAYER met4 ;
      RECT 2 54 78 58 ;
    END
  END vccd1
  PIN vssd1
    DIRECTION INOUT ;
    USE GROUND ;
    PORT
      LAYER met4 ;
      RECT 2 2 78 6 ;
    END
  END vssd1
END ram_pdn`);
    this.put("macros/ram_pdn.gds", "Mock GDS");
    this.put("design.f", "+incdir+rtl\n+define+SIM -DWIDTH=8\nrtl/counter_pkg.sv\napps/desktop/ui/examples/rtl/counter.v\n");
    this.put("project.json", JSON.stringify(projects[0], null, 2));
    this.put("demo.sch", "v {xschem version=3.4.5 file_version=1.2}\n");
    this.put("sim/assertions_a.sv", "module assertions_a; endmodule\n");
    this.put("sim/a_scoreboard_a.sv", "module a_scoreboard_a; endmodule\n");
    this.put("rtl/counter_pkg.sv", "package counter_pkg; typedef logic [7:0] count_t; endpackage\n");
    this.put("rtl/defines.svh", "`define COUNTER_WIDTH 8\n");
    this.put("tb.sv", "module tb; initial $dumpfile(\"wave.vcd\"); endmodule\n");
    this.put("sim/tb_picorv32.sv", 'module tb_picorv32; picorv32 dut(); assertions_a check_a(); initial if ($test$plusargs("TRACE")) $dumpvars; endmodule');
    this.put("sim/tb_reset.sv", "module tb_reset; picorv32 dut(); initial $dumpvars; endmodule");
    this.put("sim/legacy/tb_counter.v", "module tb_counter; counter dut(); endmodule");
    this.put("tran.csv", "time,v(in),v(out)\n");
    this.put("layouts/opamp_top.gds", "Mock GDSII");
    this.put("layouts/opamp_missing_pin.mag", "magic\ntech sky130A\n");
    for (const view of ["schematic", "post_layout_pex"] as const) {
      this.history.push({ run_id: "opamp-" + view, label: view === "schematic" ? "Schematic PVT" : "PEX PVT",
        project_id: projects[2].id, backend_id: "spice", pdk: projects[2].pdk,
        started_at: view === "schematic" ? projects[2].created_at : "2026-01-02T00:00:00Z",
        succeeded: true, sim_view: view, metrics: simulationMetrics(view) });
    }
    for (const c of corners) for (const kind of ["ac", "tran", "dc", "noise"])
      this.put(`.openhighway-work/${projects[2].id}/sim_${c.corner_name}/${kind}.raw`, "Mock " + kind);
    this.put("ac.raw", "Mock AC analysis\n");
    this.put("counter.fst", "Mock FST\n");
    this.put("wave.vcd", "$timescale 1ns $end\n");
  }

  // The offline workspace exists only in memory. Carry saved files, never the
  // workbench's unsaved edits, across a reload of this tab.
  preserveForReload(path: string, project: ProjectManifest) {
    const files = new Set([path, ...project.source_files, ...(project.sim_files ?? [])]);
    const work = ".openhighway-work/" + workSlug(project.id) + "/";
    for (const file of this.entries.keys()) {
      if (["cdc_audit", "sdc_audit", "lvs_result", "analog_pex"].some(name => file === work + name + ".json")) files.add(file);
      if (file === work + "1_synth.v" || file === work + "6_final.v" || file.startsWith(work + "lec/") || file.startsWith(work + "power/"))
        files.add(file);
      if (["analog-verify", "cosim", "pex"].some(job => file.startsWith(`.openhighway-work/${project.id}/${job}/`))) files.add(file);
    }
    const entries = [...files].flatMap(file => {
      const content = this.entries.get(file)?.content;
      return content === undefined ? [] : [[file, content]];
    });
    try {
      sessionStorage.setItem("openhighway.mock.files", JSON.stringify({ path, entries }));
    } catch { /* Storage may be unavailable or full. */ }
  }

  restoreForReload(path: string) {
    const key = "openhighway.mock.files";
    const raw = sessionStorage.getItem(key);
    if (!raw) return;
    sessionStorage.removeItem(key);
    const saved = JSON.parse(raw);
    if (saved.path === path) {
      for (const [file, content] of saved.entries) this.put(workspacePath(file), content);
    }
  }

  private require(path: string) {
    const entry = this.entries.get(path);
    if (!entry) throw new Error("Path not found: " + path);
    return entry;
  }

  private ensureDir(dir: string, create: boolean) {
    if (!dir) return;
    if (!this.entries.has(dir) && create) this.put(dir);
    if (!this.require(dir).is_dir) throw new Error("Not a directory: " + dir);
  }

  private put(path: string, content?: string, createDirs = true) {
    this.ensureDir(parentDir(path), createDirs);
    if (this.entries.get(path)?.is_dir || (content === undefined && this.entries.has(path)))
      throw new Error("Path already exists: " + path);
    const entry: Entry = {
      path, name: path.split("/").pop()!, is_dir: content === undefined, modified_at: now(),
      size_bytes: content === undefined ? null : new TextEncoder().encode(content).length,
    };
    this.entries.set(path, { ...entry, content });
    return entry;
  }

  async inspectMacroLef({ lef_path }: InspectMacroLefRequest) {
    return inspectLef(this.entries, lef_path);
  }

  async validateFloorplan({ project }: FloorplanValidationRequest) {
    return validate(this.entries, project);
  }

  async checkExternalViewers(): Promise<ExternalViewerStatus[]> {
    return [
      { viewer: "open_road_gui", available: false, hint: "OpenROAD runs inside Docker — use built-in Layout Viewer or Netlist Inspector" },
      { viewer: "k_layout", available: true, hint: "Simulate KLayout" },
      { viewer: "surfer", available: true, hint: "Simulate Surfer" },
      { viewer: "magic", available: true, hint: "Simulate Magic" },
      { viewer: "vs_code", available: true, hint: "Simulate VS Code" },
      { viewer: "xschem", available: true, hint: "Simulate Xschem" },
    ];
  }

  async deepScanRtl({ project }: DeepScanRequest) {
    const start = performance.now();
    const report = scan(this.entries, project.source_files, project.top_module);
    return { engine: "rust_fallback", duration_ms: Math.round(performance.now() - start), report, cache_hit: false,
      warnings: ["Mock scan estimates IO widths. Install slang on the host for compiler elaboration."] };
  }

  async generateStarterSdc({ project, clock_ports, default_period_ns, output_path }: GenerateSdcRequest) {
    const report = scan(this.entries, project.source_files, project.top_module);
    const ports = clock_ports?.length ? clock_ports : report.suggested_top_module === project.top_module ? report.detected_clocks : [];
    if (!ports?.length) throw new Error("No clocks detected on " + project.top_module);
    const path = workspacePath(output_path ?? "constraints/" + project.top_module + ".sdc");
    if (!/\.sdc$/i.test(path)) throw new Error("Expected an .sdc file.");
    const period = default_period_ns ?? project.config.clock_period_ns ?? project.config.CLOCK_PERIOD ?? 10;
    const content = [
      "# Starter timing constraints. Review clock periods and IO delays.",
      ...ports.map(p => `create_clock -name ${p} -period ${period} [get_ports {${p}}]`),
      "# set_input_delay 0 -clock " + ports[0] + " [all_inputs]",
      "# set_output_delay 0 -clock " + ports[0] + " [all_outputs]",
      "# set_clock_groups -asynchronous " + ports.map(p => "-group {" + p + "}").join(" "), "",
    ].join("\n");
    this.put(path, content);
    return { path, content, clock_ports: ports };
  }

  async scanRtlProject({ paths }: RtlScanRequest) {
    return scan(this.entries, paths);
  }

  async preflightProject({ project }: PreflightRequest) {
    return preflight(this.entries, project);
  }

  async importFilelist({ path }: ImportFilelistRequest) {
    const file = await this.readWorkspaceFile(path);
    return parseFilelist(this.entries, file.path, file.content);
  }

  async importFilesToWorkspace({ source_paths, target_dir }: ImportFilesRequest) {
    const target = workspacePath(target_dir);
    const imported_paths: string[] = [], skipped: string[] = [];
    const original = [...this.entries.values()];
    for (const path of source_paths.map(p => workspacePath(p))) {
      if (!this.entries.has(path) || ignored.test(path)) {
        skipped.push(path + " · unavailable");
        continue;
      }
      const parent = parentDir(path);
      for (const file of original) {
        if (!inside(file.path, path) || ignored.test(file.path) || file.content == null) continue;
        const dest = target + "/" + file.path.slice(parent ? parent.length + 1 : 0);
        if (this.entries.has(dest)) skipped.push(dest + " · already exists");
        else {
          this.put(dest, file.content);
          imported_paths.push(dest);
        }
      }
    }
    return { imported_paths, skipped };
  }

  async revealInFileManager(path: string) {
    const normalized = workspacePath(path, true);
    if (normalized) this.require(normalized);
    return { revealed: true, path: normalized };
  }

  protected cleanArtifacts(projectId: string, keepHistory: boolean) {
    const dir = ".openhighway-work/" + projectId.replace(/[^a-zA-Z0-9_-]/g, "_");
    let removed_bytes = 0;
    for (const [path, entry] of this.entries) {
      if (!path.startsWith(dir + "/")) continue;
      if (keepHistory && [dir + "/runs.json", dir + "/sweeps.json"].includes(path)) continue;
      removed_bytes += entry.size_bytes ?? 0;
      this.entries.delete(path);
    }
    this.checkpoints.delete(projectId);
    if (!keepHistory) this.history = this.history.filter(r => r.project_id !== projectId);
    return { cleaned: true, removed_bytes };
  }

  async getDesignReport(project_id: string): Promise<DesignReport> {
    const backend_id = this.history.filter(r => r.project_id === project_id).at(-1)?.backend_id
      ?? projects.find(p => p.id === project_id)?.backend_id ?? "orfs";
    if (!this.checkpoints.has(project_id)) return { project_id, backend_id, critical_paths: [], hierarchy_area: [], power: null };
    const slow = "max_ss_100C_1v60", fast = "min_ff_n40C_1v95", typical = "nom_tt_025C_1v80";
    const clean = backend_id === "librelane";
    const slack = clean ? 0.06 : -0.15;
    return {
      sta_corners: [
        { corner_name: slow, setup_wns_ns: slack, setup_tns_ns: clean ? 0 : -1.23, hold_wns_ns: 0.09,
          hold_tns_ns: 0, max_slew_violations: clean ? 0 : 2, max_cap_violations: 0, total_power_mw: 10.6, passed: clean },
        { corner_name: typical, setup_wns_ns: 0.22, setup_tns_ns: 0, hold_wns_ns: 0.052,
          hold_tns_ns: 0, max_slew_violations: 0, max_cap_violations: 0, total_power_mw: 12.8, passed: true },
        { corner_name: fast, setup_wns_ns: 0.54, setup_tns_ns: 0, hold_wns_ns: 0.034,
          hold_tns_ns: 0, max_slew_violations: 0, max_cap_violations: 0, total_power_mw: 15.4, passed: true },
      ],
      ir_drop: [
        { net_name: "VPWR", corner_name: slow, supply_v: 1.6, worst_drop_mv: clean ? 64 : 96,
          avg_drop_mv: 23, drop_pct: clean ? 4 : 6, passed: clean },
        { net_name: "VPWR", corner_name: typical, supply_v: 1.8, worst_drop_mv: 90,
          avg_drop_mv: 14, drop_pct: 5, passed: true },
        { net_name: "VGND", corner_name: typical, supply_v: 1.8, worst_drop_mv: 18,
          avg_drop_mv: 6, drop_pct: 1, passed: true },
      ],
      project_id, backend_id, stage: backend_id === "librelane" ? "signoff" : "finish",
      power: { internal_mw: 6.2, switching_mw: 5.9, leakage_mw: 0.7, total_mw: 12.8 },
      critical_paths: [
        { rank: 1, path_type: "setup", startpoint: "u_decode/rd_q", endpoint: "u_alu/sum_d",
          corner: slow, slack_ns: slack, arrival_ns: 8 - slack, required_ns: 8, logic_levels: 12 },
        { rank: 2, path_type: "hold", startpoint: "u_fifo/ptr_q", endpoint: "u_fifo/valid_d",
          corner: fast, slack_ns: 0.034, arrival_ns: 0.084, required_ns: 0.05, logic_levels: 2 },
        { rank: 3, path_type: "setup", startpoint: "u_alu/sum_q", endpoint: "u_regs/data_d",
          corner: typical, slack_ns: 0.22, arrival_ns: 7.78, required_ns: 8, logic_levels: 9 },
      ],
      hierarchy_area: [
        { module_name: "u_regs", area_um2: 20240, area_pct: 50, instance_count: 820, sequential_count: 512 },
        { module_name: "u_alu", area_um2: 14168, area_pct: 35, instance_count: 720, sequential_count: 64 },
        { module_name: "u_decode", area_um2: 6072, area_pct: 15, instance_count: 271, sequential_count: 32 },
      ],
    };
  }

  async listWorkspaceTree(dir = "") {
    dir = workspacePath(dir, true);
    this.ensureDir(dir, false);
    return [...this.entries.values()]
      .filter((entry) => {
        const relative = dir ? entry.path.slice(dir.length + 1) : entry.path;
        return (!dir || entry.path.startsWith(dir + "/")) &&
          !/(^|\/)(\.git|\.openhighway-work|\.venv|node_modules|target)\//.test(relative);
      })
      .map(({ content: _, ...entry }) => entry)
      .sort((a, b) => a.path.split("/").length - b.path.split("/").length ||
        Number(b.is_dir) - Number(a.is_dir) || a.path.localeCompare(b.path));
  }

  async readWorkspaceFile(path: string) {
    const file = this.require(workspacePath(path));
    if (file.content === undefined) throw new Error("Cannot read a folder as text.");
    return { path: file.path, content: file.content, size_bytes: file.size_bytes!, modified_at: file.modified_at };
  }

  async writeWorkspaceFile(path: string, content: string, createDirs = false) {
    const file = this.put(workspacePath(path), content, createDirs);
    return { path: file.path, size_bytes: file.size_bytes!, modified_at: file.modified_at };
  }

  mirrorWorkspaceFile(path: string, content: string) {
    this.put(workspacePath(path), content);
  }

  async createWorkspaceDir(path: string) {
    return this.put(workspacePath(path));
  }

  async renameWorkspaceEntry(from: string, to: string) {
    from = workspacePath(from);
    to = workspacePath(to);
    this.require(from);
    if (inside(to, from) || this.entries.has(to)) throw new Error("Invalid or occupied destination.");
    this.ensureDir(parentDir(to), false);
    const move = (path: string) => inside(path, from) ? to + path.slice(from.length) : path;
    for (const [path, entry] of [...this.entries]) {
      if (!inside(path, from)) continue;
      const next = move(path);
      this.entries.delete(path);
      this.entries.set(next, { ...entry, path: next, name: next.split("/").pop()! });
    }
    this.recent = this.recent.map((e) => ({ ...e, path: move(e.path) }));
    const { content: _, ...entry } = this.require(to);
    return entry;
  }

  async deleteWorkspaceEntry(path: string, recursive = false) {
    path = workspacePath(path);
    this.require(path);
    const paths = [...this.entries.keys()].filter((p) => inside(p, path));
    if (!recursive && paths.length > 1) throw new Error("Directory is not empty.");
    for (const item of paths) this.entries.delete(item);
    this.recent = this.recent.filter((e) => !inside(e.path, path));
    return { deleted: true };
  }

  private remember(path: string, { name, backend_id, pdk }: ProjectManifest) {
    this.recent = [
      { path, name, backend_id, pdk, opened_at: now() },
      ...this.recent.filter((e) => e.path !== path),
    ];
  }

  private async parse(content: string) {
    const data = JSON.parse(content);
    if (data?.format_version != null && data.format_version !== 1)
      throw new Error("Unsupported .ohw format version.");
    return parseProject(data?.format_version === 1 ? JSON.stringify(data.project) : content, await this.listBackends());
  }

  async openProject(path: string) {
    if (!/\.(ohw|json)$/i.test(path)) throw new Error("Choose an .ohw or .json project.");
    const file = await this.readWorkspaceFile(path);
    const project = await this.parse(file.content);
    this.opened.set(project.id, project);
    this.remember(file.path, project);
    return { path: file.path, project, runs: await this.listRuns(project.id), file_hash: await fileHash(file.content) };
  }

  async saveProject(path: string, project: ProjectManifest, expectedFileHash?: string | null) {
    path = workspacePath(path);
    if (!/\.ohw$/i.test(path)) throw new Error("Save the project with an .ohw extension.");
    if (expectedFileHash) {
      const existing = this.entries.get(path)?.content;
      if (existing === undefined || await fileHash(existing) !== expectedFileHash)
        throw new Error("conflict: PROJECT_CONFLICT: project file changed on disk since it was loaded");
    }
    const updated_at = now();
    const text = envelope({ ...project, updated_at });
    this.put(path, text);
    this.remember(path, project);
    return { path, updated_at, file_hash: await fileHash(text) };
  }

  async saveProjectAs(path: string, project: ProjectManifest) {
    if (!/\.ohw$/i.test(path)) path += ".ohw";
    // Only an explicit overwrite of the open project replaces a file that is not a project.
    const existing = this.entries.get(workspacePath(path))?.content;
    if (existing?.trim()) await this.parse(existing);
    return this.saveProject(path, project);
  }
  async listRecentProjects() {
    return structuredClone(this.recent);
  }
  async listRuns(projectId: string) {
    return structuredClone(this.history.filter((run) => run.project_id === projectId));
  }
  protected async savedResult<T>(id: string, name: string): Promise<T | null> {
    const path = ".openhighway-work/" + workSlug(id) + "/" + name + ".json";
    const saved = this.entries.get(path)?.content;
    return saved ? JSON.parse(saved) : null;
  }

  protected async saveResult<T>(id: string, name: string, value: T) {
    const path = ".openhighway-work/" + workSlug(id) + "/" + name + ".json";
    await this.writeWorkspaceFile(path, JSON.stringify(value), true);
    return value;
  }

  protected recordLvs(project: ProjectManifest, count: number) {
    const latest = this.history.filter(run => run.project_id === project.id &&
      run.backend_id === project.backend_id && run.pdk === project.pdk).at(-1);
    if (!latest) return;
    this.history = this.history.map(run => run !== latest ? run : {
      ...run, metrics: { ...run.metrics, digital: { ...run.metrics.digital, lvs_errors: count } },
    });
    return latest.run_id;
  }
  protected recordRun(record: RunRecord, start?: string) {
    this.history.push(record);
    if (record.succeeded) this.seedCheckpoints(record.project_id, record.backend_id, record.target_node_id, start);
  }

  async createProject(req: CreateProjectRequest) {
    const { backend_id, domain, pdk, target = null } = req;
    const name = req.name.trim();
    if (!name) throw new Error("Enter a project name.");
    const dir = workspacePath(req.destination_dir);
    const slug = projectSlug(name);
    const path = dir + "/" + slug + ".ohw";
    if (this.entries.has(path)) throw new Error("Project already exists.");
    const paths = (req.import_paths ?? []).map(p => workspacePath(p));
    paths.forEach(p => this.require(p));
    const imports = new Map([...this.entries].filter(([p, file]) =>
      !file.is_dir && !ignored.test(p) && paths.some(root => inside(p, root))));
    const files = [...imports.keys()];
    const report = scan(imports);
    const copy = (folder: string, items: string[]) => items.map(p => {
      if (req.copy_sources === false) return p;
      const root = dir + "/" + folder + "/";
      let dest = root + this.require(p).name;
      if (this.entries.has(dest)) dest = root + p;
      if (this.entries.has(dest)) throw new Error("File already exists: " + dest);
      this.put(dest, this.require(p).content);
      return dest;
    });
    for (const folder of projectFolders) this.ensureDir(dir + "/" + folder, true);
    const source_files = copy("sources", [...report.rtl_files, ...files.filter(p => /\.(spice|sp|cir|sch)$/i.test(p))]);
    const sim_files = copy("sim", [...report.testbench_files, ...report.sim_helper_files]);
    const layouts = files.filter(p => physicalLayout.test(p));
    const copied = copy(domain === "analog" ? "sources/analog" : "macros", layouts);
    const constraints = copy("constraints", files.filter(p => /\.(sdc|xdc|pcf)$/i.test(p)));
    const sdc = constraints.filter(p => /\.sdc$/i.test(p));
    const config: ProjectManifest["config"] = {};
    const clock = req.clock_port || report.suggested_clock_port;
    if (clock) config[backend_id === "librelane" ? "CLOCK_PORT" : "clock_port"] = clock;
    if (sdc.length === 1) config[backend_id === "librelane" ? "PNR_SDC_FILE" : "custom_sdc_file"] = sdc[0];
    const stamp = now();
    const project: ProjectManifest = {
      id: slug + "-" + crypto.randomUUID(), name, domain, backend_id, pdk, config, macros: [],
      top_module: req.top_module || report.suggested_top_module || "top",
      ...(domain !== "digital" && copied.length === 1 && { analog_setup: { layout_path: copied[0] } }),
      source_files, sim_files, target: target ?? { kind: "local" }, created_at: stamp, updated_at: stamp,
    };
    this.put(path, envelope(project));
    return this.openProject(path);
  }

  protected appendLogs(projectId: string, runId: string, lines: LogLine[]) {
    const key = JSON.stringify([projectId, runId]);
    this.logs.set(key, [...(this.logs.get(key) ?? []), ...lines]);
  }

  async getRunLogs(projectId: string, runId: string): Promise<LogLine[]> {
    const lines = this.logs.get(JSON.stringify([projectId, runId]));
    if (lines) return structuredClone(lines);
    const sample = runs.find(r => r.project_id === projectId && r.run_id === runId);
    return sample ? [{ seq: 1, timestamp: sample.started_at, severity: "info", text: "Sample run " + runId + " · " + sample.label }] : [];
  }

  async inspectTestbenches(req: InspectTestbenchesRequest) {
    return inspect(this.entries, req);
  }

  async getNetlistSummary(project_id: string): Promise<NetlistSummary> {
    const top_module = this.opened.get(project_id)?.top_module ?? "";
    const { hierarchy_area: modules } = await this.getDesignReport(project_id);
    if (!modules.length) return { project_id, top_module, modules, ports: [], cell_types: [],
      total_instances: 0, sequential_count: 0, combinational_count: 0 };
    return { project_id, top_module, modules, stage: "synth", total_instances: 1811,
      sequential_count: 608, combinational_count: 1203, cell_area_um2: 21090,
      cell_types: [
        { cell_name: "and2_1", category: "combinational", count: 890 },
        { cell_name: "dfxtp_1", category: "sequential", count: 608 },
        { cell_name: "buf_2", category: "buffer", count: 313 },
      ],
      ports: [{ name: "clk", direction: "input", width: 1 }, { name: "q", direction: "output", width: 8 }],
    };
  }

  /** The best-effort search for RTL lines, as the backend does it for registers and submodules. */
  private rtlLookup(id: string): RtlLookup {
    const files = (this.opened.get(id)?.source_files ?? []).filter(path => /\.s?v$/i.test(path));
    return (...texts) => {
      for (const rtl_file of files) {
        const lines = this.entries.get(rtl_file)?.content?.split("\n") ?? [];
        const line = lines.findIndex(line => texts.some(text => line.includes(text)));
        if (line >= 0) return { rtl_file, rtl_line: line + 1 };
      }
    };
  }

  private async placedLayout(id: string) {
    return (await this.listCheckpoints(id)).filter(cp => cp.def_path).at(-1)?.def_path ?? undefined;
  }

  async getPathSchematics({ project_id, run_id, max_paths }: PathSchematicsRequest): Promise<PathSchematicsResponse> {
    const runs = this.history.filter(run => run.project_id === project_id);
    if (run_id && !runs.some(run => run.run_id === run_id)) throw new Error("not found: run " + run_id);
    const [report, layout_document] = await Promise.all([this.getDesignReport(project_id), this.placedLayout(project_id)]);
    const file = ".openhighway-work/" + workSlug(project_id) + "/reports/critical_paths.rpt";
    const paths = pathSchematics(report, this.rtlLookup(project_id), layout_document, file);
    const warnings: string[] = [];
    if (!paths.length) warnings.push("No timing report yet. Run the flow to signoff first.");
    else if (run_id && run_id !== runs.at(-1)?.run_id) {
      // Only the summary of an earlier run is archived.
      for (const path of paths) Object.assign(path, { nodes: [], edges: [], data_path_delay_ns: 0, report_file: null, report_line: null });
      warnings.push("Only the timing summary of this run was archived, so its paths have no stages.");
    } else this.put(file, timingReport(paths));
    return { project_id, run_id, stage: report.stage, layout_document, warnings,
      paths: paths.slice(0, Math.min(30, Math.max(1, max_paths ?? 12))) };
  }

  async getModuleSchematic(req: ModuleSchematicRequest): Promise<ModuleSchematicResponse> {
    const { project_id } = req;
    const [report, layout] = await Promise.all([this.getDesignReport(project_id), this.placedLayout(project_id)]);
    const netlist = ".openhighway-work/" + workSlug(project_id) + "/1_synth.v";
    return moduleSchematic(req, { report, layout, rtl: this.rtlLookup(project_id), top: this.opened.get(project_id)?.top_module ?? "top",
      netlist: this.entries.has(netlist) ? netlist : undefined });
  }

  async diffRuns(req: RunDiffRequest): Promise<RunDiffResponse> {
    return structuredClone(compareRuns(this.history.filter(run => run.project_id === req.project_id), req));
  }

  async extractOdbDef({ project, odb_path }: ExtractOdbDefRequest) {
    const file = await this.readWorkspaceFile(odb_path);
    if (!/\.odb$/i.test(file.path) || /1_synth/i.test(file.path)) throw new Error("Choose a physical checkpoint.");
    const sibling = file.path.replace(/\.odb$/i, ".def");
    if ((this.entries.get(sibling)?.modified_at ?? "") >= (file.modified_at ?? "")) return { def_path: sibling };
    const def_path = workspacePath(".openhighway-work/" + project.id + "/odb-cache/" + sibling.split("/").pop());
    this.put(def_path, "DESIGN " + project.top_module + " ;\nEND DESIGN\n");
    return { def_path };
  }

  async listTemplates() {
    return structuredClone(templates);
  }

  async createFromTemplate(templateId: string, destinationDir: string, projectName: string) {
    const template = templates.find((t) => t.id === templateId);
    if (!template || !projectName.trim()) throw new Error("Select a template and enter a project name.");
    const dir = workspacePath(destinationDir);
    const base = projects[template.domain === "analog" ? 2 : 1];
    const path = dir + "/" + projectSlug(projectName) + ".ohw";
    const source = dir + "/" + base.source_files[0].split("/").slice(-2).join("/");
    if (this.entries.has(path) || this.entries.has(source)) throw new Error("Template files already exist.");
    const timestamp = now();
    const project: ProjectManifest = {
      ...base, id: crypto.randomUUID(), name: projectName.trim(), backend_id: template.backend_id,
      target: { kind: "docker", mounts: [], image: template.backend_id === "orfs"
        ? "openroad/orfs:latest" : "hpretl/iic-osic-tools:latest" },
      pdk: template.pdk, source_files: [source], created_at: timestamp, updated_at: timestamp,
    };
    this.put(source, examples[base.source_files[0]]);
    this.put(path, envelope(project));
    this.seedCheckpoints(project.id, project.backend_id);
    return this.openProject(path);
  }

  protected auditInputs(project: ProjectManifest, audit: "cdc" | "sdc") {
    const { top_module, source_files, config, backend_id, pdk } = project;
    const rtl = source_files.filter(path => /\.s?vh?$/i.test(path));
    const settings = [config.verilog_defines, config.VERILOG_DEFINES, config.include_dirs];
    if (audit === "sdc") {
      settings.push(backend_id, pdk, config.clock_period_ns, config.CLOCK_PERIOD, config.clock_port, config.CLOCK_PORT);
      for (const path of [config.custom_sdc_file, config.PNR_SDC_FILE, config.SDC_FILE, config.SIGNOFF_SDC_FILE])
        if (typeof path === "string") rtl.push(path);
    }
    return sha256(signature([top_module, settings, rtl.map(path => [path, this.entries.get(path)?.content])]));
  }

  async fingerprintProject({ project }: FingerprintRequest): Promise<FingerprintResponse> {
    // Mock runs and comparisons both read the offline workspace, never editor drafts.
    const hash = (inputs: unknown, paths: unknown[]) => sha256(signature({ inputs,
      files: Object.fromEntries(paths.filter(p => typeof p === "string").map(path => [path, this.entries.get(path)?.content])) }));
    const { source_files, macros, pdk, analog_setup, cosim_setup } = project;
    const circuits = source_files.filter(path => !/\.s?vh?$/i.test(path));
    const rtl = source_files.filter(path => !/\.(spice|sp|cir|sch)$/i.test(path));
    const { analog_setup: _, floorplan, ...shared } = runInputs(project);
    const settings = Object.values(project.config).flat();
    // Each result depends on its own half of a mixed-signal project.
    const [sources_fingerprint, analog_verify_fingerprint, cosim_fingerprint] = await Promise.all([
      project.backend_id === "spice" ? hash({ ...shared, source_files: circuits, analog_setup }, [...circuits, ...settings])
        : hash({ ...shared, source_files: rtl, floorplan },
          [...rtl, ...macros.flatMap(m => [m.lef_path, m.gds_path, m.lib_path]), ...settings]),
      hash([pdk, circuits, analog_setup?.layout_path, analog_setup?.top_cell], [...circuits, analog_setup?.layout_path]),
      hash([pdk, cosim_setup], [...source_files, ...cosim_setup?.digital_sources ?? [], cosim_setup?.analog_netlist]),
    ]);
    const dir = ".openhighway-work/" + workSlug(project.id) + "/";
    // Mock runs can regenerate identical OpenDB contents, including on a resumed ECO.
    const latest = this.history.filter(r => r.project_id === project.id && r.backend_id === project.backend_id && r.pdk === pdk).at(-1);
    const artifacts = [...this.entries.keys()].filter(path => path.startsWith(dir) && /\.(odb|spef|v)$|\/state_out\.json$/i.test(path));
    const proof = (file: string) => hash([project.backend_id, project.top_module, pdk, rtl, macros, project.config.verilog_defines,
      project.config.VERILOG_DEFINES], [...rtl, ...macros.map(m => m.lef_path?.replace(/\.lef$/i, ".bb.v")), dir + file]);
    return { sources_fingerprint, analog_verify_fingerprint, cosim_fingerprint,
      dynamic_power_fingerprint: await hash([sources_fingerprint, latest?.run_id], artifacts),
      lec_post_synth_fingerprint: await proof("1_synth.v"), lec_post_pnr_fingerprint: await proof("6_final.v") };
  }

  async runDoctor(target: ExecutionTargetConfig, backendId = "orfs") {
    const tool = backendId === "spice" ? "ngspice" : backendId === "librelane" ? "librelane" : "openroad";
    const checks: DoctorCheck[] = [
      { id: "tool", label: tool, status: "ok", detail: "Available in the simulated environment." },
      { id: "pdk", label: "PDK root", status: "warning", detail: "PDK_ROOT is unset.",
        hint: "Set the path to your installed PDKs.", command_hint: "export PDK_ROOT=$HOME/.volare" },
    ];
    if (target.kind === "docker") checks.push({
      id: "image", label: "Docker image", status: "error", detail: "No simulated image installed.",
      hint: "Pull the image before running.", command_hint: "docker pull " +
        (target.image || (backendId === "orfs" ? "openroad/orfs" : "hpretl/iic-osic-tools")),
    });
    if (target.kind === "ssh_remote") checks.push({
      id: "ssh", label: "SSH host", status: target.host ? "ok" : "error", detail: target.host || "Missing host.",
    });
    return { target_kind: target.kind, checks, ready: !checks.some((c) => c.status === "error") };
  }

  private seedCheckpoints(id: string, backend: string, target?: string | null, start?: string) {
    if (backend === "spice") return;
    const dir = ".openhighway-work/" + workSlug(id) + "/";
    const stages = ["synth", "floorplan", "place", "cts", "route", backend === "librelane" ? "signoff" : "finish"];
    const end = target ? stages.indexOf(target) + 1 : stages.length;
    const first = start ? stages.indexOf(start) : 0;
    const previous = this.checkpoints.get(id) ?? [];
    const generated = stages.slice(first, end).map((node_id, offset) => {
      const i = first + offset;
      const final = i === stages.length - 1;
      const name = final ? "6_final" : (i + 7 - stages.length) + "_" + node_id;
      const base = dir + name;
      this.put(base + ".odb", "Mock OpenDB");
      // The sibling DEF must be at least as recent as its ODB for extractOdbDef.
      if (i > 1) this.put(base + ".def", "DESIGN " + name + " ;\nEND DESIGN\n");
      if (final) this.put(base + ".gds", "Mock GDSII");
      if (i === 0 || final) this.put(base + ".v", "// Mock gate netlist " + now());
      return {
        node_id, label: name, def_path: base + ".def", odb_path: base + ".odb",
        gds_path: final ? base + ".gds" : null,
      };
    });
    this.checkpoints.set(id, [
      ...previous.filter(cp => stages.slice(0, first).includes(cp.node_id)),
      ...generated,
      ...previous.filter(cp => stages.indexOf(cp.node_id) >= end),
    ]);
  }

  async listCheckpoints(projectId: string) {
    const present = (path?: string | null) => path && this.entries.has(path) ? path : null;
    return (this.checkpoints.get(projectId) ?? []).map((cp) => ({
      ...cp, def_path: present(cp.def_path), odb_path: present(cp.odb_path), gds_path: present(cp.gds_path),
    })).filter((cp) => cp.def_path || cp.odb_path || cp.gds_path);
  }

  async openExternalViewer(viewer: ExternalViewerKind, artifactPath: string, options?: ExternalViewerLaunchOptions) {
    const commands = { open_road_gui: "openroad -gui", k_layout: "klayout", xschem: "xschem", surfer: "surfer", magic: "magic", vs_code: "code" };
    const file = await this.readWorkspaceFile(artifactPath);
    const { pdk, line } = options ?? {};
    const tech = "$PDK_ROOT/" + pdk + "/libs.tech/";
    const args = [commands[viewer]];
    if (pdk && viewer === "magic") args.push("-rcfile", tech + "magic/" + pdk + ".magicrc");
    if (pdk && viewer === "k_layout") args.push("-l", tech + "klayout/tech/" + pdk + ".lyp");
    if (pdk && viewer === "xschem") args.push("--rcfile", tech + "xschem/xschemrc");
    if (viewer === "vs_code" && line != null) args.push("-g", file.path + ":" + line);
    else args.push(file.path);
    return { launched: true, command: args.map(arg => /\s/.test(arg) ? JSON.stringify(arg) : arg).join(" ") };
  }
}
