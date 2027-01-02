/**
 * 1-to-1 TypeScript mirror of `crates/openhighway-core/src/{flow,schema,project,metrics,protocol}.rs`.
 *
 * CONTRACT RULE (Claude <-> GPT):
 * Never modify field names or enum tags here without updating `openhighway-core` in lockstep.
 */

export type DesignDomain = "digital" | "analog" | "mixed_signal";

export type NodeStatus =
  | "pending"
  | "queued"
  | "running"
  | "succeeded"
  | "succeeded_with_warnings"
  | "failed"
  | "skipped"
  | "cancelled";

export type ComputeDeviceClass =
  | "discrete_gpu"
  | "integrated_gpu"
  | "cpu_fallback";

export interface HardwareProfile {
  device_class: ComputeDeviceClass;
  adapter_name: string;
  graphics_backend: string;
  unified_memory: boolean;
  cpu_logical_cores: number;
  system_memory_mib: number;
  recommended_tile_cache_mib: number;
}

export interface BackendInfo {
  id: string;
  display_name: string;
  description: string;
  supported_domains: DesignDomain[];
  supported_pdks: string[];
}

export interface EnumOption {
  value: string;
  label: string;
}

export type ConfigFieldType =
  | { type: "string" }
  | { type: "integer"; min?: number | null; max?: number | null }
  | { type: "float"; min?: number | null; max?: number | null; step?: number | null }
  | { type: "boolean" }
  | { type: "enum"; options: EnumOption[] }
  | { type: "file_path"; extensions: string[] }
  | { type: "file_list"; extensions: string[] }
  | { type: "key_value_map" };

export interface ConfigField {
  key: string;
  label: string;
  description: string;
  field_type: ConfigFieldType;
  required: boolean;
  default_value: unknown;
  unit?: string | null;
  advanced: boolean;
}

export interface ConfigSection {
  id: string;
  title: string;
  description?: string | null;
  fields: ConfigField[];
}

export interface ConfigSchema {
  backend_id: string;
  version: string;
  sections: ConfigSection[];
}

export type ExecutionTargetConfig =
  | { kind: "local"; tool_root?: string | null }
  | { kind: "docker"; image: string; mounts: string[] }
  | {
      kind: "ssh_remote";
      host: string;
      port: number;
      user: string;
      remote_workdir: string;
      apptainer_image?: string | null;
      slurm_partition?: string | null;
    };

export interface MacroReference {
  name: string;
  lef_path: string;
  gds_path: string;
  lib_path?: string | null;
  origin_um?: [number, number] | null;
  orientation?: string | null;
  power?: MacroPowerConfig | null;
  kind?: MacroKind | null;
}

export interface ProjectManifest {
  id: string;
  name: string;
  domain: DesignDomain;
  pdk: string;
  backend_id: string;
  top_module: string;
  source_files: string[];
  sim_files?: string[];
  sim_profiles?: SimProfile[];
  target: ExecutionTargetConfig;
  config: Record<string, unknown>;
  backend_configs?: Record<string, Record<string, unknown>>;
  macros: MacroReference[];
  floorplan?: FloorplanPlan | null;
  analog_setup?: AnalogSetupConfig | null;
  cosim_setup?: MixedSignalCosimSetup | null;
  created_at: string;
  updated_at: string;
}

export interface GeneratedConfigBundle {
  files: Record<string, string>;
}

export interface ArtifactRef {
  id: string;
  kind: string;
  relative_path: string;
  size_bytes?: number | null;
  sha256?: string | null;
}

export interface FlowNode {
  id: string;
  label: string;
  kind: string | { custom: string };
  domain: DesignDomain;
  group: string;
  depends_on: string[];
  inputs: string[];
  outputs: string[];
  backend_params: Record<string, unknown>;
  status: NodeStatus;
  started_at?: string | null;
  finished_at?: string | null;
  produced_artifacts: ArtifactRef[];
}

export interface FlowGraph {
  id: string;
  backend_id: string;
  nodes: FlowNode[];
}

export interface DigitalMetrics {
  die_area_um2?: number | null;
  core_area_um2?: number | null;
  synth_area_um2?: number | null;
  utilization_pct?: number | null;
  instance_count?: number | null;
  sequential_count?: number | null;
  total_wirelength_um?: number | null;
  wns_ns?: number | null;
  tns_ns?: number | null;
  hold_wns_ns?: number | null;
  fmax_mhz?: number | null;
  total_power_mw?: number | null;
  drc_violations?: number | null;
  lvs_errors?: number | null;
  antenna_violations?: number | null;
}

export interface AnalogCornerMetrics {
  corner_name: string;
  process: string;
  voltage_v: number;
  temperature_c: number;
  dc_gain_db?: number | null;
  ugbw_hz?: number | null;
  phase_margin_deg?: number | null;
  gain_margin_db?: number | null;
  power_mw?: number | null;
  integrated_noise_uvrms?: number | null;
  non_sat_mosfets?: number | null;
  passed: boolean;
  custom_specs: Record<string, number>;
  failed_specs?: string[];
  warnings?: string[];
}

export interface RunMetrics {
  digital?: DigitalMetrics | null;
  analog_corners: AnalogCornerMetrics[];
  extra: Record<string, unknown>;
}

export interface RunRecord {
  run_id: string;
  label: string;
  project_id: string;
  backend_id: string;
  pdk: string;
  started_at: string;
  finished_at?: string | null;
  duration_secs?: number | null;
  succeeded: boolean;
  metrics: RunMetrics;
  config_snapshot?: Record<string, unknown> | null;
  sources_fingerprint?: string | null;
  target_node_id?: string | null;
  layout_snapshot_path?: string | null;
  report_snapshot_path?: string | null;
  sim_view?: AnalogSimView | null;
  floorplan_snapshot?: FloorplanPlan | null;
}

// crates/openhighway-viz-core/src/document.rs
export interface LayoutInfo {
  document_id: string;
  top_cell: string;
  bounds_um: [number, number, number, number];
  layers: LayerInfo[];
  overlay_markers: number;
  format?: string | null;
  cell_count?: number | null;
  instance_count?: number | null;
}

export interface LayerInfo {
  gds_layer: number;
  gds_datatype: number;
  color_hex: string;
  name?: string | null;
  category?: string | null;
}

export interface ViewportRequest {
  document_id: string;
  width_px: number;
  height_px: number;
  world_bounds_um: [number, number, number, number];
  visible_layers: [number, number][];
  show_overlays: boolean;
}

export interface LogLine {
  seq: number;
  timestamp: string;
  node_id?: string | null;
  severity: "info" | "warning" | "error" | "stdout" | "stderr";
  text: string;
}

export interface LayerDescriptor {
  gds_layer: number;
  gds_datatype: number;
  name: string;
  color_hex: string;
  opacity: number;
  visible_by_default: boolean;
}

export interface PdkDescriptor {
  id: string;
  display_name: string;
  foundry: string;
  node_nm: number;
  manufacturable: boolean;
  license: string;
  supported_backends: string[];
  layers: LayerDescriptor[];
  extra: Record<string, unknown>;
}

export type OverlayKind = "drc_violation" | "timing_path" | "antenna_violation" | "macro_boundary";

export interface OverlayMarker {
  id: string;
  kind: OverlayKind;
  label: string;
  bounds_um: [number, number, number, number];
  details: string | null;
}

export type AppEvent =
  | { event: "hardware_probed"; profile: HardwareProfile }
  | { event: "backends_listed"; backends: BackendInfo[] }
  | { event: "pdks_listed"; pdks: PdkDescriptor[] }
  | { event: "config_schema_loaded"; schema: ConfigSchema }
  | { event: "config_preview_ready"; bundle: GeneratedConfigBundle }
  | { event: "flow_planned"; graph: FlowGraph }
  | { event: "run_started"; run_id: string; graph: FlowGraph }
  | { event: "node_status_changed"; run_id: string; node_id: string; status: NodeStatus }
  | { event: "log_batch"; run_id: string; lines: LogLine[] }
  | { event: "run_metrics_updated"; run_id: string; metrics: RunMetrics }
  | { event: "run_finished"; record: RunRecord }
  | { event: "sweep_updated"; sweep: SweepRecord }
  | { event: "monte_carlo_updated"; run: MonteCarloRecord }
  | { event: "regression_updated"; run: RegressionRecord }
  | { event: "auto_tune_updated"; run: AutoTuneRecord }
  | { event: "workspace_files_changed"; paths: string[]; timestamp: string }
  | { event: "error"; message: string };

// --- v0.2 Contracts (crates/openhighway-core/src/workspace.rs & protocol.rs) ---

export type ExternalViewerKind = "open_road_gui" | "k_layout" | "surfer" | "xschem" | "magic" | "vs_code";

export interface ProjectFileEnvelope {
  format_version: number;
  project: ProjectManifest;
}

export interface OpenedProject {
  path: string;
  project: ProjectManifest;
  runs: RunRecord[];
  file_hash?: string | null;
}

export interface SaveProjectResponse {
  path: string;
  updated_at: string;
  file_hash?: string | null;
}

export interface RecentProjectEntry {
  path: string;
  name: string;
  backend_id: string;
  pdk: string;
  opened_at: string;
}

export interface WorkspaceEntry {
  path: string;
  name: string;
  is_dir: boolean;
  size_bytes?: number | null;
  modified_at?: string | null;
}

export interface WorkspaceFileContent {
  path: string;
  content: string;
  size_bytes: number;
  modified_at?: string | null;
}

export interface WriteFileResponse {
  path: string;
  size_bytes: number;
  modified_at?: string | null;
}

export type DoctorStatus = "ok" | "warning" | "error";

export interface DoctorCheck {
  id: string;
  label: string;
  status: DoctorStatus;
  detail: string;
  hint?: string | null;
  command_hint?: string | null;
}

export interface DoctorReport {
  target_kind: string;
  checks: DoctorCheck[];
  ready: boolean;
}

export interface ProjectTemplateInfo {
  id: string;
  name: string;
  description: string;
  domain: DesignDomain;
  backend_id: string;
  pdk: string;
  default_filename: string;
}

export interface StageCheckpoint {
  node_id: string;
  label: string;
  def_path?: string | null;
  odb_path?: string | null;
  gds_path?: string | null;
}

// --- v0.3 Contracts (crates/openhighway-core/src/v03.rs) ---

export type WaveformFormat = "vcd" | "fst" | "spice_raw" | "csv";
export type WaveformDomain = "digital" | "analog";
export type SignalKind =
  | "wire"
  | "reg"
  | "integer"
  | "real"
  | "voltage"
  | "current"
  | "frequency"
  | "other";

export interface WaveformSignalInfo {
  id: string;
  scope: string;
  name: string;
  bit_width: number;
  kind: SignalKind;
  domain: WaveformDomain;
  unit?: string | null;
}

export interface WaveformInfo {
  document_id: string;
  format: WaveformFormat;
  x_axis_label: string;
  x_unit: string;
  x_is_log: boolean;
  x_bounds: [number, number];
  signals: WaveformSignalInfo[];
}

export interface WaveformArtifact {
  path: string;
  label: string;
  format: WaveformFormat;
  size_bytes: number;
  modified_at?: string | null;
}

export interface WaveformQueryRequest {
  document_id: string;
  signal_ids: string[];
  x_range: [number, number];
  max_buckets: number;
  cursor_x?: number[];
}

export interface DigitalTransition {
  x: number;
  value: string;
  is_multi: boolean;
}

export interface AnalogBucket {
  x: number;
  min: number;
  max: number;
  first: number;
  last: number;
}

export type WaveformSeries =
  | {
      domain: "digital";
      signal_id: string;
      bit_width: number;
      initial_value?: string | null;
      transitions: DigitalTransition[];
    }
  | {
      domain: "analog";
      signal_id: string;
      unit?: string | null;
      y_bounds: [number, number];
      buckets: AnalogBucket[];
    };

export interface WaveformQueryResponse {
  document_id: string;
  x_range: [number, number];
  series: WaveformSeries[];
  cursor_values?: Record<string, (string | null)[]>;
}

export type RtlSimulator = "auto" | "iverilog" | "verilator";

export interface RtlSimRequest {
  project: ProjectManifest;
  testbench_file: string;
  top_module?: string | null;
  simulator: RtlSimulator;
  extra_sources: string[];
  plusargs?: string[];
  source_files_override?: string[] | null;
  sim_mode?: SimMode;
  build_profile?: SimBuildProfile;
  clean_build?: boolean;
}

export interface RtlSimResult {
  succeeded: boolean;
  simulator_used: string;
  duration_ms: number;
  waveform_path?: string | null;
  stdout: string;
  stderr: string;
  error?: string | null;
  cache_hit?: boolean;
  sim_mode_used?: SimMode;
  stale_netlist?: boolean;
  warnings?: string[];
}

export interface SweepAxis {
  key: string;
  label: string;
  values: unknown[];
}

export interface SweepRequest {
  project: ProjectManifest;
  name: string;
  axes: SweepAxis[];
  max_parallel?: number | null;
  target_node_id?: string | null;
}

export type SweepPointStatus = "pending" | "running" | "succeeded" | "failed" | "cancelled";

export interface SweepPoint {
  index: number;
  label: string;
  overrides: Record<string, unknown>;
  status: SweepPointStatus;
  run_id?: string | null;
  metrics?: RunMetrics | null;
  duration_ms?: number | null;
  error?: string | null;
  is_pareto: boolean;
}

export interface SweepRecord {
  sweep_id: string;
  project_id: string;
  name: string;
  backend_id: string;
  pdk: string;
  axes: SweepAxis[];
  started_at: string;
  finished_at?: string | null;
  completed: boolean;
  cancelled: boolean;
  points: SweepPoint[];
}

export type DiagnosticSeverity = "error" | "warning" | "info";

export type QuickFixAction =
  | {
      kind: "set_config";
      key: string;
      value: unknown;
      rerun_from_node?: string | null;
    }
  | {
      kind: "switch_target";
      target: ExecutionTargetConfig;
    }
  | {
      kind: "open_file";
      path: string;
      line?: number | null;
    }
  | {
      kind: "run_command_hint";
      command: string;
    }
  | {
      kind: "open_panel";
      panel: string;
      field?: string | null;
    };

export interface QuickFix {
  id: string;
  label: string;
  description: string;
  action: QuickFixAction;
}

export interface FlowDiagnostic {
  id: string;
  rule_id: string;
  severity: DiagnosticSeverity;
  node_id?: string | null;
  title: string;
  summary: string;
  evidence?: string | null;
  file_path?: string | null;
  line_number?: number | null;
  quick_fixes: QuickFix[];
}

export interface AnalyzeDiagnosticsRequest {
  project: ProjectManifest;
  logs: LogLine[];
  metrics?: RunMetrics | null;
  failed_node_id?: string | null;
}

export interface AnalyzeDiagnosticsResponse {
  diagnostics: FlowDiagnostic[];
}

// --- v0.3.2 Contracts (crates/openhighway-core/src/v032.rs) ---

export interface PowerBreakdown {
  internal_mw?: number | null;
  switching_mw?: number | null;
  leakage_mw?: number | null;
  total_mw?: number | null;
}

export interface TimingPath {
  rank: number;
  path_type: string;
  startpoint: string;
  endpoint: string;
  clock_group?: string | null;
  corner?: string | null;
  slack_ns: number;
  arrival_ns?: number | null;
  required_ns?: number | null;
  logic_levels?: number | null;
}

export interface ModuleAreaEntry {
  module_name: string;
  instance_count: number;
  sequential_count?: number | null;
  area_um2?: number | null;
  area_pct?: number | null;
}

export interface DesignReport {
  project_id: string;
  backend_id: string;
  stage?: string | null;
  power?: PowerBreakdown | null;
  critical_paths: TimingPath[];
  hierarchy_area: ModuleAreaEntry[];
  sta_corners?: StaCornerSummary[];
  ir_drop?: IrDropNetSummary[];
}

export interface RtlParameterInfo {
  name: string;
  default_value: string;
}

export interface RtlScanRequest {
  paths?: string[];
}

export interface RtlPortInfo {
  name: string;
  direction: string;
  width?: number;
}

export interface RtlMacroInstance {
  instance_name: string;
  module_name: string;
}

export interface RtlScanReport {
  rtl_files: string[];
  package_files: string[];
  testbench_files: string[];
  sim_helper_files: string[];
  suggested_top_module?: string | null;
  suggested_clock_port?: string | null;
  detected_clocks?: string[];
  top_parameters: RtlParameterInfo[];
  estimated_io_pins?: number | null;
  detected_modules: string[];
  top_ports?: RtlPortInfo[];
  macro_instances?: RtlMacroInstance[];
}

export interface ImportFilelistRequest {
  path: string;
}

export interface ImportFilelistResponse {
  source_files: string[];
  include_dirs: string[];
  defines: string[];
  warnings: string[];
}

export interface ImportFilesRequest {
  source_paths: string[];
  target_dir: string;
}

export interface ImportFilesResponse {
  imported_paths: string[];
  skipped: string[];
}

export interface PreflightRequest {
  project: ProjectManifest;
}

export interface PreflightIssue {
  severity: DiagnosticSeverity;
  code: string;
  title: string;
  detail: string;
  quick_fix?: QuickFix | null;
}

export interface PreflightResponse {
  issues: PreflightIssue[];
  ready: boolean;
}

export interface CleanWorkResponse {
  cleaned: boolean;
  removed_bytes: number;
}

export interface RevealPathResponse {
  revealed: boolean;
  path: string;
}

// --- v0.3.3 Contracts (crates/openhighway-core/src/v033.rs) ---

export interface CreateProjectRequest {
  name: string;
  destination_dir: string;
  domain: DesignDomain;
  backend_id: string;
  pdk: string;
  top_module?: string | null;
  clock_port?: string | null;
  target?: ExecutionTargetConfig | null;
  import_paths?: string[];
  copy_sources?: boolean;
}

export interface InspectTestbenchesRequest {
  project: ProjectManifest;
  extra_paths?: string[];
}

export interface TestbenchInfo {
  path: string;
  top_module?: string | null;
  target_dut?: string | null;
  instantiated_modules: string[];
  recommended_sources: string[];
  recommended_helpers: string[];
  is_legacy: boolean;
  has_dumpfile: boolean;
  detected_plusargs: string[];
}

export interface InspectTestbenchesResponse {
  testbenches: TestbenchInfo[];
}

export interface CellTypeCount {
  cell_name: string;
  category: string;
  count: number;
  area_um2?: number | null;
}

export interface NetlistPortInfo {
  name: string;
  direction: string;
  width: number;
}

export interface NetlistSummary {
  project_id: string;
  stage?: string | null;
  top_module: string;
  total_instances: number;
  sequential_count: number;
  combinational_count: number;
  cell_area_um2?: number | null;
  cell_types: CellTypeCount[];
  modules: ModuleAreaEntry[];
  ports: NetlistPortInfo[];
}

export interface ExtractOdbDefRequest {
  project: ProjectManifest;
  odb_path: string;
}

export interface ExtractOdbDefResponse {
  def_path: string;
}

// --- v0.3.4 Contracts (crates/openhighway-core/src/v034.rs) ---

export type SimMode = "rtl" | "post_synth" | "post_pnr";
export type SimBuildProfile = "fast_debug" | "fast_run";

export interface SimProfile {
  testbench_file: string;
  top_module?: string | null;
  simulator: RtlSimulator;
  sim_mode?: SimMode;
  build_profile?: SimBuildProfile;
  plusargs?: string[];
  source_files_override?: string[] | null;
  extra_sources?: string[];
}

export interface CancelSimResponse {
  cancelled: boolean;
}

export interface RtlLintRequest {
  project: ProjectManifest;
  files?: string[];
}

export interface RtlLintIssue {
  severity: DiagnosticSeverity;
  code: string;
  file_path?: string | null;
  line?: number | null;
  column?: number | null;
  message: string;
  snippet?: string | null;
}

export interface RtlLintResponse {
  tool_used: string;
  duration_ms: number;
  passed: boolean;
  error_count: number;
  warning_count: number;
  issues: RtlLintIssue[];
  raw_output: string;
}

export interface RunLvsRequest {
  project: ProjectManifest;
  gds_path?: string | null;
  netlist_path?: string | null;
}

export interface LvsMismatch {
  kind: string;
  summary: string;
}

export interface LvsResult {
  supported: boolean;
  passed: boolean;
  pdk_mapped?: string | null;
  error_count: number;
  matched_nets?: number | null;
  matched_devices?: number | null;
  mismatches: LvsMismatch[];
  report_path?: string | null;
  duration_ms: number;
  detail: string;
  run_id?: string | null;
  sources_fingerprint?: string | null;
}

export type EdgeDirection = "prev" | "next";

export interface WaveformEdgeRequest {
  document_id: string;
  signal_id: string;
  from_x: number;
  direction: EdgeDirection;
}

export interface WaveformEdgeResponse {
  found: boolean;
  x?: number | null;
  value?: string | null;
}

// --- v0.3.5 Contracts (crates/openhighway-core/src/v035.rs) ---

export interface CancelLvsResponse {
  cancelled: boolean;
}

export type DetachedPanelKind =
  | "sources"
  | "config"
  | "dashboard"
  | "layout"
  | "waveforms"
  | "sweep"
  | "logs";

export interface OpenDetachedWindowRequest {
  panel: DetachedPanelKind;
  title: string;
  project_id?: string | null;
  project_path?: string | null;
  document_id?: string | null;
  width?: number | null;
  height?: number | null;
}

export interface DetachedWindowInfo {
  label: string;
  panel: DetachedPanelKind;
  title: string;
}

// --- v0.4.0 Contracts (crates/openhighway-core/src/v040.rs) ---

export interface MacroInstancePlacement {
  instance_name: string;
  macro_name: string;
  x_um: number;
  y_um: number;
  orientation: string;
  halo_um?: [number, number, number, number] | null;
  locked?: boolean;
}

export type PinEdge = "north" | "south" | "east" | "west";

export interface IoPinGroup {
  edge: PinEdge;
  patterns: string[];
  spacing_multiplier?: number | null;
}

export interface FloorplanPlan {
  die_area_um?: [number, number, number, number] | null;
  core_area_um?: [number, number, number, number] | null;
  snap_grid_um?: number | null;
  macro_placements: MacroInstancePlacement[];
  io_pin_groups: IoPinGroup[];
  padring?: PadringPlan | null;
}

export interface InspectMacroLefRequest {
  lef_path: string;
}

export interface MacroPinGeometry {
  name: string;
  direction?: string | null;
  layer?: string | null;
  bounds_um?: [number, number, number, number] | null;
}

export interface MacroLefInfo {
  lef_path: string;
  macro_name: string;
  width_um: number;
  height_um: number;
  class_name?: string | null;
  pins: MacroPinGeometry[];
  power_pins?: string[];
  ground_pins?: string[];
}

export interface FloorplanValidationRequest {
  project: ProjectManifest;
}

export interface FloorplanIssue {
  severity: DiagnosticSeverity;
  code: string;
  message: string;
  instance_name?: string | null;
}

export interface FloorplanValidationResponse {
  valid: boolean;
  issues: FloorplanIssue[];
  macro_area_um2: number;
  core_area_um2?: number | null;
  macro_coverage_pct?: number | null;
}

export interface GenerateSdcRequest {
  project: ProjectManifest;
  clock_ports?: string[];
  default_period_ns?: number | null;
  output_path?: string | null;
}

export interface GenerateSdcResponse {
  path: string;
  content: string;
  clock_ports: string[];
}

export interface DeepScanRequest {
  project: ProjectManifest;
  force_refresh?: boolean;
}

export interface DeepScanResponse {
  engine: string;
  cache_hit: boolean;
  duration_ms: number;
  report: RtlScanReport;
  warnings: string[];
}

export interface ExternalViewerStatus {
  viewer: ExternalViewerKind;
  available: boolean;
  path?: string | null;
  hint: string;
}

// --- v0.4.1 Contracts (crates/openhighway-core/src/v041.rs) ---

export interface MacroPowerConfig {
  vdd_pin: string;
  gnd_pin: string;
  connect_pdn?: boolean;
}

// --- v0.5.0 Contracts (crates/openhighway-core/src/v050.rs) ---

export type AcSweepType = "dec" | "oct" | "lin";

export type AnalogAnalysisSpec =
  | {
      kind: "op";
      include_device_table?: boolean;
    }
  | {
      kind: "ac";
      sweep_type: AcSweepType;
      points: number;
      start_hz: number;
      stop_hz: number;
      output_node?: string | null;
    }
  | {
      kind: "tran";
      step_ns: number;
      stop_ns: number;
      start_ns?: number | null;
      max_step_ns?: number | null;
    }
  | {
      kind: "dc";
      source: string;
      start: number;
      stop: number;
      step: number;
      second_source?: string | null;
      second_start?: number | null;
      second_stop?: number | null;
      second_step?: number | null;
    }
  | {
      kind: "noise";
      output_node: string;
      reference_node?: string | null;
      input_source: string;
      sweep_type: AcSweepType;
      points: number;
      start_hz: number;
      stop_hz: number;
    };

export interface AnalogMeasurementSpec {
  name: string;
  analysis: string;
  expression: string;
  unit?: string | null;
}

export type MonteCarloMode = "mismatch" | "process" | "both";

export interface MonteCarloConfig {
  trials: number;
  seed: number;
  corner: string;
  mode: MonteCarloMode;
  max_parallel?: number | null;
}

export interface AnalogSetupConfig {
  analyses?: AnalogAnalysisSpec[];
  measurements?: AnalogMeasurementSpec[];
  monte_carlo?: MonteCarloConfig | null;
  sim_view?: AnalogSimView;
  layout_path?: string | null;
  pex_netlist_path?: string | null;
  pex_mode?: PexMode | null;
  top_cell?: string | null;
}

export type AnalogDeviceType = "nmos" | "pmos" | "npn" | "pnp" | "diode" | "other";

export type OperatingRegion =
  | "cutoff"
  | "subthreshold"
  | "linear"
  | "saturation"
  | "forward_active"
  | "reverse"
  | "unknown";

export interface DeviceOpEntry {
  instance: string;
  model: string;
  device_type: AnalogDeviceType;
  region: OperatingRegion;
  id_ua?: number | null;
  vgs_v?: number | null;
  vds_v?: number | null;
  vth_v?: number | null;
  vdsat_v?: number | null;
  vov_v?: number | null;
  headroom_v?: number | null;
  gm_us?: number | null;
  gds_us?: number | null;
  gm_id?: number | null;
  ro_kohm?: number | null;
  cgg_ff?: number | null;
}

export interface AnalogOpReportRequest {
  project_id: string;
  corner?: string | null;
}

export interface AnalogOpReport {
  project_id: string;
  corner: string;
  available_corners: string[];
  supply_v?: number | null;
  temperature_c?: number | null;
  total_power_mw?: number | null;
  devices: DeviceOpEntry[];
  warnings?: string[];
  source_path?: string | null;
  top_cell?: string | null;
}

export interface OverlayTraceSource {
  path: string;
  label: string;
  signal_id: string;
}

export interface WaveformOverlayRequest {
  project_id: string;
  sources: OverlayTraceSource[];
  x_range?: [number, number] | null;
  max_buckets: number;
  cursor_x?: number[];
}

export interface BodeStabilityMarkers {
  dc_gain_db?: number | null;
  ugbw_hz?: number | null;
  phase_margin_deg?: number | null;
  gain_margin_db?: number | null;
  phase_crossover_hz?: number | null;
}

export interface OverlayTraceSeries {
  label: string;
  path: string;
  signal_id: string;
  unit?: string | null;
  y_bounds: [number, number];
  buckets: AnalogBucket[];
  bode_markers?: BodeStabilityMarkers | null;
  cursor_values?: (number | null)[];
}

export interface WaveformOverlayResponse {
  x_axis_label: string;
  x_unit: string;
  x_is_log: boolean;
  x_bounds: [number, number];
  x_range: [number, number];
  y_bounds: [number, number];
  traces: OverlayTraceSeries[];
}

export interface MonteCarloRequest {
  project: ProjectManifest;
  trials: number;
  seed: number;
  corner: string;
  mode: MonteCarloMode;
  max_parallel?: number | null;
}

export interface MonteCarloTrial {
  index: number;
  seed: number;
  succeeded: boolean;
  passed: boolean;
  error?: string | null;
  measurements: Record<string, number>;
  raw_paths?: string[];
}

export interface MonteCarloHistogramBin {
  low: number;
  high: number;
  count: number;
  pass_count: number;
}

export interface MonteCarloSpecStats {
  name: string;
  unit?: string | null;
  sample_count: number;
  mean: number;
  std_dev: number;
  min: number;
  max: number;
  p05: number;
  median: number;
  p95: number;
  sigma3_low: number;
  sigma3_high: number;
  limit_min?: number | null;
  limit_max?: number | null;
  passed_count: number;
  yield_pct: number;
  worst_trial_index?: number | null;
  bins: MonteCarloHistogramBin[];
}

export interface MonteCarloRecord {
  mc_id: string;
  project_id: string;
  corner: string;
  mode: MonteCarloMode;
  seed: number;
  total_trials: number;
  completed_trials: number;
  passed_trials: number;
  overall_yield_pct: number;
  started_at: string;
  finished_at?: string | null;
  completed: boolean;
  cancelled: boolean;
  warning?: string | null;
  stats: MonteCarloSpecStats[];
  trials: MonteCarloTrial[];
}

export interface SchematicPreviewRequest {
  project: ProjectManifest;
  schematic_path: string;
  force_refresh?: boolean;
}

export interface SchematicPreviewResponse {
  schematic_path: string;
  svg: string;
  cache_hit: boolean;
  duration_ms: number;
  warnings?: string[];
  probes?: SchematicProbeTarget[];
}

// --- v0.5.1 Contracts (crates/openhighway-core/src/v051.rs) ---

export type AnalogSimView = "schematic" | "post_layout_pex";

export type PexMode = "c_only" | "rc";

export interface AnalogVerifyRequest {
  project: ProjectManifest;
  layout_path: string;
  cell_name?: string | null;
  schematic_path?: string | null;
  run_drc?: boolean;
  run_lvs?: boolean;
}

export interface AnalogDrcRuleCount {
  rule: string;
  count: number;
}

export interface AnalogDrcResult {
  passed: boolean;
  violation_count: number;
  rules: AnalogDrcRuleCount[];
  report_path?: string | null;
  duration_ms: number;
  detail: string;
}

export interface AnalogVerifyResult {
  supported: boolean;
  pdk_mapped?: string | null;
  cell_name: string;
  layout_path: string;
  drc?: AnalogDrcResult | null;
  lvs?: LvsResult | null;
  passed: boolean;
  duration_ms: number;
  detail: string;
  sources_fingerprint?: string | null;
}

export interface AnalogPexRequest {
  project: ProjectManifest;
  layout_path: string;
  cell_name?: string | null;
  mode?: PexMode;
  cthresh_ff?: number | null;
  rthresh_ohm?: number | null;
  output_path?: string | null;
}

export interface AnalogPexResult {
  supported: boolean;
  pdk_mapped?: string | null;
  cell_name: string;
  mode: PexMode;
  pex_netlist_path: string;
  parasitic_caps: number;
  parasitic_resistors: number;
  port_order_matched: boolean;
  schematic_ports?: string[];
  extracted_ports?: string[];
  warnings?: string[];
  duration_ms: number;
  sources_fingerprint?: string | null;
}

export type MacroPinRole =
  | "digital_in"
  | "digital_out"
  | "digital_inout"
  | "analog_io"
  | "power"
  | "ground";

export interface MacroPinSpec {
  name: string;
  role: MacroPinRole;
  bus_width?: number | null;
  capacitance_pf?: number | null;
}

export interface PackageAnalogMacroRequest {
  project: ProjectManifest;
  layout_path: string;
  macro_name?: string | null;
  output_dir?: string | null;
  pins?: MacroPinSpec[];
  add_obstructions?: boolean;
  leakage_power_mw?: number | null;
}

export interface PackageAnalogMacroResponse {
  macro_name: string;
  lef_path: string;
  gds_path: string;
  lib_path: string;
  blackbox_verilog_path: string;
  width_um: number;
  height_um: number;
  pins: MacroPinSpec[];
  macro_reference: MacroReference;
  warnings?: string[];
  duration_ms: number;
}

// --- v0.6.0 Contracts (crates/openhighway-core/src/v060.rs) ---

export type LecTargetStage = "post_synth" | "post_pnr";

export interface LecRequest {
  project: ProjectManifest;
  target_stage?: LecTargetStage;
  netlist_path?: string | null;
  hierarchical_blackbox?: boolean | null;
  use_svf_guidance?: boolean | null;
}

export interface LecMismatch {
  signal: string;
  reason: string;
}

export interface LecResult {
  passed: boolean;
  engine: string;
  target_stage: LecTargetStage;
  netlist_path: string;
  checked_points: number;
  unproven_points: number;
  mismatches?: LecMismatch[];
  report_path?: string | null;
  duration_ms: number;
  detail: string;
  blackboxed_macros?: string[];
  svf_guidance_used?: boolean | null;
  sources_fingerprint?: string | null;
}

export interface RegressionTestItem {
  testbench_file: string;
  top_module?: string | null;
  simulator: RtlSimulator;
  sim_mode?: SimMode;
  plusargs?: string[];
  source_files_override?: string[] | null;
  extra_sources?: string[];
}

export interface RegressionRequest {
  project: ProjectManifest;
  tests?: RegressionTestItem[];
  collect_coverage?: boolean;
  max_parallel?: number | null;
}

export interface FileCoverageEntry {
  file_path: string;
  lines_hit: number;
  lines_total: number;
  line_pct: number;
  toggles_hit: number;
  toggles_total: number;
  toggle_pct: number;
  uncovered_lines?: number[];
}

export interface CoverageSummary {
  total_lines_hit: number;
  total_lines: number;
  line_coverage_pct: number;
  total_toggles_hit: number;
  total_toggles: number;
  toggle_coverage_pct: number;
  files: FileCoverageEntry[];
  warning?: string | null;
}

export interface RegressionTestOutcome {
  index: number;
  testbench_file: string;
  top_module?: string | null;
  simulator_used: string;
  status: string;
  duration_ms?: number | null;
  error?: string | null;
  waveform_path?: string | null;
}

export interface RegressionRecord {
  reg_id: string;
  project_id: string;
  collect_coverage: boolean;
  total_tests: number;
  completed_tests: number;
  passed_tests: number;
  failed_tests: number;
  started_at: string;
  finished_at?: string | null;
  completed: boolean;
  cancelled: boolean;
  results: RegressionTestOutcome[];
  coverage?: CoverageSummary | null;
}

export interface StaCornerSummary {
  corner_name: string;
  setup_wns_ns?: number | null;
  setup_tns_ns?: number | null;
  hold_wns_ns?: number | null;
  hold_tns_ns?: number | null;
  max_slew_violations?: number | null;
  max_cap_violations?: number | null;
  total_power_mw?: number | null;
  passed: boolean;
}

export interface IrDropNetSummary {
  net_name: string;
  corner_name?: string | null;
  supply_v?: number | null;
  worst_drop_mv: number;
  avg_drop_mv?: number | null;
  drop_pct?: number | null;
  passed: boolean;
}

export interface TapeoutExportRequest {
  project: ProjectManifest;
  output_path?: string | null;
  include_netlists?: boolean;
  include_reports?: boolean;
  include_sources?: boolean;
}

export interface TapeoutArtifactEntry {
  category: string;
  archive_path: string;
  size_bytes: number;
  sha256: string;
}

export interface TapeoutChecklistItem {
  name: string;
  status: string;
  detail: string;
}

export interface TapeoutExportResponse {
  zip_path: string;
  size_bytes: number;
  archive_sha256: string;
  ready_for_tapeout: boolean;
  checklist: TapeoutChecklistItem[];
  files: TapeoutArtifactEntry[];
  warnings?: string[];
}

// --- v0.7.0 Contracts (crates/openhighway-core/src/v070.rs) ---

export interface SignoffOverlayMarker {
  id: string;
  kind: OverlayKind;
  severity: DiagnosticSeverity;
  label: string;
  rule?: string | null;
  bounds_um: [number, number, number, number];
  details?: string | null;
  waypoints_um?: [number, number][];
  source_file?: string | null;
  source_line?: number | null;
}

export type HeatmapKind = "ir_drop" | "dynamic_ir_drop" | "congestion" | "density";

export interface LayoutHeatmap {
  kind: HeatmapKind;
  label: string;
  unit: string;
  bounds_um: [number, number, number, number];
  cols: number;
  rows: number;
  min_value: number;
  max_value: number;
  values: number[];
}

export interface LayoutSignoffOverlays {
  project_id: string;
  markers: SignoffOverlayMarker[];
  heatmaps?: LayoutHeatmap[];
  warnings?: string[];
}

export interface LayoutInspectRequest {
  document_id: string;
  project_id?: string | null;
  x_um: number;
  y_um: number;
  radius_um?: number | null;
  visible_layers?: [number, number][];
}

export interface LayoutInspectHit {
  kind: string;
  name: string;
  cell_type?: string | null;
  layer?: string | null;
  bounds_um: [number, number, number, number];
  orientation?: string | null;
  nets?: string[];
  worst_slack_ns?: number | null;
}

export interface LayoutInspectResponse {
  document_id: string;
  x_um: number;
  y_um: number;
  hits: LayoutInspectHit[];
}

export interface CdcAuditRequest {
  project: ProjectManifest;
}

export interface CdcMatrixCell {
  src_clock: string;
  dst_clock: string;
  crossing_count: number;
  synced_count: number;
  violation_count: number;
}

export interface CdcViolation {
  id: string;
  severity: DiagnosticSeverity;
  rule_id: string;
  src_clock: string;
  dst_clock: string;
  signal: string;
  bit_width: number;
  file_path?: string | null;
  line?: number | null;
  message: string;
  recommendation: string;
}

export interface CdcAuditResponse {
  engine: string;
  duration_ms: number;
  clocks: string[];
  resets: string[];
  matrix: CdcMatrixCell[];
  violations: CdcViolation[];
  passed: boolean;
  incomplete?: boolean;
  coverage_note?: string | null;
  warnings?: string[];
  sources_fingerprint?: string | null;
}

export interface SdcAuditRequest {
  project: ProjectManifest;
}

export interface SdcClockSummary {
  name: string;
  period_ns?: number | null;
  ports?: string[];
}

export interface SdcAuditIssue {
  severity: DiagnosticSeverity;
  code: string;
  title: string;
  detail: string;
  port_or_pin?: string | null;
}

export interface SdcAuditResponse {
  sdc_path?: string | null;
  defined_clocks: SdcClockSummary[];
  unconstrained_inputs?: string[];
  unconstrained_outputs?: string[];
  unconstrained_endpoints: number;
  missing_clock_groups: boolean;
  issues: SdcAuditIssue[];
  passed: boolean;
  summary: string;
  coverage_note?: string | null;
  sources_fingerprint?: string | null;
}

export interface TrrReportRequest {
  project: ProjectManifest;
  output_path?: string | null;
  include_layout_snapshot?: boolean;
  include_cdc_audit?: boolean;
  include_sdc_audit?: boolean;
}

export interface TrrReportResponse {
  html_path: string;
  size_bytes: number;
  ready_for_tapeout: boolean;
  checklist: TapeoutChecklistItem[];
  sections_included: string[];
  warnings?: string[];
}

// --- v0.8.0 Contracts (crates/openhighway-core/src/v080.rs) ---

export type BridgePinDirection = "analog_to_digital" | "digital_to_analog";

export interface MixedSignalBridgePin {
  name: string;
  analog_node: string;
  direction: BridgePinDirection;
  bit_width?: number;
  vdd_v?: number | null;
}

export interface MixedSignalCosimSetup {
  digital_top?: string | null;
  digital_sources?: string[];
  analog_netlist?: string | null;
  bridges?: MixedSignalBridgePin[];
  vdd_v?: number | null;
  v_il_v?: number | null;
  v_ih_v?: number | null;
  t_rise_ns?: number | null;
  t_fall_ns?: number | null;
  tran_step_ns?: number | null;
  tran_stop_ns?: number | null;
  corner?: string | null;
}

export interface MixedSignalCosimRequest {
  project: ProjectManifest;
  digital_top: string;
  digital_sources?: string[];
  analog_netlist: string;
  bridges: MixedSignalBridgePin[];
  vdd_v?: number;
  v_il_v?: number | null;
  v_ih_v?: number | null;
  t_rise_ns?: number | null;
  t_fall_ns?: number | null;
  tran_step_ns: number;
  tran_stop_ns: number;
  corner?: string | null;
}

export interface MixedSignalCosimResult {
  succeeded: boolean;
  engine: string;
  duration_ms: number;
  waveform_path?: string | null;
  bridge_spice_path?: string | null;
  digital_signals?: string[];
  analog_signals?: string[];
  measurements?: Record<string, number>;
  error?: string | null;
  warnings?: string[];
  sources_fingerprint?: string | null;
}

export type PadRole =
  | "digital_in"
  | "digital_out"
  | "digital_inout"
  | "analog_io"
  | "vdd_core"
  | "vss_core"
  | "vdd_io"
  | "vss_io"
  | "avdd"
  | "avss"
  | "corner"
  | "spacer";

export interface PadPlacement {
  instance_name: string;
  edge: PinEdge;
  order: number;
  role: PadRole;
  signal_name?: string | null;
  cell_name?: string | null;
  bondpad?: boolean;
}

export interface PadringPlan {
  enabled?: boolean;
  die_width_um: number;
  die_height_um: number;
  pad_ring_margin_um: number;
  pad_pitch_um?: number | null;
  corner_cell?: string | null;
  pads?: PadPlacement[];
}

export interface PadringGenerateRequest {
  project: ProjectManifest;
  padring?: PadringPlan | null;
  output_dir?: string | null;
  write_files?: boolean;
}

export interface PadringGenerateResponse {
  valid: boolean;
  issues: FloorplanIssue[];
  wrapper_verilog_path: string;
  padring_tcl_path: string;
  pin_map_path: string;
  files: Record<string, string>;
  pad_count: number;
  core_bounds_um: [number, number, number, number];
}

export interface SlurmStatusRequest {
  target: ExecutionTargetConfig;
  user_only?: boolean;
}

export interface SlurmPartitionInfo {
  name: string;
  state: string;
  nodes_total: number;
  nodes_idle: number;
  nodes_allocated: number;
  cpus_total: number;
  cpus_idle: number;
  max_time?: string | null;
}

export interface SlurmJobInfo {
  job_id: string;
  name: string;
  user: string;
  partition: string;
  state: string;
  elapsed: string;
  time_limit?: string | null;
  nodes: number;
  cpus: number;
  reason_or_nodelist: string;
  is_openhighway: boolean;
}

export interface SlurmClusterStatus {
  available: boolean;
  cluster_name?: string | null;
  host: string;
  checked_at: string;
  partitions?: SlurmPartitionInfo[];
  jobs?: SlurmJobInfo[];
  detail: string;
}

export interface SlurmCancelRequest {
  target: ExecutionTargetConfig;
  job_id: string;
}

export interface SlurmCancelResponse {
  job_id: string;
  cancelled: boolean;
  detail: string;
}

export type AutoTuneObjective =
  | "close_timing"
  | "max_fmax"
  | "min_area"
  | "min_power"
  | "balanced_ppa"
  | "meet_specs"
  | "max_gain"
  | "max_bandwidth";

export interface AutoTuneKnob {
  key: string;
  label: string;
  min: number;
  max: number;
  step: number;
}

export interface AutoTuneRequest {
  project: ProjectManifest;
  objective?: AutoTuneObjective;
  max_trials?: number;
  knobs?: AutoTuneKnob[];
  target_node_id?: string | null;
  require_drc_clean?: boolean;
  require_timing_clean?: boolean;
  require_specs_met?: boolean;
}

export interface AutoTuneTrial {
  index: number;
  overrides: Record<string, unknown>;
  rationale: string;
  status: SweepPointStatus;
  score?: number | null;
  constraints_met: boolean;
  metrics?: RunMetrics | null;
  duration_ms?: number | null;
  error?: string | null;
}

export interface AutoTuneRecord {
  tune_id: string;
  project_id: string;
  backend_id: string;
  pdk: string;
  objective: AutoTuneObjective;
  knobs: AutoTuneKnob[];
  max_trials: number;
  completed_trials: number;
  best_trial_index?: number | null;
  best_overrides?: Record<string, unknown>;
  converged: boolean;
  started_at: string;
  finished_at?: string | null;
  completed: boolean;
  cancelled: boolean;
  trials: AutoTuneTrial[];
}

// --- v0.8.4 Contracts (crates/openhighway-workspace/src/fingerprint.rs) ---

export interface FingerprintRequest {
  project: ProjectManifest;
}

export interface FingerprintResponse {
  sources_fingerprint: string;
  analog_verify_fingerprint?: string | null;
  cosim_fingerprint?: string | null;
  lec_post_synth_fingerprint?: string | null;
  lec_post_pnr_fingerprint?: string | null;
  dynamic_power_fingerprint?: string | null;
}

// --- v0.9.0 Contracts (crates/openhighway-core/src/v090.rs) ---

export type MacroKind = "digital" | "analog" | "memory";

export interface PackageDigitalMacroRequest {
  project: ProjectManifest;
  macro_name?: string | null;
  output_dir?: string | null;
  run_id?: string | null;
  generate_liberty?: boolean;
  include_blackbox_stub?: boolean;
}

export interface PackageDigitalMacroResponse {
  macro_name: string;
  lef_path: string;
  gds_path: string;
  lib_paths?: string[];
  blackbox_verilog_path: string;
  width_um: number;
  height_um: number;
  pin_count: number;
  macro_reference: MacroReference;
  warnings?: string[];
  duration_ms: number;
}

export interface FlowResumeOptions {
  from_node_id?: string | null;
  eco_tcl?: string | null;
  eco_sdc_path?: string | null;
}

export interface ExternalViewerLaunchOptions {
  pdk?: string | null;
  cell_name?: string | null;
  line?: number | null;
}

export type SchematicProbeKind = "device" | "net";

export interface SchematicProbeTarget {
  kind: SchematicProbeKind;
  name: string;
  spice_name?: string | null;
  bbox: [number, number, number, number];
}

// --- v0.9.2 Contracts (crates/openhighway-core/src/v092.rs) ---

export type ActivityFormat = "vcd" | "saif";

export interface DynamicPowerRequest {
  project: ProjectManifest;
  activity_path: string;
  format?: ActivityFormat | null;
  scope?: string | null;
  time_window_ns?: [number, number] | null;
  run_dynamic_ir_drop?: boolean;
  supply_net?: string | null;
}

export interface DynamicPowerResult {
  project_id: string;
  engine: string;
  activity_path: string;
  format: ActivityFormat;
  scope?: string | null;
  time_window_ns?: [number, number] | null;
  stage?: string | null;
  dynamic_power: PowerBreakdown;
  static_power?: PowerBreakdown | null;
  toggle_coverage_pct?: number | null;
  annotated_nets?: number | null;
  total_nets?: number | null;
  dynamic_ir_drop?: IrDropNetSummary[];
  heatmap?: LayoutHeatmap | null;
  report_path?: string | null;
  sources_fingerprint?: string | null;
  warnings?: string[];
  duration_ms: number;
}

export interface DynamicPowerCancelResponse {
  cancelled: boolean;
}

// --- v1.1.0 Contracts (crates/openhighway-core/src/v110.rs) ---

export type LayerMaterial3d =
  | "substrate"
  | "well"
  | "diffusion"
  | "poly"
  | "contact"
  | "via"
  | "metal"
  | "mim"
  | "passivation"
  | "boundary"
  | "other";

export interface StackLayer3d {
  gds_layer: number;
  gds_datatype: number;
  name: string;
  category: string;
  material: LayerMaterial3d;
  z_min_um: number;
  z_max_um: number;
  thickness_um: number;
  color_hex: string;
  opacity: number;
  stack_order: number;
  connects_layers?: [string, string] | null;
}

export interface LayoutStackInfo {
  document_id: string;
  pdk?: string | null;
  stack_source: "pdk_builtin" | "generic_inferred" | string;
  total_height_um: number;
  layers: StackLayer3d[];
}

export type Projection3d = "perspective" | "orthographic";

export interface Camera3d {
  target_um: [number, number, number];
  yaw_deg: number;
  pitch_deg: number;
  distance_um: number;
  fov_deg?: number;
  projection?: Projection3d;
}

export interface ClipPlanes3d {
  x_min_frac: number;
  x_max_frac: number;
  y_min_frac: number;
  y_max_frac: number;
  z_min_frac: number;
  z_max_frac: number;
}

export interface Render3dOverlayBox {
  id: string;
  kind: "drc_violation" | "antenna_violation" | "timing_path" | "via_pillar" | "inspect_hit" | string;
  bounds_um: [number, number, number, number];
  z_min_um?: number | null;
  z_max_um?: number | null;
  layer_hint?: string | null;
  color_hex?: string | null;
}

export interface Viewport3dRequest {
  document_id: string;
  width_px: number;
  height_px: number;
  roi_bounds_um?: [number, number, number, number] | null;
  camera: Camera3d;
  visible_layers?: [number, number][];
  z_scale?: number;
  explode_factor?: number;
  show_substrate?: boolean;
  dim_non_vias?: boolean;
  clip?: ClipPlanes3d | null;
  overlay_boxes?: Render3dOverlayBox[];
  show_document_overlays?: boolean;
  interactive?: boolean;
  heatmap?: LayoutHeatmap | null;
}

export interface Pick3dRequest {
  viewport: Viewport3dRequest;
  x_px: number;
  y_px: number;
  project_id?: string | null;
}

export interface Pick3dHit {
  kind: "metal" | "via" | "device" | "cell" | "macro" | "overlay" | "substrate" | string;
  layer_name: string;
  gds_layer?: number | null;
  gds_datatype?: number | null;
  material?: LayerMaterial3d | null;
  bounds_um: [number, number, number, number];
  z_min_um: number;
  z_max_um: number;
  hit_point_um: [number, number, number];
  overlay_id?: string | null;
  instance_name?: string | null;
  cell_type?: string | null;
  nets?: string[];
}

export interface Pick3dResponse {
  document_id: string;
  x_px: number;
  y_px: number;
  hit?: Pick3dHit | null;
}

export interface ViaPillarRequest {
  document_id: string;
  roi_bounds_um?: [number, number, number, number] | null;
  min_stack_depth?: number | null;
  max_pillars?: number | null;
}

export interface ViaPillar {
  id: string;
  bounds_um: [number, number, number, number];
  center_um: [number, number];
  z_min_um: number;
  z_max_um: number;
  stack_depth: number;
  via_layers: string[];
  bottom_metal?: string | null;
  top_metal?: string | null;
  cut_counts: number[];
  single_cut_risk: boolean;
}

export interface ViaPillarResponse {
  document_id: string;
  pdk?: string | null;
  analyzed_bounds_um: [number, number, number, number];
  total_via_shapes_scanned: number;
  total_pillars_found: number;
  single_cut_pillar_count: number;
  max_stack_depth: number;
  truncated: boolean;
  pillars: ViaPillar[];
  warnings?: string[];
}

export interface SaveLayout3dPngRequest {
  viewport: Viewport3dRequest;
  output_path: string;
}

export interface SaveLayout3dPngResponse {
  output_path: string;
  width_px: number;
  height_px: number;
  bytes_written: number;
  backend_name: string;
  rendered_primitives: number;
}

// --- v1.2.0 Contracts (crates/openhighway-core/src/v120.rs) ---

export type GateSymbolKind =
  | "port_in"
  | "port_out"
  | "dff"
  | "latch"
  | "buf"
  | "inv"
  | "and"
  | "nand"
  | "or"
  | "nor"
  | "xor"
  | "xnor"
  | "mux"
  | "aoi_oai"
  | "adder"
  | "macro"
  | "combo";

export interface SchematicStageNode {
  index: number;
  instance_name: string;
  cell_type: string;
  symbol: GateSymbolKind;
  input_pin?: string | null;
  output_pin?: string | null;
  transition?: "rise" | "fall" | string | null;
  cell_delay_ns: number;
  net_delay_ns: number;
  arrival_ns: number;
  slew_ns?: number | null;
  cap_pf?: number | null;
  fanout?: number | null;
  delay_share_pct: number;
  is_bottleneck: boolean;
  layout_bounds_um?: [number, number, number, number] | null;
  rtl_file?: string | null;
  rtl_line?: number | null;
}

export interface SchematicNetEdge {
  from_index: number;
  to_index: number;
  net_name: string;
  net_delay_ns: number;
  fanout?: number | null;
  cap_pf?: number | null;
  slew_ns?: number | null;
  manhattan_um?: number | null;
}

export interface TimingPathSchematic {
  path_id: string;
  rank: number;
  path_type: "setup" | "hold" | string;
  startpoint: string;
  endpoint: string;
  clock_group?: string | null;
  corner?: string | null;
  slack_ns: number;
  arrival_ns?: number | null;
  required_ns?: number | null;
  data_path_delay_ns: number;
  logic_levels: number;
  report_file?: string | null;
  report_line?: number | null;
  layout_document?: string | null;
  nodes: SchematicStageNode[];
  edges: SchematicNetEdge[];
}

export interface PathSchematicsRequest {
  project_id: string;
  run_id?: string | null;
  max_paths?: number | null;
}

export interface PathSchematicsResponse {
  project_id: string;
  run_id?: string | null;
  stage?: string | null;
  layout_document?: string | null;
  paths: TimingPathSchematic[];
  warnings?: string[];
}

export interface ModuleSchematicRequest {
  project_id: string;
  module_name?: string | null;
  focus_instance?: string | null;
  max_nodes?: number | null;
}

export interface ModuleSchematicNode {
  id: string;
  instance_name: string;
  cell_type: string;
  symbol: GateSymbolKind;
  ports?: string[];
  layout_bounds_um?: [number, number, number, number] | null;
  rtl_file?: string | null;
  rtl_line?: number | null;
}

export interface ModuleSchematicEdge {
  from_node: string;
  from_pin: string;
  to_node: string;
  to_pin: string;
  net_name: string;
}

export interface ModuleSchematicResponse {
  project_id: string;
  module_name: string;
  netlist_path?: string | null;
  layout_document?: string | null;
  total_cells: number;
  truncated: boolean;
  nodes: ModuleSchematicNode[];
  edges: ModuleSchematicEdge[];
  warnings?: string[];
}

export type DeltaVerdict = "improved" | "regressed" | "unchanged" | "within_noise" | "changed";

export interface MetricDelta {
  key: string;
  label: string;
  unit: string;
  base_value?: number | null;
  compare_value?: number | null;
  delta?: number | null;
  delta_pct?: number | null;
  higher_is_better?: boolean | null;
  noise_band?: number | null;
  verdict: DeltaVerdict;
}

export interface CornerTimingDelta {
  corner_name: string;
  base_setup_wns_ns?: number | null;
  compare_setup_wns_ns?: number | null;
  delta_setup_wns_ns?: number | null;
  base_hold_wns_ns?: number | null;
  compare_hold_wns_ns?: number | null;
  delta_hold_wns_ns?: number | null;
  base_setup_tns_ns?: number | null;
  compare_setup_tns_ns?: number | null;
  delta_setup_tns_ns?: number | null;
  base_power_mw?: number | null;
  compare_power_mw?: number | null;
  delta_power_mw?: number | null;
  verdict: DeltaVerdict;
}

export interface PathSlackDelta {
  path_type: "setup" | "hold" | string;
  startpoint: string;
  endpoint: string;
  corner?: string | null;
  base_slack_ns?: number | null;
  compare_slack_ns?: number | null;
  delta_slack_ns?: number | null;
  status:
    | "improved"
    | "regressed"
    | "unchanged"
    | "within_noise"
    | "new_violation"
    | "fixed_violation"
    | "added"
    | "removed"
    | string;
}

export interface AnalogCornerDelta {
  corner_name: string;
  base_passed?: boolean | null;
  compare_passed?: boolean | null;
  metrics: MetricDelta[];
}

export interface ConfigDiffEntry {
  section: "config" | "floorplan" | "project" | string;
  key: string;
  base_value?: string | null;
  compare_value?: string | null;
}

export interface SeedNoiseEstimate {
  sample_count: number;
  run_ids: string[];
  wns_band_ns?: number | null;
  area_band_um2?: number | null;
  wirelength_band_um?: number | null;
  power_band_mw?: number | null;
  method?: string | null;
  confidence_pct?: number | null;
}

export interface RunDiffRequest {
  project_id: string;
  base_run_id: string;
  compare_run_id: string;
}

export interface RunDiffResponse {
  project_id: string;
  base_run_id: string;
  base_label: string;
  base_pdk: string;
  base_backend_id: string;
  compare_run_id: string;
  compare_label: string;
  compare_pdk: string;
  compare_backend_id: string;
  same_sources_fingerprint: boolean;
  digital_metrics?: MetricDelta[];
  corner_timing?: CornerTimingDelta[];
  path_deltas?: PathSlackDelta[];
  analog_corners?: AnalogCornerDelta[];
  config_diffs?: ConfigDiffEntry[];
  seed_noise?: SeedNoiseEstimate | null;
  warnings?: string[];
}

// --- v1.3.0 Contracts (crates/openhighway-core/src/v130.rs) ---

export type FftWindow = "hann" | "blackman_harris" | "rectangular";

export interface WaveformFftRequest {
  waveform_id: string;
  signal_id: string;
  window?: FftWindow;
  time_range?: [number, number] | null;
  sample_count?: number | null;
  fundamental_hz?: number | null;
  max_harmonics?: number;
  remove_dc?: boolean;
  max_points?: number | null;
}

export interface FftHarmonicPeak {
  order: number;
  frequency_hz: number;
  magnitude_dbv: number;
  magnitude_dbc: number;
}

export interface WaveformFftResponse {
  waveform_id: string;
  signal_id: string;
  signal_name: string;
  unit?: string | null;
  window: FftWindow;
  time_range: [number, number];
  sample_count: number;
  sample_rate_hz: number;
  nyquist_hz: number;
  dc_offset: number;
  fundamental_hz?: number | null;
  fundamental_dbv?: number | null;
  snr_db?: number | null;
  sinad_db?: number | null;
  thd_db?: number | null;
  sfdr_db?: number | null;
  enob?: number | null;
  noise_floor_dbv?: number | null;
  harmonics: FftHarmonicPeak[];
  frequencies_hz: number[];
  magnitudes_dbv: number[];
  warnings?: string[];
}

export interface WaveformEyeRequest {
  waveform_id: string;
  signal_id: string;
  unit_interval_s: number;
  span_ui?: number;
  time_range?: [number, number] | null;
  phase_offset_s?: number | null;
  threshold?: number | null;
  max_traces?: number;
  points_per_trace?: number;
}

export interface EyeTrace {
  index: number;
  values: number[];
}

export interface WaveformEyeResponse {
  waveform_id: string;
  signal_id: string;
  signal_name: string;
  unit?: string | null;
  unit_interval_s: number;
  span_ui: number;
  time_range: [number, number];
  phase_offset_s: number;
  threshold: number;
  total_ui_count: number;
  rendered_trace_count: number;
  y_bounds: [number, number];
  x_ui: number[];
  traces: EyeTrace[];
  eye_open: boolean;
  eye_height?: number | null;
  eye_width_s?: number | null;
  eye_width_ui?: number | null;
  jitter_pp_s?: number | null;
  jitter_rms_s?: number | null;
  best_sample_ui?: number | null;
  v_high?: number | null;
  v_low?: number | null;
  rise_time_s?: number | null;
  fall_time_s?: number | null;
  warnings?: string[];
}




