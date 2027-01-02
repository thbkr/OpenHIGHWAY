//! v0.3.5 shared contracts for:
//! 1. Live LVS Cancellation (`cancel_post_lvs`)
//! 2. Vivado-Style Native Detached Multi-Windows (`open_detached_window`, `list_detached_windows`, `close_detached_window`)

use serde::{Deserialize, Serialize};

// --- 1. LVS Cancellation ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CancelLvsResponse {
    pub cancelled: bool,
}

// --- 2. Detached Multi-Window Panels ---

/// Workbench panels that can be popped out into an independent native window (or browser popup).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetachedPanelKind {
    Sources,
    Config,
    Dashboard,
    Layout,
    Waveforms,
    Sweep,
    Logs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenDetachedWindowRequest {
    pub panel: DetachedPanelKind,
    /// Native window title (e.g. `"Layout — MyChip — OpenHIGHWAY"`).
    pub title: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub project_path: Option<String>,
    /// Optional active file/layout/waveform path to open immediately inside the detached window.
    #[serde(default)]
    pub document_id: Option<String>,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetachedWindowInfo {
    /// Stable Tauri window label (e.g. `"panel-layout"`).
    pub label: String,
    pub panel: DetachedPanelKind,
    pub title: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_window_contract_roundtrips_json() {
        let req = OpenDetachedWindowRequest {
            panel: DetachedPanelKind::Waveforms,
            title: "Waveforms — MyChip".into(),
            project_id: Some("mychip-1".into()),
            project_path: Some("mychip/mychip.ohw".into()),
            document_id: Some("outputs/sim.vcd".into()),
            width: Some(1180.0),
            height: Some(780.0),
        };
        let encoded = serde_json::to_string(&req).unwrap();
        assert!(encoded.contains(r#""panel":"waveforms""#));
        let decoded: OpenDetachedWindowRequest = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.panel, DetachedPanelKind::Waveforms);
        assert_eq!(decoded.document_id.as_deref(), Some("outputs/sim.vcd"));

        let cancel: CancelLvsResponse = serde_json::from_str(r#"{"cancelled":true}"#).unwrap();
        assert!(cancel.cancelled);
    }
}
