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
  macros: MacroReference[];
  floorplan?: FloorplanPlan | null;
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
  power_mw?: number | null;
  passed: boolean;
  custom_specs: Record<string, number>;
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
}

// crates/openhighway-viz-core/src/document.rs
export interface LayoutInfo {
  document_id: string;
  top_cell: string;
  bounds_um: [number, number, number, number];
  layers: LayerInfo[];
  overlay_markers: number;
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
  | { event: "error"; message: string };

// --- v0.2 Contracts (crates/openhighway-core/src/workspace.rs & protocol.rs) ---

export type ExternalViewerKind = "open_road_gui" | "k_layout" | "surfer" | "xschem";

export interface ProjectFileEnvelope {
  format_version: number;
  project: ProjectManifest;
}

export interface OpenedProject {
  path: string;
  project: ProjectManifest;
  runs: RunRecord[];
}

export interface SaveProjectResponse {
  path: string;
  updated_at: string;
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
}

export interface RtlParameterInfo {
  name: string;
  default_value: string;
}

export interface RtlScanRequest {
  paths?: string[];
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
