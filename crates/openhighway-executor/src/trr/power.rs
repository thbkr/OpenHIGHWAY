//! The power of the design while it does what a simulation did, and the voltage drop that this causes. The
//! analysis is not part of a run, so its result may be older than the design.

use openhighway_core::{
    ActivityFormat, DynamicPowerResult, PowerBreakdown, ProjectManifest, Result,
};
use openhighway_workspace::{dynamic_power_fingerprint, load_dynamic_power};
use std::path::Path;

use super::page::{Badge, Cell, Page, caution, code, number, quantity, shown, text, verdict};
use crate::dynamic_power::is_low_coverage;

const TITLE: &str = "Dynamic Power & Activity-Weighted IR Drop";

/// The last analysis of dynamic power.
pub(super) struct Power {
    result: DynamicPowerResult,
    /// Whether it is about the design and the activity file as they are now.
    is_current: bool,
}

impl Power {
    /// None if there was no analysis yet. Blocking.
    pub(super) fn load(root: &Path, project: &ProjectManifest) -> Result<Option<Self>> {
        let Some(result) = load_dynamic_power(root, &project.id)? else {
            return Ok(None);
        };
        let saved = result.sources_fingerprint.as_ref();
        // Nobody knows what a result without one is about.
        let is_current =
            saved.is_some() && saved == dynamic_power_fingerprint(root, project)?.as_ref();
        Ok(Some(Self { result, is_current }))
    }

    pub(super) fn write(&self, page: &mut Page) {
        let result = &self.result;
        page.section(TITLE);
        if !self.is_current {
            page.flagged(
                &Badge::warning("Outdated"),
                "The sources, the settings, the results of the flow or the activity file have changed since this analysis. Run it again for the power of the current design.",
            );
        }
        let is_low = is_low(result);
        let low = is_low.then(|| Badge::warning("Low coverage"));
        let format = match result.format {
            ActivityFormat::Vcd => "VCD",
            ActivityFormat::Saif => "SAIF",
        };
        page.badged_facts(&[
            ("Activity file", result.activity_path.clone(), None),
            ("Format", format.into(), None),
            ("Scope", result.scope.clone().unwrap_or_default(), None),
            ("Analyzed time", window(result.time_window_ns), None),
            ("Stage", result.stage.clone().unwrap_or_default(), None),
            ("Engine", result.engine.clone(), None),
            ("Toggle coverage", coverage(result), low),
        ]);

        page.heading("Dynamic vs Static (Vectorless) Power");
        let titles = [
            "Component",
            "#Dynamic",
            "#Static (Vectorless)",
            "#Delta (%)",
        ];
        page.table(
            &titles,
            comparison(&result.dynamic_power, result.static_power.as_ref()),
        );

        let nets = &result.dynamic_ir_drop;
        if !nets.is_empty() {
            page.heading("Dynamic IR Drop (window average)");
            let rows = nets.iter().map(|net| {
                vec![
                    code(&*net.net_name),
                    number(net.supply_v, 2),
                    number(Some(net.worst_drop_mv), 3),
                    number(net.avg_drop_mv, 3),
                    number(net.drop_pct, 2),
                    match net.passed && is_low {
                        true => caution("Pass (low activity)"),
                        false => verdict(net.passed),
                    },
                ]
            });
            let titles = [
                "Net",
                "#Supply (V)",
                "#Worst (mV)",
                "#Average (mV)",
                "#Drop (%)",
                "Within 5 %",
            ];
            page.table(&titles, rows.collect());
            page.note("PDNSim reports the window-average IR drop over the activity interval. It does not measure single-cycle instantaneous peaks.");
        }
        if !result.warnings.is_empty() {
            page.heading("Warnings of the analysis");
            page.list(&result.warnings);
        }
    }
}

fn is_low(result: &DynamicPowerResult) -> bool {
    match (result.annotated_nets, result.total_nets) {
        (Some(annotated), Some(total)) if total > 0 => is_low_coverage(annotated, total),
        // Older versions of OpenSTA only tell it for pins.
        _ => result.toggle_coverage_pct.is_some_and(|pct| pct < 5.0),
    }
}

/// `Window 50–150 ns`
fn window(ns: Option<[f64; 2]>) -> String {
    let Some(ns) = ns else {
        return "Full trace".into();
    };
    // Without what multiples of the time scale lose as binary numbers.
    let [start, end] = ns.map(|ns| (ns * 1e6).round() / 1e6);
    format!("Window {start}–{end} ns")
}

/// `39 / 719 nets (5.42%)`
fn coverage(result: &DynamicPowerResult) -> String {
    let percent = result.toggle_coverage_pct.map(|pct| format!("{pct}%"));
    let nets = result.annotated_nets.zip(result.total_nets);
    match (nets, percent) {
        (Some((annotated, total)), percent) => {
            let percent = percent.map(|pct| format!(" ({pct})")).unwrap_or_default();
            format!("{annotated} / {total} nets{percent}")
        }
        (None, Some(percent)) => format!("{percent} of the pins"),
        (None, None) => "Unknown".into(),
    }
}

fn comparison(dynamic: &PowerBreakdown, fixed: Option<&PowerBreakdown>) -> Vec<Vec<Cell>> {
    type Part = (&'static str, fn(&PowerBreakdown) -> Option<f64>);
    const PARTS: [Part; 4] = [
        ("Internal", |power| power.internal_mw),
        ("Switching", |power| power.switching_mw),
        ("Leakage", |power| power.leakage_mw),
        ("Total", |power| power.total_mw),
    ];
    let rows = PARTS.iter().map(|(name, get)| {
        let (dynamic, fixed) = (get(dynamic), fixed.and_then(get));
        vec![
            text(*name),
            quantity(watts(dynamic)),
            quantity(watts(fixed)),
            quantity(delta(dynamic, fixed)),
        ]
    });
    rows.collect()
}

/// By how many percent the power is higher than the estimate without an activity file.
fn delta(dynamic: Option<f64>, fixed: Option<f64>) -> String {
    let fixed = fixed.filter(|mw| *mw != 0.0);
    let percent = dynamic
        .zip(fixed)
        .map(|(dynamic, fixed)| (dynamic - fixed) / fixed.abs() * 100.0);
    let text = shown(percent, 1);
    match percent.is_some_and(|percent| percent > 0.0) && text != "0.0" {
        true => format!("+{text}"),
        false => text,
    }
}

/// Three significant digits in the unit that fits, such as `61.0 µW`.
fn watts(mw: Option<f64>) -> String {
    const UNITS: [&str; 5] = ["W", "mW", "µW", "nW", "pW"];
    let Some(watts) = mw.map(|mw| mw / 1e3).filter(|watts| watts.is_finite()) else {
        return shown(None, 0);
    };
    if watts == 0.0 {
        return "0 W".into();
    }
    // Of the rounded number, so that 999.9 µW become 1.00 mW.
    let rounded = format!("{watts:.2e}");
    let exponent = rounded.split_once('e').map(|(_, exponent)| exponent);
    let exponent: i32 = exponent.and_then(|e| e.parse().ok()).unwrap_or(0);
    let unit = (2 - exponent)
        .div_euclid(3)
        .clamp(0, UNITS.len() as i32 - 1);
    let digits = (2 - exponent - 3 * unit).clamp(0, 4) as usize;
    let value = watts * 1e3_f64.powi(unit);
    format!("{} {}", shown(Some(value), digits), UNITS[unit as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powers_have_a_unit_that_fits() {
        for (mw, expected) in [
            (1_234_567.0, "1,235 W"),
            (12_345.0, "12.3 W"),
            (999.9, "1.00 W"),
            (999.4, "999 mW"),
            (5.0, "5.00 mW"),
            (0.9999, "1.00 mW"),
            (0.1, "100 µW"),
            (0.061, "61.0 µW"),
            (0.00085, "850 nW"),
            (1e-6, "1.00 nW"),
            (3.21e-9, "3.21 pW"),
            (5e-11, "0.0500 pW"),
            (-0.25, "-250 µW"),
            (0.0, "0 W"),
        ] {
            assert_eq!(watts(Some(mw)), expected, "{mw}");
        }
        assert_eq!(watts(None), "–");
        assert_eq!(watts(Some(f64::NAN)), "–");
    }

    #[test]
    fn differences_have_a_sign() {
        let of = |dynamic, fixed| delta(Some(dynamic), Some(fixed));
        assert_eq!(of(5.0, 3.0), "+66.7");
        assert_eq!(of(3.0, 5.0), "-40.0");
        assert_eq!(of(3.0, 3.0), "0.0");
        assert_eq!(of(3.0001, 3.0), "0.0");
        assert_eq!(of(3.0, 0.0), "–");
        assert_eq!(delta(Some(1.0), None), "–");
        assert_eq!(delta(None, Some(1.0)), "–");
    }

    #[test]
    fn windows_are_short() {
        assert_eq!(window(None), "Full trace");
        assert_eq!(window(Some([50.0, 150.0])), "Window 50–150 ns");
        assert_eq!(window(Some([0.1 + 0.2, 1020.5])), "Window 0.3–1020.5 ns");
    }
}
