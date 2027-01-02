import { nativeFilters, type PickOptions } from "../filePick";
import { browserTitle, popup } from "../windows";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import type { WorkspaceClient } from "./workspace";
import type {
  MixedSignalCosimRequest, MixedSignalCosimResult, PadringGenerateRequest, PadringGenerateResponse,
  SlurmStatusRequest, SlurmClusterStatus, SlurmCancelRequest, SlurmCancelResponse, AutoTuneRequest, AutoTuneRecord,
  LayoutSignoffOverlays, LayoutInspectRequest, LayoutInspectResponse, CdcAuditRequest, CdcAuditResponse,
  SdcAuditRequest, SdcAuditResponse, TrrReportRequest, TrrReportResponse,
  DynamicPowerRequest, DynamicPowerResult, DynamicPowerCancelResponse,
  LecRequest, LecResult, RegressionRequest, RegressionRecord, TapeoutExportRequest, TapeoutExportResponse,
  AnalogVerifyRequest, AnalogVerifyResult, AnalogPexRequest, AnalogPexResult,
  PackageAnalogMacroRequest, PackageAnalogMacroResponse,
  FlowResumeOptions, PackageDigitalMacroRequest, PackageDigitalMacroResponse,
  AnalogOpReportRequest, AnalogOpReport, WaveformOverlayRequest, WaveformOverlayResponse,
  MonteCarloRequest, MonteCarloRecord, SchematicPreviewRequest, SchematicPreviewResponse,
  InspectMacroLefRequest, MacroLefInfo,
  FloorplanValidationRequest, FloorplanValidationResponse,
  GenerateSdcRequest, GenerateSdcResponse,
  DeepScanRequest, DeepScanResponse,
  ExternalViewerStatus,
  CreateProjectRequest, ExtractOdbDefRequest, ExtractOdbDefResponse, InspectTestbenchesRequest,
  InspectTestbenchesResponse, LogLine, NetlistSummary,
  DoctorReport, ExecutionTargetConfig, ExternalViewerKind, ExternalViewerLaunchOptions, OpenedProject, ProjectTemplateInfo,
  RecentProjectEntry, RunRecord, SaveProjectResponse, StageCheckpoint, WorkspaceEntry,
  WorkspaceFileContent, WriteFileResponse,
  AppEvent,
  BackendInfo,
  ConfigSchema,
  FlowGraph,
  GeneratedConfigBundle,
  HardwareProfile,
  LayoutInfo, LayoutStackInfo, Viewport3dRequest, Pick3dRequest, Pick3dResponse,
  ViaPillarRequest, ViaPillarResponse, SaveLayout3dPngResponse,
  PathSchematicsRequest, PathSchematicsResponse, ModuleSchematicRequest, ModuleSchematicResponse,
  RunDiffRequest, RunDiffResponse,
  ProjectManifest,
  ViewportRequest,
  WaveformArtifact, WaveformInfo, WaveformQueryRequest, WaveformQueryResponse,
  CancelLvsResponse, OpenDetachedWindowRequest, DetachedWindowInfo,
  CancelSimResponse, WaveformEdgeRequest, WaveformEdgeResponse, RtlLintRequest, RtlLintResponse, RunLvsRequest, LvsResult,
  RtlSimRequest, RtlSimResult, SweepRecord, SweepRequest,
  AnalyzeDiagnosticsRequest, AnalyzeDiagnosticsResponse,
  DesignReport, RtlScanRequest, RtlScanReport, ImportFilelistRequest, ImportFilelistResponse,
  FingerprintRequest, FingerprintResponse,
  ImportFilesRequest, ImportFilesResponse, PreflightRequest, PreflightResponse, CleanWorkResponse, RevealPathResponse,
} from "../contracts/protocol";

type EventHandler = (event: AppEvent) => void;
type ConnectionHandler = (connected: boolean) => void;

export interface OpenHighwayClient extends WorkspaceClient {
  mode: "tauri" | "http" | "mock";
  dialogDirectory?: string;
  getStartupWarning?(): Promise<string | null>;
  takeLaunchProject?(): Promise<string | null>;
  onLaunchProject?(notify: () => void): Promise<() => void>;
  pickImportPaths?(directory: boolean, options?: PickOptions): Promise<string[]>;
  pickProjectFile?(): Promise<string | null>;
  pickSaveProjectPath?(defaultPath?: string): Promise<string | null>;
  pickDirectory?(defaultPath?: string): Promise<string | null>;
  probeHardware(): Promise<HardwareProfile>;
  listBackends(): Promise<BackendInfo[]>;
  getConfigSchema(backendId: string): Promise<ConfigSchema>;
  previewConfig(project: ProjectManifest): Promise<GeneratedConfigBundle>;
  planFlow(project: ProjectManifest): Promise<FlowGraph>;
  runFlow(project: ProjectManifest, targetNodeId?: string, resume?: FlowResumeOptions): Promise<string>;
  cancelRun(runId: string): Promise<void | { cancelled?: boolean }>;
  // Returns cleanup immediately, even while the event stream is connecting.
  subscribeEvents(onEvent: EventHandler, onConnection?: ConnectionHandler): () => void;
  createProject(req: CreateProjectRequest): Promise<OpenedProject>;
  getRunLogs(projectId: string, runId: string): Promise<LogLine[]>;
  inspectTestbenches(req: InspectTestbenchesRequest): Promise<InspectTestbenchesResponse>;
  getNetlistSummary(projectId: string): Promise<NetlistSummary>;
  getPathSchematics(req: PathSchematicsRequest): Promise<PathSchematicsResponse>;
  /** Gates and nets of one module in the latest synthesized netlist. */
  getModuleSchematic(req: ModuleSchematicRequest): Promise<ModuleSchematicResponse>;
  diffRuns(req: RunDiffRequest): Promise<RunDiffResponse>;
  extractOdbDef(req: ExtractOdbDefRequest): Promise<ExtractOdbDefResponse>;
  runMixedSignalCosim(req: MixedSignalCosimRequest): Promise<MixedSignalCosimResult>;
  cancelMixedSignalCosim(projectId: string): Promise<CancelLvsResponse>;
  /** The latest saved result, or null if the project has none. */
  getMixedSignalCosim(projectId: string): Promise<MixedSignalCosimResult | null>;
  generatePadring(req: PadringGenerateRequest): Promise<PadringGenerateResponse>;
  getSlurmStatus(req: SlurmStatusRequest): Promise<SlurmClusterStatus>;
  cancelSlurmJob(req: SlurmCancelRequest): Promise<SlurmCancelResponse>;
  startAutoTune(req: AutoTuneRequest): Promise<AutoTuneRecord>;
  cancelAutoTune(tuneId: string): Promise<AutoTuneRecord>;
  listAutoTunes(projectId: string): Promise<AutoTuneRecord[]>;
  packageDigitalMacro(req: PackageDigitalMacroRequest): Promise<PackageDigitalMacroResponse>;
  runDynamicPower(req: DynamicPowerRequest): Promise<DynamicPowerResult>;
  getDynamicPower(projectId: string): Promise<DynamicPowerResult | null>;
  cancelDynamicPower(): Promise<DynamicPowerCancelResponse>;
  runFormalLec(req: LecRequest): Promise<LecResult>;
  cancelFormalLec(projectId: string): Promise<CancelLvsResponse>;
  startRtlRegression(req: RegressionRequest): Promise<RegressionRecord>;
  cancelRtlRegression(regId: string): Promise<RegressionRecord>;
  listRtlRegressions(projectId: string): Promise<RegressionRecord[]>;
  getLayoutOverlays(projectId: string): Promise<LayoutSignoffOverlays>;
  inspectLayoutPoint(req: LayoutInspectRequest): Promise<LayoutInspectResponse>;
  getCdcAudit(req: CdcAuditRequest): Promise<CdcAuditResponse | null>;
  runCdcAudit(req: CdcAuditRequest): Promise<CdcAuditResponse>;
  getSdcAudit(req: SdcAuditRequest): Promise<SdcAuditResponse | null>;
  runSdcAudit(req: SdcAuditRequest): Promise<SdcAuditResponse>;
  generateTrrReport(req: TrrReportRequest): Promise<TrrReportResponse>;
  exportTapeoutPackage(req: TapeoutExportRequest): Promise<TapeoutExportResponse>;
  /** The report archived with a run, or the latest one of the project. */
  getDesignReport(projectId: string, runId?: string): Promise<DesignReport>;
  inspectMacroLef(req: InspectMacroLefRequest): Promise<MacroLefInfo>;
  validateFloorplan(req: FloorplanValidationRequest): Promise<FloorplanValidationResponse>;
  generateStarterSdc(req: GenerateSdcRequest): Promise<GenerateSdcResponse>;
  deepScanRtl(req: DeepScanRequest): Promise<DeepScanResponse>;
  checkExternalViewers(): Promise<ExternalViewerStatus[]>;
  scanRtlProject(req: RtlScanRequest): Promise<RtlScanReport>;
  importFilelist(req: ImportFilelistRequest): Promise<ImportFilelistResponse>;
  importFilesToWorkspace(req: ImportFilesRequest): Promise<ImportFilesResponse>;
  fingerprintProject(req: FingerprintRequest): Promise<FingerprintResponse>;
  preflightProject(req: PreflightRequest): Promise<PreflightResponse>;
  cleanProjectWork(projectId: string, keepHistory?: boolean): Promise<CleanWorkResponse>;
  revealInFileManager(path: string): Promise<RevealPathResponse>;
  runAnalogVerify(req: AnalogVerifyRequest): Promise<AnalogVerifyResult>;
  cancelAnalogVerify(projectId: string): Promise<CancelLvsResponse>;
  /** The latest saved result, or null if the project has none. */
  getAnalogVerify(projectId: string): Promise<AnalogVerifyResult | null>;
  getAnalogPex(projectId: string): Promise<AnalogPexResult | null>;
  extractAnalogPex(req: AnalogPexRequest): Promise<AnalogPexResult>;
  cancelAnalogPex(projectId: string): Promise<CancelLvsResponse>;
  packageAnalogMacro(req: PackageAnalogMacroRequest): Promise<PackageAnalogMacroResponse>;
  getAnalogOpReport(req: AnalogOpReportRequest): Promise<AnalogOpReport>;
  queryWaveformOverlay(req: WaveformOverlayRequest): Promise<WaveformOverlayResponse>;
  startMonteCarlo(req: MonteCarloRequest): Promise<MonteCarloRecord>;
  cancelMonteCarlo(mcId: string): Promise<MonteCarloRecord>;
  listMonteCarloRuns(projectId: string): Promise<MonteCarloRecord[]>;
  renderSchematicPreview(req: SchematicPreviewRequest): Promise<SchematicPreviewResponse>;
  listWaveforms(projectId: string): Promise<WaveformArtifact[]>;
  describeWaveform(documentId: string): Promise<WaveformInfo>;
  queryWaveform(req: WaveformQueryRequest): Promise<WaveformQueryResponse>;
  cancelPostLvs(projectId: string): Promise<CancelLvsResponse>;
  openDetachedWindow(req: OpenDetachedWindowRequest): Promise<DetachedWindowInfo>;
  setWindowTitle(title: string): Promise<void>;
  closeDetachedWindow(label: string): Promise<void>;
  cancelRtlSim(projectId: string): Promise<CancelSimResponse>;
  findWaveformEdge(req: WaveformEdgeRequest): Promise<WaveformEdgeResponse>;
  lintRtlProject(req: RtlLintRequest): Promise<RtlLintResponse>;
  getPostLvs(projectId: string): Promise<LvsResult | null>;
  runPostLvs(req: RunLvsRequest): Promise<LvsResult>;
  runRtlSim(req: RtlSimRequest): Promise<RtlSimResult>;
  runSweep(req: SweepRequest): Promise<{ sweep_id: string }>;
  cancelSweep(sweepId: string): Promise<{ cancelled: boolean }>;
  listSweeps(projectId: string): Promise<SweepRecord[]>;
  analyzeDiagnostics(req: AnalyzeDiagnosticsRequest): Promise<AnalyzeDiagnosticsResponse>;
  getLayoutStack(documentId: string): Promise<LayoutStackInfo>;
  renderLayout3dFrame(req: Viewport3dRequest): Promise<Uint8ClampedArray>;
  pickLayout3d(req: Pick3dRequest): Promise<Pick3dResponse>;
  analyzeViaPillars(req: ViaPillarRequest): Promise<ViaPillarResponse>;
  exportLayout3dPng(req: Viewport3dRequest, suggestedName: string): Promise<{ saved: boolean; path?: string; bytes?: number }>;
  describeLayout(documentId: string): Promise<LayoutInfo>;
  renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray>;
}

class TauriTransport implements OpenHighwayClient {
  mode = "tauri" as const;
  dialogDirectory?: string;

  getStartupWarning() {
    // Earlier desktop builds do not register this command.
    return invoke<string | null>("get_startup_warning").catch(() => null);
  }
  takeLaunchProject() {
    return invoke<string | null>("take_launch_project");
  }
  onLaunchProject(notify: () => void) {
    return listen("launch-project", notify);
  }
  async pickImportPaths(directory: boolean, options?: PickOptions) {
    const selected = await openDialog({
      defaultPath: this.dialogDirectory,
      title: options?.title ?? (directory ? "Import Folder" : "Import Files"),
      directory,
      multiple: options?.multiple ?? true,
      filters: options?.filters && nativeFilters(options.filters),
    });
    return typeof selected === "string" ? [selected] : selected ?? [];
  }
  async pickProjectFile() {
    const selected = await openDialog({
      defaultPath: this.dialogDirectory,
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
      defaultPath: defaultPath || this.dialogDirectory,
      filters: [{ name: "OpenHIGHWAY Project", extensions: ["ohw"] }],
    });
  }
  async pickDirectory(defaultPath?: string) {
    const selected = await openDialog({
      defaultPath: defaultPath || this.dialogDirectory,
      title: "Select Destination Directory",
      multiple: false,
      directory: true,
    });
    return typeof selected === "string" ? selected : null;
  }

  openProject(path: string) {
    return invoke<OpenedProject>("open_project", { path });
  }
  saveProject(path: string, project: ProjectManifest, expectedFileHash?: string | null) {
    return invoke<SaveProjectResponse>("save_project", { path, project, expectedFileHash });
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
  openExternalViewer(viewer: ExternalViewerKind, artifactPath: string, options?: ExternalViewerLaunchOptions) {
    return invoke<{ launched: boolean; command: string }>("open_external_viewer", {
      viewer, artifactPath,
      ...(options && { pdk: options.pdk, cellName: options.cell_name, line: options.line }),
    });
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
  runFlow(project: ProjectManifest, targetNodeId?: string, resume?: FlowResumeOptions) {
    return invoke<string>("run_flow", {
      project, targetNodeId,
      ...(resume && { fromNodeId: resume.from_node_id, ecoTcl: resume.eco_tcl, ecoSdcPath: resume.eco_sdc_path }),
    });
  }
  cancelRun(runId: string) {
    return invoke<void | { cancelled?: boolean }>("cancel_run", { runId });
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
  createProject(req: CreateProjectRequest) {
    return invoke<OpenedProject>("create_project", { req });
  }
  getRunLogs(projectId: string, runId: string) {
    return invoke<LogLine[]>("get_run_logs", { projectId, runId });
  }
  inspectTestbenches(req: InspectTestbenchesRequest) {
    return invoke<InspectTestbenchesResponse>("inspect_testbenches", { req });
  }
  getNetlistSummary(projectId: string) {
    return invoke<NetlistSummary>("get_netlist_summary", { projectId });
  }
  getPathSchematics(req: PathSchematicsRequest) {
    return invoke<PathSchematicsResponse>("get_path_schematics", { req });
  }
  getModuleSchematic(req: ModuleSchematicRequest) {
    return invoke<ModuleSchematicResponse>("get_module_schematic", { req });
  }
  diffRuns(req: RunDiffRequest) {
    return invoke<RunDiffResponse>("diff_runs", { req });
  }
  extractOdbDef(req: ExtractOdbDefRequest) {
    return invoke<ExtractOdbDefResponse>("extract_odb_def", { req });
  }
  runMixedSignalCosim(req: MixedSignalCosimRequest) {
    return invoke<MixedSignalCosimResult>("run_mixed_signal_cosim", { req });
  }
  getMixedSignalCosim(projectId: string) {
    return invoke<MixedSignalCosimResult | null>("get_mixed_signal_cosim", { projectId });
  }
  cancelMixedSignalCosim(projectId: string) {
    return invoke<CancelLvsResponse>("cancel_mixed_signal_cosim", { project_id: projectId });
  }
  generatePadring(req: PadringGenerateRequest) {
    return invoke<PadringGenerateResponse>("generate_padring", { req });
  }
  getSlurmStatus(req: SlurmStatusRequest) {
    return invoke<SlurmClusterStatus>("get_slurm_status", { req });
  }
  cancelSlurmJob(req: SlurmCancelRequest) {
    return invoke<SlurmCancelResponse>("cancel_slurm_job", { req });
  }
  startAutoTune(req: AutoTuneRequest) {
    return invoke<AutoTuneRecord>("start_auto_tune", { req });
  }
  cancelAutoTune(tuneId: string) {
    return invoke<AutoTuneRecord>("cancel_auto_tune", { tune_id: tuneId });
  }
  listAutoTunes(projectId: string) {
    return invoke<AutoTuneRecord[]>("list_auto_tunes", { project_id: projectId });
  }
  packageDigitalMacro(req: PackageDigitalMacroRequest) {
    return invoke<PackageDigitalMacroResponse>("package_digital_macro", { req });
  }
  runDynamicPower(req: DynamicPowerRequest) {
    return invoke<DynamicPowerResult>("run_dynamic_power", { req });
  }
  getDynamicPower(projectId: string) {
    return invoke<DynamicPowerResult | null>("get_dynamic_power", { project_id: projectId });
  }
  cancelDynamicPower() {
    return invoke<DynamicPowerCancelResponse>("cancel_dynamic_power");
  }
  runFormalLec(req: LecRequest) {
    return invoke<LecResult>("run_formal_lec", { req });
  }
  cancelFormalLec(projectId: string) {
    return invoke<CancelLvsResponse>("cancel_formal_lec", { project_id: projectId });
  }
  startRtlRegression(req: RegressionRequest) {
    return invoke<RegressionRecord>("start_rtl_regression", { req });
  }
  cancelRtlRegression(regId: string) {
    return invoke<RegressionRecord>("cancel_rtl_regression", { reg_id: regId });
  }
  listRtlRegressions(projectId: string) {
    return invoke<RegressionRecord[]>("list_rtl_regressions", { project_id: projectId });
  }
  getLayoutOverlays(projectId: string) {
    return invoke<LayoutSignoffOverlays>("get_layout_overlays", { project_id: projectId });
  }
  inspectLayoutPoint(req: LayoutInspectRequest) {
    return invoke<LayoutInspectResponse>("inspect_layout_point", { req });
  }
  getCdcAudit(req: CdcAuditRequest) {
    return invoke<CdcAuditResponse | null>("get_cdc_audit", { req });
  }
  runCdcAudit(req: CdcAuditRequest) {
    return invoke<CdcAuditResponse>("run_cdc_audit", { req });
  }
  getSdcAudit(req: SdcAuditRequest) {
    return invoke<SdcAuditResponse | null>("get_sdc_audit", { req });
  }
  runSdcAudit(req: SdcAuditRequest) {
    return invoke<SdcAuditResponse>("run_sdc_audit", { req });
  }
  generateTrrReport(req: TrrReportRequest) {
    return invoke<TrrReportResponse>("generate_trr_report", { req });
  }
  exportTapeoutPackage(req: TapeoutExportRequest) {
    return invoke<TapeoutExportResponse>("export_tapeout_package", { req });
  }
  getDesignReport(projectId: string, runId?: string) {
    return invoke<DesignReport>("get_design_report", runId ? { projectId, runId } : { projectId });
  }
  inspectMacroLef(req: InspectMacroLefRequest) {
    return invoke<MacroLefInfo>("inspect_macro_lef", { req });
  }
  validateFloorplan(req: FloorplanValidationRequest) {
    return invoke<FloorplanValidationResponse>("validate_floorplan", { req });
  }
  generateStarterSdc(req: GenerateSdcRequest) {
    return invoke<GenerateSdcResponse>("generate_starter_sdc", { req });
  }
  deepScanRtl(req: DeepScanRequest) {
    return invoke<DeepScanResponse>("deep_scan_rtl", { req });
  }
  checkExternalViewers() {
    return invoke<ExternalViewerStatus[]>("check_external_viewers");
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
  fingerprintProject(req: FingerprintRequest) {
    return invoke<FingerprintResponse>("fingerprint_project", { req });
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
  runAnalogVerify(req: AnalogVerifyRequest) {
    return invoke<AnalogVerifyResult>("run_analog_verify", { req });
  }
  getAnalogVerify(projectId: string) {
    return invoke<AnalogVerifyResult | null>("get_analog_verify", { projectId });
  }
  cancelAnalogVerify(projectId: string) {
    return invoke<CancelLvsResponse>("cancel_analog_verify", { project_id: projectId });
  }
  getAnalogPex(projectId: string) {
    return invoke<AnalogPexResult | null>("get_analog_pex", { projectId });
  }
  extractAnalogPex(req: AnalogPexRequest) {
    return invoke<AnalogPexResult>("extract_analog_pex", { req });
  }
  cancelAnalogPex(projectId: string) {
    return invoke<CancelLvsResponse>("cancel_analog_pex", { project_id: projectId });
  }
  packageAnalogMacro(req: PackageAnalogMacroRequest) {
    return invoke<PackageAnalogMacroResponse>("package_analog_macro", { req });
  }
  getAnalogOpReport(req: AnalogOpReportRequest) {
    return invoke<AnalogOpReport>("get_analog_op_report", { req });
  }
  queryWaveformOverlay(req: WaveformOverlayRequest) {
    return invoke<WaveformOverlayResponse>("query_waveform_overlay", { req });
  }
  startMonteCarlo(req: MonteCarloRequest) {
    return invoke<MonteCarloRecord>("start_monte_carlo", { req });
  }
  cancelMonteCarlo(mcId: string) {
    return invoke<MonteCarloRecord>("cancel_monte_carlo", { mc_id: mcId });
  }
  listMonteCarloRuns(projectId: string) {
    return invoke<MonteCarloRecord[]>("list_monte_carlo_runs", { project_id: projectId });
  }
  renderSchematicPreview(req: SchematicPreviewRequest) {
    return invoke<SchematicPreviewResponse>("render_schematic_preview", { req });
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
  cancelPostLvs(projectId: string) {
    return invoke<CancelLvsResponse>("cancel_post_lvs", { projectId });
  }
  openDetachedWindow(req: OpenDetachedWindowRequest) {
    return invoke<DetachedWindowInfo>("open_detached_window", { req });
  }
  setWindowTitle(title: string) {
    return invoke<void>("set_window_title", { title });
  }
  async closeDetachedWindow(label: string) {
    if (!await invoke<boolean>("close_detached_window", { label })) throw new Error("Could not close panel.");
  }
  cancelRtlSim(projectId: string) {
    return invoke<CancelSimResponse>("cancel_rtl_sim", { projectId });
  }
  findWaveformEdge(req: WaveformEdgeRequest) {
    return invoke<WaveformEdgeResponse>("find_waveform_edge", { req });
  }
  lintRtlProject(req: RtlLintRequest) {
    return invoke<RtlLintResponse>("lint_rtl_project", { req });
  }
  getPostLvs(projectId: string) {
    return invoke<LvsResult | null>("get_post_lvs", { projectId });
  }
  runPostLvs(req: RunLvsRequest) {
    return invoke<LvsResult>("run_post_lvs", { req });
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
  getLayoutStack(documentId: string) {
    return invoke<LayoutStackInfo>("get_layout_stack", { documentId });
  }
  async renderLayout3dFrame(req: Viewport3dRequest) {
    return new Uint8ClampedArray(await invoke<ArrayBuffer>("render_layout_3d_frame", { req }));
  }
  pickLayout3d(req: Pick3dRequest) {
    return invoke<Pick3dResponse>("pick_layout_3d", { req });
  }
  analyzeViaPillars(req: ViaPillarRequest) {
    return invoke<ViaPillarResponse>("analyze_via_pillars", { req });
  }
  async exportLayout3dPng(viewport: Viewport3dRequest, suggestedName: string) {
    const output_path = await saveDialog({
      defaultPath: suggestedName, filters: [{ name: "PNG Image", extensions: ["png"] }],
    });
    if (!output_path) return { saved: false };
    const result = await invoke<SaveLayout3dPngResponse>("save_layout_3d_png", { req: { viewport, output_path } });
    return { saved: true, path: result.output_path, bytes: result.bytes_written };
  }
  describeLayout(documentId: string) {
    return invoke<LayoutInfo>("describe_layout", { documentId });
  }
  async renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray> {
    const buf = await invoke<ArrayBuffer>("render_layout_frame", { req });
    return new Uint8ClampedArray(buf);
  }
}

export class HttpError extends Error {
  constructor(readonly status: number, message: string) { super(message); }
}

/** The request never got an answer from OpenHIGHWAY itself. */
export class ConnectionError extends Error {
  constructor() { super("The OpenHIGHWAY server is not responding. Check that it is running, then try again."); }
}

/** Explain a failed save. Edits always stay in the window that could not save them. */
export function saveFailure(e: unknown) {
  return e instanceof ConnectionError
    ? "Not saved. The server is disconnected. Your changes are still open in this window. Save again after it reconnects."
    : e instanceof Error ? e.message : String(e);
}

/** The project file is not the version that this window last read or wrote. HTTP and Tauri share the token. */
export function projectConflict(e: unknown) {
  return (e instanceof Error ? e.message : String(e)).includes("PROJECT_CONFLICT:");
}

export class HttpTransport implements OpenHighwayClient {
  mode = "http" as const;
  async getStartupWarning() { return null; }

  constructor(private readonly baseUrl = "") {}

  private async request(path: string, method: string, body?: unknown) {
    let res: Response;
    // fetch() rejects with a browser-specific TypeError when nothing answers.
    try { res = await fetch(this.baseUrl + path, {
      method,
      headers: body === undefined ? {} : { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    }); } catch { throw new ConnectionError(); }
    if (!res.ok) {
      const detail = await res.json().catch(() => null);
      // The server always explains its own errors. An empty 5xx is a proxy without a server behind it.
      if (res.status >= 500 && !detail) throw new ConnectionError();
      if (res.status === 404 && !detail)
        throw new HttpError(res.status, `HTTP 404 on ${path.split("?")[0]}. Check server version and workspace path.`);
      throw new HttpError(res.status, detail?.error ?? detail?.message ?? `HTTP ${res.status} on ${path}`);
    }
    return res;
  }

  private async json<T>(path: string, method = "GET", body?: unknown): Promise<T> {
    return (await this.request(path, method, body)).json();
  }

  openProject(path: string) {
    return this.json<OpenedProject>("/api/project/open", "POST", { path });
  }
  saveProject(path: string, project: ProjectManifest, expectedFileHash?: string | null) {
    return this.json<SaveProjectResponse>("/api/project/save", "POST", { path, project, expected_file_hash: expectedFileHash });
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
  openExternalViewer(viewer: ExternalViewerKind, artifactPath: string, options?: ExternalViewerLaunchOptions) {
    return this.json<{ launched: boolean; command: string }>("/api/viewer/open", "POST", {
      viewer, artifact_path: artifactPath, ...options,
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
  async runFlow(project: ProjectManifest, targetNodeId?: string, resume?: FlowResumeOptions) {
    const { run_id } = await this.json<{ run_id: string }>("/api/flow/run", "POST", {
      project,
      target_node_id: targetNodeId,
      ...resume,
    });
    return run_id;
  }
  async cancelRun(runId: string) {
    return this.json<{ cancelled?: boolean }>("/api/flow/cancel", "POST", { run_id: runId });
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
  createProject(req: CreateProjectRequest) {
    return this.json<OpenedProject>("/api/project/create", "POST", req);
  }
  getRunLogs(projectId: string, runId: string) {
    return this.json<LogLine[]>(`/api/runs/${encodeURIComponent(projectId)}/${encodeURIComponent(runId)}/logs`);
  }
  inspectTestbenches(req: InspectTestbenchesRequest) {
    return this.json<InspectTestbenchesResponse>("/api/sim/inspect", "POST", req);
  }
  getNetlistSummary(projectId: string) {
    return this.json<NetlistSummary>(`/api/project/${encodeURIComponent(projectId)}/netlist`);
  }
  getPathSchematics(req: PathSchematicsRequest) {
    return this.json<PathSchematicsResponse>("/api/reports/path-schematics", "POST", req);
  }
  getModuleSchematic(req: ModuleSchematicRequest) {
    return this.json<ModuleSchematicResponse>("/api/reports/module-schematic", "POST", req);
  }
  diffRuns(req: RunDiffRequest) {
    return this.json<RunDiffResponse>("/api/runs/diff", "POST", req);
  }
  extractOdbDef(req: ExtractOdbDefRequest) {
    return this.json<ExtractOdbDefResponse>("/api/viz/extract-odb", "POST", req);
  }
  runMixedSignalCosim(req: MixedSignalCosimRequest) {
    return this.json<MixedSignalCosimResult>("/api/ams/cosim", "POST", req);
  }
  getMixedSignalCosim(projectId: string) {
    return this.json<MixedSignalCosimResult | null>("/api/ams/cosim/" + encodeURIComponent(projectId));
  }
  cancelMixedSignalCosim(projectId: string) {
    return this.json<CancelLvsResponse>("/api/ams/cosim/cancel", "POST", { project_id: projectId });
  }
  generatePadring(req: PadringGenerateRequest) {
    return this.json<PadringGenerateResponse>("/api/floorplan/generate-padring", "POST", req);
  }
  getSlurmStatus(req: SlurmStatusRequest) {
    return this.json<SlurmClusterStatus>("/api/hpc/slurm/status", "POST", req);
  }
  cancelSlurmJob(req: SlurmCancelRequest) {
    return this.json<SlurmCancelResponse>("/api/hpc/slurm/cancel", "POST", req);
  }
  startAutoTune(req: AutoTuneRequest) {
    return this.json<AutoTuneRecord>("/api/autotune/start", "POST", req);
  }
  cancelAutoTune(tuneId: string) {
    return this.json<AutoTuneRecord>(`/api/autotune/${encodeURIComponent(tuneId)}/cancel`, "POST");
  }
  listAutoTunes(projectId: string) {
    return this.json<AutoTuneRecord[]>(`/api/autotune?project_id=${encodeURIComponent(projectId)}`);
  }
  packageDigitalMacro(req: PackageDigitalMacroRequest) {
    return this.json<PackageDigitalMacroResponse>("/api/digital/package-macro", "POST", req);
  }
  runDynamicPower(req: DynamicPowerRequest) {
    return this.json<DynamicPowerResult>("/api/digital/dynamic-power", "POST", req);
  }
  getDynamicPower(projectId: string) {
    return this.json<DynamicPowerResult | null>("/api/digital/dynamic-power/" + encodeURIComponent(projectId));
  }
  cancelDynamicPower() {
    return this.json<DynamicPowerCancelResponse>("/api/digital/dynamic-power/cancel", "POST");
  }
  runFormalLec(req: LecRequest) {
    return this.json<LecResult>("/api/digital/lec", "POST", req);
  }
  cancelFormalLec(projectId: string) {
    return this.json<CancelLvsResponse>("/api/digital/lec/cancel", "POST", { project_id: projectId });
  }
  startRtlRegression(req: RegressionRequest) {
    return this.json<RegressionRecord>("/api/rtl/regression/start", "POST", req);
  }
  cancelRtlRegression(regId: string) {
    return this.json<RegressionRecord>(`/api/rtl/regression/${encodeURIComponent(regId)}/cancel`, "POST");
  }
  listRtlRegressions(projectId: string) {
    return this.json<RegressionRecord[]>(`/api/rtl/regression?project_id=${encodeURIComponent(projectId)}`);
  }
  getLayoutOverlays(projectId: string) {
    return this.json<LayoutSignoffOverlays>("/api/viz/overlays/" + encodeURIComponent(projectId));
  }
  inspectLayoutPoint(req: LayoutInspectRequest) {
    return this.json<LayoutInspectResponse>("/api/viz/inspect-point", "POST", req);
  }
  getCdcAudit(req: CdcAuditRequest) {
    return this.json<CdcAuditResponse | null>("/api/rtl/cdc-audit/latest", "POST", req);
  }
  runCdcAudit(req: CdcAuditRequest) {
    return this.json<CdcAuditResponse>("/api/rtl/cdc-audit", "POST", req);
  }
  getSdcAudit(req: SdcAuditRequest) {
    return this.json<SdcAuditResponse | null>("/api/digital/sdc-audit/latest", "POST", req);
  }
  runSdcAudit(req: SdcAuditRequest) {
    return this.json<SdcAuditResponse>("/api/digital/sdc-audit", "POST", req);
  }
  generateTrrReport(req: TrrReportRequest) {
    return this.json<TrrReportResponse>("/api/digital/trr-report", "POST", req);
  }
  exportTapeoutPackage(req: TapeoutExportRequest) {
    return this.json<TapeoutExportResponse>("/api/digital/tapeout-export", "POST", req);
  }
  getDesignReport(projectId: string, runId?: string) {
    return this.json<DesignReport>("/api/project/" + encodeURIComponent(projectId) + "/report" +
      (runId ? "?run_id=" + encodeURIComponent(runId) : ""));
  }
  inspectMacroLef(req: InspectMacroLefRequest) {
    return this.json<MacroLefInfo>("/api/floorplan/inspect-lef", "POST", req);
  }
  validateFloorplan(req: FloorplanValidationRequest) {
    return this.json<FloorplanValidationResponse>("/api/floorplan/validate", "POST", req);
  }
  generateStarterSdc(req: GenerateSdcRequest) {
    return this.json<GenerateSdcResponse>("/api/rtl/generate-sdc", "POST", req);
  }
  deepScanRtl(req: DeepScanRequest) {
    return this.json<DeepScanResponse>("/api/rtl/deep-scan", "POST", req);
  }
  checkExternalViewers() {
    return this.json<ExternalViewerStatus[]>("/api/viewers/status");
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
  fingerprintProject(req: FingerprintRequest) {
    return this.json<FingerprintResponse>("/api/project/fingerprint", "POST", req);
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
  runAnalogVerify(req: AnalogVerifyRequest) {
    return this.json<AnalogVerifyResult>("/api/analog/verify", "POST", req);
  }
  getAnalogVerify(projectId: string) {
    return this.json<AnalogVerifyResult | null>("/api/analog/verify/" + encodeURIComponent(projectId));
  }
  cancelAnalogVerify(projectId: string) {
    return this.json<CancelLvsResponse>("/api/analog/verify/cancel", "POST", { project_id: projectId });
  }
  getAnalogPex(projectId: string) {
    return this.json<AnalogPexResult | null>("/api/analog/pex/" + encodeURIComponent(projectId));
  }
  extractAnalogPex(req: AnalogPexRequest) {
    return this.json<AnalogPexResult>("/api/analog/pex", "POST", req);
  }
  cancelAnalogPex(projectId: string) {
    return this.json<CancelLvsResponse>("/api/analog/pex/cancel", "POST", { project_id: projectId });
  }
  packageAnalogMacro(req: PackageAnalogMacroRequest) {
    return this.json<PackageAnalogMacroResponse>("/api/analog/package-macro", "POST", req);
  }
  getAnalogOpReport(req: AnalogOpReportRequest) {
    return this.json<AnalogOpReport>("/api/analog/op-report", "POST", req);
  }
  queryWaveformOverlay(req: WaveformOverlayRequest) {
    return this.json<WaveformOverlayResponse>("/api/waveforms/overlay", "POST", req);
  }
  startMonteCarlo(req: MonteCarloRequest) {
    return this.json<MonteCarloRecord>("/api/analog/monte-carlo/start", "POST", req);
  }
  cancelMonteCarlo(mcId: string) {
    return this.json<MonteCarloRecord>(`/api/analog/monte-carlo/${encodeURIComponent(mcId)}/cancel`, "POST");
  }
  listMonteCarloRuns(projectId: string) {
    return this.json<MonteCarloRecord[]>(`/api/analog/monte-carlo?project_id=${encodeURIComponent(projectId)}`);
  }
  renderSchematicPreview(req: SchematicPreviewRequest) {
    return this.json<SchematicPreviewResponse>("/api/analog/schematic-preview", "POST", req);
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
  cancelPostLvs(projectId: string) {
    return this.json<CancelLvsResponse>("/api/signoff/lvs/cancel/" + encodeURIComponent(projectId), "POST");
  }
  openDetachedWindow(req: OpenDetachedWindowRequest) { return popup(req, "http"); }
  setWindowTitle = browserTitle;
  async closeDetachedWindow() { window.close(); }
  cancelRtlSim(projectId: string) {
    return this.json<CancelSimResponse>("/api/sim/cancel/" + encodeURIComponent(projectId), "POST");
  }
  findWaveformEdge(req: WaveformEdgeRequest) {
    return this.json<WaveformEdgeResponse>("/api/waves/edge", "POST", req);
  }
  lintRtlProject(req: RtlLintRequest) {
    return this.json<RtlLintResponse>("/api/rtl/lint", "POST", req);
  }
  getPostLvs(projectId: string) {
    return this.json<LvsResult | null>("/api/signoff/lvs/" + encodeURIComponent(projectId));
  }
  runPostLvs(req: RunLvsRequest) {
    return this.json<LvsResult>("/api/signoff/lvs", "POST", req);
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
  getLayoutStack(documentId: string) {
    return this.json<LayoutStackInfo>("/api/viz/stack?id=" + encodeURIComponent(documentId));
  }
  async renderLayout3dFrame(req: Viewport3dRequest) {
    const res = await this.request("/api/viz/render3d", "POST", req);
    return new Uint8ClampedArray(await res.arrayBuffer());
  }
  pickLayout3d(req: Pick3dRequest) {
    return this.json<Pick3dResponse>("/api/viz/pick3d", "POST", req);
  }
  analyzeViaPillars(req: ViaPillarRequest) {
    return this.json<ViaPillarResponse>("/api/viz/via-pillars", "POST", req);
  }
  async exportLayout3dPng(req: Viewport3dRequest, suggestedName: string) {
    const res = await this.request("/api/viz/render3d/png", "POST", req);
    const blob = await res.blob();
    const link = document.createElement("a");
    link.href = URL.createObjectURL(blob);
    link.download = suggestedName;
    try { link.click(); }
    finally { setTimeout(() => URL.revokeObjectURL(link.href), 1000); }
    return { saved: true, bytes: blob.size };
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

async function offlineClient() {
  const { MockTransport } = await import("./mockClient");
  return new MockTransport();
}

export async function createClient(): Promise<OpenHighwayClient> {
  if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
    return new TauriTransport();
  }
  const mode = new URLSearchParams(globalThis.location?.search).get("mode");
  if (mode === "mock") return offlineClient();
  const http = new HttpTransport();
  // A failed live server connection must never open sample projects in production.
  if (mode === "http" || (import.meta.env.PROD && !import.meta.env.SSR)) return http;
  try {
    await http.probeHardware();
    return http;
  } catch {
    return offlineClient();
  }
}
