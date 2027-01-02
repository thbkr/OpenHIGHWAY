//! OpenHIGHWAY v1.3.0 contracts: Transient Spectral (FFT/ENOB) Analysis and Eye Diagram Analysis.

use serde::{Deserialize, Serialize};

// --- 1. Transient Spectral Analysis (FFT / SNR / SINAD / THD / SFDR / ENOB) ---

/// Windowing function applied to the uniformly resampled transient time series prior to FFT.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FftWindow {
    #[default]
    Hann,
    BlackmanHarris,
    Rectangular,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveformFftRequest {
    /// Workspace-relative waveform path (`.raw`, `.csv`, `.vcd`, `.fst`) or `"demo_waveform"`.
    pub waveform_id: String,
    /// Signal identifier or display name (e.g., `"v(out)"`).
    pub signal_id: String,
    #[serde(default)]
    pub window: FftWindow,
    /// Optional `[t_start_s, t_stop_s]` analysis slice in seconds; defaults to the full transient span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_range: Option<[f64; 2]>,
    /// Optional power-of-2 uniform resampling size (clamped `64..=65536` by backend).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_count: Option<u32>,
    /// Optional forced fundamental frequency in Hz; when omitted, auto-detects the strongest non-DC tone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fundamental_hz: Option<f64>,
    /// Highest harmonic order included in THD calculation (`2..=10`, default `5`).
    #[serde(default = "default_max_harmonics")]
    pub max_harmonics: u32,
    /// Subtract mean DC offset before windowing (default `true`).
    #[serde(default = "default_true")]
    pub remove_dc: bool,
    /// Optional maximum single-sided spectrum points returned for display (`128..=8192`, default `2048`);
    /// all spectral metrics (SNR/SINAD/THD/SFDR/ENOB) are always computed on the full `sample_count`-point FFT.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_points: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FftHarmonicPeak {
    /// Harmonic order (`1` = fundamental, `2..=max_harmonics` = H2..Hk).
    pub order: u32,
    pub frequency_hz: f64,
    /// Single-sided RMS magnitude in dBV (`20 * log10(V_rms)`).
    pub magnitude_dbv: f64,
    /// Magnitude relative to the fundamental (`0.0` for `order == 1`).
    pub magnitude_dbc: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveformFftResponse {
    pub waveform_id: String,
    pub signal_id: String,
    pub signal_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub window: FftWindow,
    pub time_range: [f64; 2],
    /// Power-of-2 FFT size actually used.
    pub sample_count: u32,
    pub sample_rate_hz: f64,
    pub nyquist_hz: f64,
    pub dc_offset: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fundamental_hz: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fundamental_dbv: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snr_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sinad_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thd_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sfdr_db: Option<f64>,
    /// Effective Number of Bits: `(SINAD - 1.76) / 6.02`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enob: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_floor_dbv: Option<f64>,
    #[serde(default)]
    pub harmonics: Vec<FftHarmonicPeak>,
    /// Single-sided frequency bins in Hz (parallel to `magnitudes_dbv`).
    pub frequencies_hz: Vec<f64>,
    /// Single-sided RMS magnitude spectrum in dBV (parallel to `frequencies_hz`).
    pub magnitudes_dbv: Vec<f64>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

// --- 2. Transient Eye Diagram Analyzer ---

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveformEyeRequest {
    /// Workspace-relative waveform path (`.raw`, `.csv`, `.vcd`, `.fst`) or `"demo_waveform"`.
    pub waveform_id: String,
    /// Signal identifier or display name (e.g., `"v(rx_out)"`).
    pub signal_id: String,
    /// Unit interval (bit period) in seconds (must be finite and strictly `> 0.0`).
    pub unit_interval_s: f64,
    /// Horizontal window span in Unit Intervals (clamped `1.0..=2.0`, default `2.0`).
    #[serde(default = "default_span_ui")]
    pub span_ui: f64,
    /// Optional `[t_start_s, t_stop_s]` slice in seconds to skip startup transients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_range: Option<[f64; 2]>,
    /// Optional trigger phase offset in seconds; when omitted, backend auto-aligns crossings so the eye centers cleanly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_offset_s: Option<f64>,
    /// Optional logic mid-threshold in signal units; when omitted, backend estimates `(v_high + v_low) / 2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f64>,
    /// Maximum folded traces returned for rendering (clamped `10..=500`, default `200`).
    #[serde(default = "default_max_eye_traces")]
    pub max_traces: u32,
    /// Uniform samples per folded trace along `x_ui` (clamped `32..=512`, default `128`).
    #[serde(default = "default_points_per_trace")]
    pub points_per_trace: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EyeTrace {
    /// 0-based folded window index.
    pub index: u32,
    /// Uniformly resampled amplitudes parallel to `WaveformEyeResponse::x_ui`.
    pub values: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WaveformEyeResponse {
    pub waveform_id: String,
    pub signal_id: String,
    pub signal_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub unit_interval_s: f64,
    pub span_ui: f64,
    pub time_range: [f64; 2],
    pub phase_offset_s: f64,
    pub threshold: f64,
    /// Total complete UIs analyzed when computing opening and jitter metrics.
    pub total_ui_count: u32,
    /// Number of folded traces included in `traces`.
    pub rendered_trace_count: u32,
    pub y_bounds: [f64; 2],
    /// Shared X coordinates in Unit Intervals (`[0.0, span_ui]`), parallel to every `EyeTrace::values`.
    pub x_ui: Vec<f64>,
    pub traces: Vec<EyeTrace>,
    pub eye_open: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eye_height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eye_width_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eye_width_ui: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter_pp_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jitter_rms_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_sample_ui: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v_high: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v_low: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rise_time_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fall_time_s: Option<f64>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

fn default_true() -> bool {
    true
}

fn default_max_harmonics() -> u32 {
    5
}

fn default_span_ui() -> f64 {
    2.0
}

fn default_max_eye_traces() -> u32 {
    200
}

fn default_points_per_trace() -> u32 {
    128
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_request_defaults_and_response_roundtrip() {
        let req: WaveformFftRequest = serde_json::from_str(
            r#"{"waveform_id":"runs/tran.raw","signal_id":"v(out)"}"#,
        )
        .unwrap();
        assert_eq!(req.window, FftWindow::Hann);
        assert_eq!(req.max_harmonics, 5);
        assert!(req.remove_dc);
        assert!(req.time_range.is_none());

        let resp = WaveformFftResponse {
            waveform_id: "runs/tran.raw".into(),
            signal_id: "v(out)".into(),
            signal_name: "v(out)".into(),
            unit: Some("V".into()),
            window: FftWindow::BlackmanHarris,
            time_range: [0.0, 1e-3],
            sample_count: 1024,
            sample_rate_hz: 1.024e6,
            nyquist_hz: 512e3,
            dc_offset: 0.9,
            fundamental_hz: Some(10e3),
            fundamental_dbv: Some(-3.01),
            snr_db: Some(74.2),
            sinad_db: Some(72.8),
            thd_db: Some(-78.5),
            sfdr_db: Some(81.0),
            enob: Some(11.8),
            noise_floor_dbv: Some(-104.0),
            harmonics: vec![
                FftHarmonicPeak {
                    order: 1,
                    frequency_hz: 10e3,
                    magnitude_dbv: -3.01,
                    magnitude_dbc: 0.0,
                },
                FftHarmonicPeak {
                    order: 2,
                    frequency_hz: 20e3,
                    magnitude_dbv: -84.01,
                    magnitude_dbc: -81.0,
                },
            ],
            frequencies_hz: vec![0.0, 10e3, 20e3],
            magnitudes_dbv: vec![-120.0, -3.01, -84.01],
            warnings: vec![],
        };
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: WaveformFftResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(resp, decoded);
    }

    #[test]
    fn eye_request_defaults_and_response_roundtrip() {
        let req: WaveformEyeRequest = serde_json::from_str(
            r#"{"waveform_id":"runs/serdes.raw","signal_id":"v(rx)","unit_interval_s":1e-9}"#,
        )
        .unwrap();
        assert_eq!(req.span_ui, 2.0);
        assert_eq!(req.max_traces, 200);
        assert_eq!(req.points_per_trace, 128);
        assert!(req.phase_offset_s.is_none());
        assert!(req.threshold.is_none());

        let resp = WaveformEyeResponse {
            waveform_id: "runs/serdes.raw".into(),
            signal_id: "v(rx)".into(),
            signal_name: "v(rx)".into(),
            unit: Some("V".into()),
            unit_interval_s: 1e-9,
            span_ui: 2.0,
            time_range: [1e-9, 100e-9],
            phase_offset_s: 0.25e-9,
            threshold: 0.9,
            total_ui_count: 98,
            rendered_trace_count: 2,
            y_bounds: [0.0, 1.8],
            x_ui: vec![0.0, 1.0, 2.0],
            traces: vec![
                EyeTrace {
                    index: 0,
                    values: vec![0.1, 1.7, 0.2],
                },
                EyeTrace {
                    index: 1,
                    values: vec![1.6, 0.1, 1.7],
                },
            ],
            eye_open: true,
            eye_height: Some(1.35),
            eye_width_s: Some(0.78e-9),
            eye_width_ui: Some(0.78),
            jitter_pp_s: Some(0.11e-9),
            jitter_rms_s: Some(0.028e-9),
            best_sample_ui: Some(1.0),
            v_high: Some(1.72),
            v_low: Some(0.08),
            rise_time_s: Some(0.14e-9),
            fall_time_s: Some(0.13e-9),
            warnings: vec![],
        };
        let json = serde_json::to_string(&resp).unwrap();
        let decoded: WaveformEyeResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(resp, decoded);
    }
}
