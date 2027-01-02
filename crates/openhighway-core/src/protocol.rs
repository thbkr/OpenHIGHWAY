use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::{
    BackendInfo, ConfigSchema, FlowGraph, GeneratedConfigBundle, NodeStatus, PdkDescriptor,
    ProjectManifest, RunMetrics, RunRecord,
};

/// Hardware execution/render profile reported to the UI status bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeDeviceClass {
    DiscreteGpu,
    IntegratedGpu,
    CpuFallback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub device_class: ComputeDeviceClass,
    pub adapter_name: String,
    pub graphics_backend: String,
    pub unified_memory: bool,
    pub cpu_logical_cores: usize,
    pub system_memory_mib: u64,
    pub recommended_tile_cache_mib: u64,
}

/// Camera & layer visibility state sent from UI when requesting a rendered layout frame/tile.
/// Large GDSII geometry NEVER crosses the JSON IPC boundary — only compact viewport requests
/// go to Rust, and Rust returns compact RGBA binary buffers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewportRequest {
    pub document_id: String,
    pub width_px: u32,
    pub height_px: u32,
    /// World-space bounding box in micrometers: [min_x, min_y, max_x, max_y].
    pub world_bounds_um: [f64; 4],
    pub visible_layers: Vec<(u16, u16)>,
    pub show_overlays: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayMarker {
    pub id: String,
    pub kind: OverlayKind,
    pub label: String,
    pub bounds_um: [f64; 4],
    pub details: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayKind {
    DrcViolation,
    TimingPath,
    AntennaViolation,
    MacroBoundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogSeverity {
    Info,
    Warning,
    Error,
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogLine {
    pub seq: u64,
    pub timestamp: DateTime<Utc>,
    pub node_id: Option<String>,
    pub severity: LogSeverity,
    pub text: String,
}

/// Commands sent from UI (React/Tauri or Web) to the Rust Core.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum AppCommand {
    ProbeHardware,
    ListBackends,
    ListPdks,
    GetConfigSchema { backend_id: String },
    PreviewGeneratedConfig { project: ProjectManifest },
    PlanFlow { project: ProjectManifest },
    RunFlow {
        project: ProjectManifest,
        /// If set, executes only the minimal subgraph up to this node ID.
        target_node_id: Option<String>,
        /// Optional stage node ID to resume from using an existing predecessor checkpoint (v0.9.0).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_node_id: Option<String>,
        /// Optional inline Tcl ECO commands run right before `from_node_id` (v0.9.0).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        eco_tcl: Option<String>,
        /// Optional workspace-relative updated SDC file applied during incremental stage resume (v0.9.0).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        eco_sdc_path: Option<String>,
    },
    CancelRun { run_id: String },
    ListRuns { project_id: String },
    OpenExternalViewer {
        viewer: ExternalViewerKind,
        artifact_path: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalViewerKind {
    OpenRoadGui,
    KLayout,
    Surfer,
    Xschem,
    Magic,
    VsCode,
}

/// Asynchronous events streamed from the Rust Core to the UI (Tauri events / WebSocket).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AppEvent {
    HardwareProbed { profile: HardwareProfile },
    BackendsListed { backends: Vec<BackendInfo> },
    PdksListed { pdks: Vec<PdkDescriptor> },
    ConfigSchemaLoaded { schema: ConfigSchema },
    ConfigPreviewReady { bundle: GeneratedConfigBundle },
    FlowPlanned { graph: FlowGraph },
    RunStarted { run_id: String, graph: FlowGraph },
    NodeStatusChanged {
        run_id: String,
        node_id: String,
        status: NodeStatus,
    },
    LogBatch { run_id: String, lines: Vec<LogLine> },
    RunMetricsUpdated { run_id: String, metrics: RunMetrics },
    RunFinished { record: RunRecord },
    SweepUpdated { sweep: crate::SweepRecord },
    MonteCarloUpdated { run: crate::MonteCarloRecord },
    RegressionUpdated { run: crate::RegressionRecord },
    AutoTuneUpdated { run: crate::AutoTuneRecord },
    /// Debounced notification from the Rust `notify` workspace watcher when external tools save files (v0.9.0).
    WorkspaceFilesChanged {
        paths: Vec<String>,
        timestamp: DateTime<Utc>,
    },
    Error { message: String },
}
