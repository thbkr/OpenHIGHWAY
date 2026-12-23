import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import type { WorkspaceClient } from "./workspace";
import { topModuleError } from "../hdl";
import { proControls } from "./mockProConfig";
import { mockDigitalConfig } from "./mockDigitalConfig";
import { MockAnalysis } from "./mockAnalysis";
import { simulate } from "./simulate";
import type {
  DoctorReport, ExecutionTargetConfig, ExternalViewerKind, OpenedProject, ProjectTemplateInfo,
  RecentProjectEntry, RunRecord, SaveProjectResponse, StageCheckpoint, WorkspaceEntry,
  WorkspaceFileContent, WriteFileResponse,
  AppEvent,
  BackendInfo,
  ConfigSchema,
  ConfigField,
  FlowGraph,
  GeneratedConfigBundle,
  HardwareProfile,
  LayoutInfo,
  ProjectManifest,
  ViewportRequest,
  WaveformArtifact, WaveformInfo, WaveformQueryRequest, WaveformQueryResponse,
  RtlSimRequest, RtlSimResult, SweepRecord, SweepRequest,
  AnalyzeDiagnosticsRequest, AnalyzeDiagnosticsResponse,
  DesignReport, RtlScanRequest, RtlScanReport, ImportFilelistRequest, ImportFilelistResponse,
  ImportFilesRequest, ImportFilesResponse, PreflightRequest, PreflightResponse, CleanWorkResponse, RevealPathResponse,
} from "../contracts/protocol";

type EventHandler = (event: AppEvent) => void;
type ConnectionHandler = (connected: boolean) => void;

export interface OpenHighwayClient extends WorkspaceClient {
  mode: "tauri" | "http" | "mock";
  takeLaunchProject?(): Promise<string | null>;
  onLaunchProject?(notify: () => void): Promise<() => void>;
  pickImportPaths?(directory: boolean): Promise<string[]>;
  pickProjectFile?(): Promise<string | null>;
  pickSaveProjectPath?(defaultPath?: string): Promise<string | null>;
  pickDirectory?(defaultPath?: string): Promise<string | null>;
  probeHardware(): Promise<HardwareProfile>;
  listBackends(): Promise<BackendInfo[]>;
  getConfigSchema(backendId: string): Promise<ConfigSchema>;
  previewConfig(project: ProjectManifest): Promise<GeneratedConfigBundle>;
  planFlow(project: ProjectManifest): Promise<FlowGraph>;
  runFlow(project: ProjectManifest, targetNodeId?: string): Promise<string>;
  cancelRun(runId: string): Promise<void>;
  // Returns cleanup immediately, even while the event stream is connecting.
  subscribeEvents(onEvent: EventHandler, onConnection?: ConnectionHandler): () => void;
  getDesignReport(projectId: string): Promise<DesignReport>;
  scanRtlProject(req: RtlScanRequest): Promise<RtlScanReport>;
  importFilelist(req: ImportFilelistRequest): Promise<ImportFilelistResponse>;
  importFilesToWorkspace(req: ImportFilesRequest): Promise<ImportFilesResponse>;
  preflightProject(req: PreflightRequest): Promise<PreflightResponse>;
  cleanProjectWork(projectId: string, keepHistory?: boolean): Promise<CleanWorkResponse>;
  revealInFileManager(path: string): Promise<RevealPathResponse>;
  listWaveforms(projectId: string): Promise<WaveformArtifact[]>;
  describeWaveform(documentId: string): Promise<WaveformInfo>;
  queryWaveform(req: WaveformQueryRequest): Promise<WaveformQueryResponse>;
  runRtlSim(req: RtlSimRequest): Promise<RtlSimResult>;
  runSweep(req: SweepRequest): Promise<{ sweep_id: string }>;
  cancelSweep(sweepId: string): Promise<{ cancelled: boolean }>;
  listSweeps(projectId: string): Promise<SweepRecord[]>;
  analyzeDiagnostics(req: AnalyzeDiagnosticsRequest): Promise<AnalyzeDiagnosticsResponse>;
  describeLayout(documentId: string): Promise<LayoutInfo>;
  renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray>;
}

class TauriTransport implements OpenHighwayClient {
  mode = "tauri" as const;

  takeLaunchProject() {
    return invoke<string | null>("take_launch_project");
  }
  onLaunchProject(notify: () => void) {
    return listen("launch-project", notify);
  }
  async pickImportPaths(directory: boolean) {
    const selected = await openDialog({ title: directory ? "Import Folder" : "Import Files", directory, multiple: true });
    return selected ?? [];
  }
  async pickProjectFile() {
    const selected = await openDialog({
      title: "Open OpenHIGHWAY Project",
      multiple: false,
      directory: false,
      filters: [
        { name: "OpenHIGHWAY Project", extensions: ["ohw", "json"] },
        { name: "All Files", extensions: ["*"] },
      ],
    });
    return typeof selected === "string" ? selected : null;
  }
  async pickSaveProjectPath(defaultPath?: string) {
    return saveDialog({
      title: "Save OpenHIGHWAY Project As",
      defaultPath,
      filters: [{ name: "OpenHIGHWAY Project", extensions: ["ohw"] }],
    });
  }
  async pickDirectory(defaultPath?: string) {
    const selected = await openDialog({
      title: "Select Destination Directory",
      multiple: false,
      directory: true,
      defaultPath,
    });
    return typeof selected === "string" ? selected : null;
  }

  openProject(path: string) {
    return invoke<OpenedProject>("open_project", { path });
  }
  saveProject(path: string, project: ProjectManifest) {
    return invoke<SaveProjectResponse>("save_project", { path, project });
  }
  saveProjectAs(path: string, project: ProjectManifest) {
    return invoke<SaveProjectResponse>("save_project_as", { path, project });
  }
  listRecentProjects() {
    return invoke<RecentProjectEntry[]>("list_recent_projects");
  }
  listRuns(projectId: string) {
    return invoke<RunRecord[]>("list_runs", { projectId });
  }
  listWorkspaceTree(dir = "") {
    return invoke<WorkspaceEntry[]>("list_workspace_tree", { dir });
  }
  readWorkspaceFile(path: string) {
    return invoke<WorkspaceFileContent>("read_workspace_file", { path });
  }
  writeWorkspaceFile(path: string, content: string, createDirs = false) {
    return invoke<WriteFileResponse>("write_workspace_file", { path, content, createDirs });
  }
  createWorkspaceDir(path: string) {
    return invoke<WorkspaceEntry>("create_workspace_dir", { path });
  }
  renameWorkspaceEntry(from: string, to: string) {
    return invoke<WorkspaceEntry>("rename_workspace_entry", { from, to });
  }
  deleteWorkspaceEntry(path: string, recursive = false) {
    return invoke<{ deleted: boolean }>("delete_workspace_entry", { path, recursive });
  }
  runDoctor(target: ExecutionTargetConfig, backendId?: string) {
    return invoke<DoctorReport>("run_doctor", { target, backendId });
  }
  listTemplates() {
    return invoke<ProjectTemplateInfo[]>("list_templates");
  }
  createFromTemplate(templateId: string, destinationDir: string, projectName: string) {
    return invoke<OpenedProject>("create_from_template", { templateId, destinationDir, projectName });
  }
  listCheckpoints(projectId: string) {
    return invoke<StageCheckpoint[]>("list_checkpoints", { projectId });
  }
  openExternalViewer(viewer: ExternalViewerKind, artifactPath: string) {
    return invoke<{ launched: boolean; command: string }>("open_external_viewer", { viewer, artifactPath });
  }

  probeHardware() {
    return invoke<HardwareProfile>("probe_hw");
  }
  listBackends() {
    return invoke<BackendInfo[]>("list_backends");
  }
  getConfigSchema(backendId: string) {
    return invoke<ConfigSchema>("get_config_schema", { backendId });
  }
  previewConfig(project: ProjectManifest) {
    return invoke<GeneratedConfigBundle>("preview_generated_config", { project });
  }
  planFlow(project: ProjectManifest) {
    return invoke<FlowGraph>("plan_flow", { project });
  }
  runFlow(project: ProjectManifest, targetNodeId?: string) {
    return invoke<string>("run_flow", { project, targetNodeId });
  }
  cancelRun(runId: string) {
    return invoke<void>("cancel_run", { runId });
  }
  subscribeEvents(onEvent: EventHandler, onConnection?: ConnectionHandler) {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    async function connect() {
      const stop = await listen<AppEvent>("app-event", ({ payload }) => {
        if (!disposed) onEvent(payload);
      });
      if (disposed) return stop();
      unlisten = stop;
      await invoke("subscribe_events");
      if (!disposed) onConnection?.(true);
    }
    connect().catch((error) => {
      if (!disposed) onEvent({ event: "error", message: String(error) });
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }
  getDesignReport(projectId: string) {
    return invoke<DesignReport>("get_design_report", { projectId });
  }
  scanRtlProject(req: RtlScanRequest) {
    return invoke<RtlScanReport>("scan_rtl_project", { req });
  }
  importFilelist(req: ImportFilelistRequest) {
    return invoke<ImportFilelistResponse>("import_filelist", { req });
  }
  importFilesToWorkspace(req: ImportFilesRequest) {
    return invoke<ImportFilesResponse>("import_files_to_workspace", { req });
  }
  preflightProject(req: PreflightRequest) {
    return invoke<PreflightResponse>("preflight_project", { req });
  }
  cleanProjectWork(projectId: string, keepHistory = true) {
    return invoke<CleanWorkResponse>("clean_project_work", { projectId, keepHistory });
  }
  revealInFileManager(path: string) {
    return invoke<RevealPathResponse>("reveal_in_file_manager", { path });
  }
  listWaveforms(projectId: string) {
    return invoke<WaveformArtifact[]>("list_waveforms", { projectId });
  }
  describeWaveform(documentId: string) {
    return invoke<WaveformInfo>("describe_waveform", { documentId });
  }
  queryWaveform(req: WaveformQueryRequest) {
    return invoke<WaveformQueryResponse>("query_waveform", { req });
  }
  runRtlSim(req: RtlSimRequest) {
    return invoke<RtlSimResult>("run_rtl_sim", { req });
  }
  runSweep(req: SweepRequest) {
    return invoke<{ sweep_id: string }>("run_sweep", { req });
  }
  cancelSweep(sweepId: string) {
    return invoke<{ cancelled: boolean }>("cancel_sweep", { sweepId });
  }
  listSweeps(projectId: string) {
    return invoke<SweepRecord[]>("list_sweeps", { projectId });
  }
  analyzeDiagnostics(req: AnalyzeDiagnosticsRequest) {
    return invoke<AnalyzeDiagnosticsResponse>("analyze_diagnostics", { req });
  }
  describeLayout(documentId: string) {
    return invoke<LayoutInfo>("describe_layout", { documentId });
  }
  async renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray> {
    const buf = await invoke<ArrayBuffer>("render_layout_frame", { req });
    return new Uint8ClampedArray(buf);
  }
}

class HttpTransport implements OpenHighwayClient {
  mode = "http" as const;

  constructor(private readonly baseUrl = "") {}

  private async json<T>(path: string, method = "GET", body?: unknown): Promise<T> {
    const res = await fetch(this.baseUrl + path, {
      method,
      headers: body === undefined ? {} : { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    if (!res.ok) {
      const detail = await res.json().catch(() => null);
      if (res.status === 404 && !detail)
        throw new Error(`HTTP 404 on ${path.split("?")[0]}. Check server version and workspace path.`);
      throw new Error(detail?.error ?? detail?.message ?? `HTTP ${res.status} on ${path}`);
    }
    return res.json();
  }

  openProject(path: string) {
    return this.json<OpenedProject>("/api/project/open", "POST", { path });
  }
  saveProject(path: string, project: ProjectManifest) {
    return this.json<SaveProjectResponse>("/api/project/save", "POST", { path, project });
  }
  saveProjectAs(path: string, project: ProjectManifest) {
    return this.json<SaveProjectResponse>("/api/project/save-as", "POST", { path, project });
  }
  listRecentProjects() {
    return this.json<RecentProjectEntry[]>("/api/project/recent");
  }
  listRuns(projectId: string) {
    return this.json<RunRecord[]>("/api/runs/" + encodeURIComponent(projectId));
  }
  listWorkspaceTree(dir = "") {
    return this.json<WorkspaceEntry[]>("/api/files/tree?dir=" + encodeURIComponent(dir));
  }
  readWorkspaceFile(path: string) {
    return this.json<WorkspaceFileContent>("/api/files/read?path=" + encodeURIComponent(path));
  }
  writeWorkspaceFile(path: string, content: string, createDirs = false) {
    return this.json<WriteFileResponse>("/api/files/write", "PUT", { path, content, create_dirs: createDirs });
  }
  createWorkspaceDir(path: string) {
    return this.json<WorkspaceEntry>("/api/files/mkdir", "POST", { path });
  }
  renameWorkspaceEntry(from: string, to: string) {
    return this.json<WorkspaceEntry>("/api/files/rename", "POST", { from, to });
  }
  deleteWorkspaceEntry(path: string, recursive = false) {
    const query = new URLSearchParams({ path, recursive: String(recursive) });
    return this.json<{ deleted: boolean }>("/api/files?" + query, "DELETE");
  }
  runDoctor(target: ExecutionTargetConfig, backendId?: string) {
    return this.json<DoctorReport>("/api/doctor", "POST", { target, backend_id: backendId });
  }
  listTemplates() {
    return this.json<ProjectTemplateInfo[]>("/api/templates");
  }
  createFromTemplate(templateId: string, destinationDir: string, projectName: string) {
    return this.json<OpenedProject>("/api/templates/create", "POST", {
      template_id: templateId, destination_dir: destinationDir, project_name: projectName,
    });
  }
  listCheckpoints(projectId: string) {
    return this.json<StageCheckpoint[]>("/api/project/" + encodeURIComponent(projectId) + "/checkpoints");
  }
  openExternalViewer(viewer: ExternalViewerKind, artifactPath: string) {
    return this.json<{ launched: boolean; command: string }>("/api/viewer/open", "POST", {
      viewer, artifact_path: artifactPath,
    });
  }

  probeHardware() {
    return this.json<HardwareProfile>("/api/hw");
  }
  listBackends() {
    return this.json<BackendInfo[]>("/api/backends");
  }
  getConfigSchema(backendId: string) {
    return this.json<ConfigSchema>(`/api/schema/${encodeURIComponent(backendId)}`);
  }
  previewConfig(project: ProjectManifest) {
    return this.json<GeneratedConfigBundle>("/api/config/preview", "POST", project);
  }
  planFlow(project: ProjectManifest) {
    return this.json<FlowGraph>("/api/flow/plan", "POST", project);
  }
  async runFlow(project: ProjectManifest, targetNodeId?: string) {
    const { run_id } = await this.json<{ run_id: string }>("/api/flow/run", "POST", {
      project,
      target_node_id: targetNodeId,
    });
    return run_id;
  }
  async cancelRun(runId: string) {
    await this.json("/api/flow/cancel", "POST", { run_id: runId });
  }
  subscribeEvents(onEvent: EventHandler, onConnection?: ConnectionHandler) {
    const url = new URL(this.baseUrl + "/api/events", window.location.href);
    url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    let socket: WebSocket;
    let retry: number | undefined;
    let delay = 500;
    function connect() {
      socket = new WebSocket(url);
      socket.onopen = () => {
        delay = 500;
        onConnection?.(true);
      };
      socket.onmessage = ({ data }) => {
        let event: AppEvent;
        try {
          event = JSON.parse(data);
        } catch {
          onEvent({ event: "error", message: "Invalid event JSON" });
          return;
        }
        onEvent(event);
      };
      socket.onclose = () => {
        onConnection?.(false);
        retry = window.setTimeout(connect, delay);
        delay = Math.min(delay * 2, 10000);
      };
    }
    connect();
    return () => {
      window.clearTimeout(retry);
      socket.onopen = socket.onmessage = socket.onclose = null;
      socket.close();
    };
  }
  getDesignReport(projectId: string) {
    return this.json<DesignReport>("/api/project/" + encodeURIComponent(projectId) + "/report");
  }
  scanRtlProject(req: RtlScanRequest) {
    return this.json<RtlScanReport>("/api/rtl/scan", "POST", req);
  }
  importFilelist(req: ImportFilelistRequest) {
    return this.json<ImportFilelistResponse>("/api/rtl/import-filelist", "POST", req);
  }
  importFilesToWorkspace(req: ImportFilesRequest) {
    return this.json<ImportFilesResponse>("/api/files/import", "POST", req);
  }
  preflightProject(req: PreflightRequest) {
    return this.json<PreflightResponse>("/api/project/preflight", "POST", req);
  }
  cleanProjectWork(projectId: string, keepHistory = true) {
    return this.json<CleanWorkResponse>("/api/project/" + encodeURIComponent(projectId) + "/clean?keep_history=" + keepHistory, "POST");
  }
  revealInFileManager(path: string) {
    return this.json<RevealPathResponse>("/api/files/reveal", "POST", { path });
  }
  listWaveforms(projectId: string) {
    return this.json<WaveformArtifact[]>("/api/waveforms/" + encodeURIComponent(projectId));
  }
  describeWaveform(documentId: string) {
    return this.json<WaveformInfo>("/api/waveform/info?id=" + encodeURIComponent(documentId));
  }
  queryWaveform(req: WaveformQueryRequest) {
    return this.json<WaveformQueryResponse>("/api/waveform/query", "POST", req);
  }
  runRtlSim(req: RtlSimRequest) {
    return this.json<RtlSimResult>("/api/sim/rtl", "POST", req);
  }
  runSweep(req: SweepRequest) {
    return this.json<{ sweep_id: string }>("/api/sweep/run", "POST", req);
  }
  cancelSweep(sweepId: string) {
    return this.json<{ cancelled: boolean }>("/api/sweep/cancel", "POST", { sweep_id: sweepId });
  }
  listSweeps(projectId: string) {
    return this.json<SweepRecord[]>("/api/sweeps/" + encodeURIComponent(projectId));
  }
  analyzeDiagnostics(req: AnalyzeDiagnosticsRequest) {
    return this.json<AnalyzeDiagnosticsResponse>("/api/diagnostics/analyze", "POST", req);
  }
  describeLayout(documentId: string) {
    return this.json<LayoutInfo>(`/api/viz/document?id=${encodeURIComponent(documentId)}`);
  }
  async renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray> {
    const res = await fetch(`${this.baseUrl}/api/viz/frame`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(req),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status} on /api/viz/frame`);
    return new Uint8ClampedArray(await res.arrayBuffer());
  }
}

/**
 * Standalone MockTransport so GPT can develop & iterate on the entire UI
 * without needing Docker, ORFS, or a running Rust backend.
 */
class MockTransport extends MockAnalysis implements OpenHighwayClient {
  mode = "mock" as const;

  async probeHardware(): Promise<HardwareProfile> {
    return {
      device_class: "integrated_gpu",
      adapter_name: "Mock Integrated GPU (Unified Memory)",
      graphics_backend: "mock-canvas",
      unified_memory: true,
      cpu_logical_cores: 12,
      system_memory_mib: 32768,
      recommended_tile_cache_mib: 1024,
    };
  }

  async listBackends(): Promise<BackendInfo[]> {
    return [
      {
        id: "orfs",
        display_name: "OpenROAD-flow-scripts (ORFS)",
        description: "Yosys + OpenROAD/OpenSTA + KLayout unified digital RTL-to-GDSII flow.",
        supported_domains: ["digital", "mixed_signal"],
        supported_pdks: ["sky130hd", "asap7", "nangate45", "ihp-sg13g2", "gf180"],
      },
      {
        id: "librelane",
        display_name: "LibreLane (FOSSi Foundation)",
        description: "Turnkey tapeout flow with Magic/Netgen/KLayout signoff.",
        supported_domains: ["digital", "mixed_signal"],
        supported_pdks: ["sky130A", "gf180mcuD", "ihp-sg13g2"],
      },
      {
        id: "spice",
        display_name: "Analog SPICE Cockpit (ngspice)",
        description: "Headless ngspice simulation with parallel PVT corner sweeps.",
        supported_domains: ["analog", "mixed_signal"],
        supported_pdks: ["sky130A", "ihp-sg13g2", "gf180mcuD"],
      },
    ];
  }

  async getConfigSchema(backendId: string): Promise<ConfigSchema> {
    const field = (
      key: string,
      label: string,
      default_value: unknown,
      field_type: ConfigField["field_type"],
      unit?: string,
    ): ConfigField => ({
      key,
      label,
      default_value,
      field_type,
      unit,
      required: true,
      description: label,
      advanced: false,
    });
    if (backendId === "spice")
      return {
        backend_id: backendId,
        version: "1.0",
        sections: [
          {
            id: "pvt",
            title: "PVT Corner Matrix",
            fields: [
              field(
                "vdd_v",
                "Nominal Supply (VDD)",
                1.8,
                { type: "float", min: 0.5, max: 5, step: 0.1 },
                "V",
              ),
              field("corners", "Corners", "tt_25c,ss_125c,ff_m40c", { type: "string" }),
            ],
          },
        ],
      };
    const orfs = backendId === "orfs";
    const frontends = orfs ? ["auto", "default", "slang"] : ["auto", "true", "false"];
    const schema: ConfigSchema = {
      backend_id: backendId,
      version: "1.0",
      sections: [
        {
          id: "hdl",
          title: "SystemVerilog",
          description: "Auto selects slang for .sv and .svh sources.",
          fields: [field(orfs ? "hdl_frontend" : "USE_SLANG", orfs ? "HDL Frontend" : "Use slang", "auto", {
            type: "enum", options: frontends.map(value => ({ value, label: value })),
          })],
        },
        {
          id: "timing",
          title: "Clock & Timing",
          fields: [
            field(orfs ? "clock_port" : "CLOCK_PORT", "Clock Port", "clk", { type: "string" }),
            field(
              orfs ? "clock_period_ns" : "CLOCK_PERIOD",
              "Clock Period",
              10,
              { type: "float", min: 0.5, max: 1000, step: 0.5 },
              "ns",
            ),
          ],
        },
      ],
    };
    if (!orfs)
      schema.sections.push({
        id: "floorplan", title: "Floorplan",
        fields: [field("FP_CORE_UTIL", "Core Utilization", 40, { type: "integer", min: 5, max: 95 }, "%")],
      });
    if (orfs)
      schema.sections.push({
        id: "floorplan",
        title: "Floorplan & Density",
        fields: [
          field("core_utilization", "Core Utilization", 40, { type: "integer", min: 5, max: 95 }, "%"),
          field("place_density", "Placement Density", 0.6, {
            type: "float",
            min: 0.1,
            max: 0.95,
            step: 0.05,
          }),
          {
            ...field("abc_area", "Synthesis Goal", "delay", {
              type: "enum",
              options: [
                { value: "delay", label: "Speed (Delay)" },
                { value: "area", label: "Compact (Area)" },
              ],
            }),
            advanced: true,
          },
        ],
      });
    schema.sections.push({
      id: "areas",
      title: "Explicit floorplan",
      description: "Optional x0 y0 x1 y1 in µm. Die area overrides core utilization.",
      fields: [
        { ...field(orfs ? "die_area" : "DIE_AREA", "Die Area", "", { type: "string" }, "µm"), required: false },
        { ...field(orfs ? "core_area" : "CORE_AREA", "Core Area", "", { type: "string" }, "µm"), required: false },
      ],
    });
    schema.sections.push(proControls(orfs));
    return schema;
  }

  async previewConfig(project: ProjectManifest): Promise<GeneratedConfigBundle> {
    const { top_module, backend_id } = project;
    const error = topModuleError(top_module);
    if (error) throw new Error(error);
    const schema = await this.getConfigSchema(backend_id);
    const defaults = Object.fromEntries(
      schema.sections.flatMap((s) => s.fields.map((f) => [f.key, f.default_value])),
    );
    const config = { ...defaults, ...project.config };
    if (backend_id === "spice")
      return {
        files: {
          "tb_top.spice": `* Mock SPICE deck\n.title ${top_module}\n.param VDD=${config.vdd_v}\n.end`,
        },
      };
    return mockDigitalConfig(project, config);
  }

  async planFlow(project: ProjectManifest): Promise<FlowGraph> {
    const analog = project.backend_id === "spice";
    const corners = String(project.config.corners ?? "tt_25c,ss_125c,ff_m40c")
      .split(",")
      .map((c) => c.trim())
      .filter(Boolean);
    type Stage = [string, string, string, string[]];
    const stages: Stage[] = analog
      ? [
          ["netlist", "SPICE Netlist", "Preparation", []],
          ...corners.map((c): Stage => ["sim_" + c, "ngspice (" + c + ")", "PVT Corners", ["netlist"]]),
          ["summarize", "Spec & Corner Summary", "Signoff", corners.map((c) => "sim_" + c)],
        ]
      : project.backend_id === "librelane"
        ? [
            ["synth", "Synthesis", "Frontend", []],
            ["floorplan", "Floorplan", "Physical", ["synth"]],
            ["place", "Placement", "Physical", ["floorplan"]],
            ["cts", "Clock Tree Synthesis", "Physical", ["place"]],
            ["route", "Routing", "Physical", ["cts"]],
            ["signoff", "Signoff (DRC / LVS / GDSII)", "Signoff", ["route"]],
          ]
        : [
            ["synth", "Synthesis (Yosys)", "Synthesis", []],
            ["floorplan", "Floorplan & PDN", "Physical Design", ["synth"]],
            ["place", "Placement", "Physical Design", ["floorplan"]],
            ["cts", "Clock Tree Synthesis", "Physical Design", ["place"]],
            ["route", "Global & Detailed Route", "Physical Design", ["cts"]],
            ["finish", "Signoff STA & GDSII", "Signoff & GDSII", ["route"]],
          ];

    return {
      id: `mock-${project.id}`,
      backend_id: project.backend_id,
      nodes: stages.map(([id, label, group, deps]) => ({
        id,
        label,
        kind: id,
        domain: project.domain,
        group,
        depends_on: [...deps],
        inputs: [],
        outputs: [],
        backend_params: {},
        status: "pending",
        produced_artifacts: [],
      })),
    };
  }

  private simulation?: ReturnType<typeof simulate>;

  subscribeEvents(onEvent: EventHandler, onConnection?: ConnectionHandler) {
    this.listeners.add(onEvent);
    this.replaySweeps(onEvent);
    onConnection?.(true);
    return () => {
      this.listeners.delete(onEvent);
    };
  }
  async runFlow(project: ProjectManifest, targetNodeId?: string) {
    const graph = await this.planFlow(project);
    if (this.simulation) throw new Error("Simulation already running");
    this.simulation = simulate(project, graph, targetNodeId, (event) => {
      if (event.event === "run_finished") {
        this.simulation = undefined;
        this.recordRun(event.record);
      }
      this.listeners.forEach((listener) => listener(event));
    });
    return this.simulation.runId;
  }
  async cancelRun(runId: string) {
    if (this.simulation?.runId === runId) this.simulation.cancel();
  }

  async cleanProjectWork(projectId: string, keepHistory = true) {
    if (this.simulation?.projectId === projectId) throw new Error("Wait for the active flow to finish before cleaning.");
    return this.cleanSweepWork(projectId, keepHistory);
  }

  async describeLayout(documentId: string): Promise<LayoutInfo> {
    if (documentId !== "demo_soc") await this.readWorkspaceFile(documentId);
    return {
      document_id: documentId,
      top_cell: documentId === "demo_soc" ? "picorv32_demo" : documentId.split("/").pop()!,
      bounds_um: [0, 0, 200, 200],
      layers: [
        { name: "prBoundary", category: "boundary", gds_layer: 235, gds_datatype: 4, color_hex: "#A0AAB9" },
        { name: "diff", category: "device", gds_layer: 65, gds_datatype: 20, color_hex: "#7F76CB" },
        { name: "met1", category: "routing", gds_layer: 68, gds_datatype: 20, color_hex: "#4895EF" },
        { name: "met2", category: "routing", gds_layer: 69, gds_datatype: 20, color_hex: "#E6618E" },
        { name: "met3", category: "routing", gds_layer: 70, gds_datatype: 20, color_hex: "#52D69E" },
      ],
      overlay_markers: 0,
    };
  }

  async renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray> {
    const {
      width_px: w,
      height_px: h,
      world_bounds_um: [x0, y0, x1, y1],
    } = req;
    const buf = new Uint8ClampedArray(w * h * 4);
    const enabled = (id: number, type: number) =>
      !req.visible_layers.length || req.visible_layers.some(([l, d]) => l === id && d === type);
    const cells = enabled(65, 20),
      local = enabled(68, 20),
      vertical = enabled(69, 20),
      horizontal = enabled(70, 20),
      die = enabled(235, 4);
    const colors = [
      [11, 16, 32, 255],
      [52, 61, 82, 255],
      [61, 132, 215, 255],
      [201, 87, 163, 255],
      [70, 190, 154, 255],
      [127, 118, 203, 255],
    ];
    for (let y = 0; y < h; y++) {
      const v = y1 - (y * (y1 - y0)) / h;
      for (let x = 0; x < w; x++) {
        const u = x0 + (x * (x1 - x0)) / w;
        let color = 0;
        if (u >= 0 && v >= 0 && u <= 200 && v <= 200) {
          if (die) color = 1;
          if (
            cells &&
            u > 10 &&
            u < 190 &&
            v > 10 &&
            v < 190 &&
            (v < 110 ? u % 7 < 5 && v % 6 < 4 : v > 120 && Math.abs(u - 100) > 15)
          )
            color = 5;
          if (local && u % 7 < 5 && v % 6 < 1.5) color = 2;
          if (vertical && u % 10 < 1.2) color = 3;
          if (horizontal && v % 13 < 1.6) color = 4;
        }
        buf.set(colors[color], (y * w + x) * 4);
      }
    }
    return buf;
  }
}

export async function createClient(): Promise<OpenHighwayClient> {
  if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
    return new TauriTransport();
  }
  const http = new HttpTransport();
  try {
    await http.probeHardware();
    return http;
  } catch {
    return new MockTransport();
  }
}
