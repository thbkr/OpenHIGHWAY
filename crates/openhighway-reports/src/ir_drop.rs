//! Reads what the command `analyze_power_grid` of OpenROAD tells about the voltage drop in the supply
//! nets: metrics such as `design_powergrid__drop__worst__net:VPWR__corner:nom_tt_025C_1v80`, and the
//! section `IR report` of a log.

use openhighway_core::IrDropNetSummary;
use serde_json::Value;
use std::collections::BTreeMap;

use crate::round;

/// Largest drop that signoff accepts, in percent of the supply.
const LIMIT_PCT: f64 = 5.0;

/// A net and a corner.
type Key = (String, Option<String>);

/// Everything in volts.
#[derive(Debug, Default, Clone)]
struct Net {
    supply: Option<f64>,
    worst_voltage: Option<f64>,
    worst_drop: Option<f64>,
    average_drop: Option<f64>,
}

/// The drop in all supply nets, as far as it is known.
#[derive(Debug, Default)]
pub(crate) struct IrDrop {
    nets: BTreeMap<Key, Net>,
}

/// The drop in the supply nets as the log of `analyze_power_grid` tells it. `corner` is the name of the corner if
/// the tool was not told one.
pub fn ir_drop_summaries(log: &str, corner: &str) -> Vec<IrDropNetSummary> {
    let mut drop = IrDrop::default();
    drop.add_report(log);
    drop.summaries(|name| match name {
        "default" => corner.into(),
        name => name.into(),
    })
}

impl IrDrop {
    pub(crate) fn is_empty(&self) -> bool {
        self.nets.values().all(|net| net.worst_drop.is_none())
    }

    /// Adds metrics whose names start with `prefix`. ORFS writes `__` in place of `:`.
    pub(crate) fn add_metrics(&mut self, metrics: &Value, prefix: &str) {
        for (name, value) in metrics.as_object().into_iter().flatten() {
            let name = name.strip_prefix(prefix);
            let name = name.and_then(|name| name.strip_prefix("design_powergrid__"));
            let Some(((what, net), value)) = name
                .and_then(|name| {
                    name.split_once("__net:")
                        .or_else(|| name.split_once("__net__"))
                })
                .zip(value.as_f64())
            else {
                continue;
            };
            // The same without a corner is the worst of all corners.
            let Some((net, corner)) = net
                .rsplit_once("__corner:")
                .or_else(|| net.rsplit_once("__corner__"))
            else {
                continue;
            };
            let net = self.nets.entry((net.into(), Some(corner.into())));
            let net = net.or_default();
            match what {
                "voltage__worst" => net.worst_voltage = Some(value),
                "drop__worst" => net.worst_drop = Some(value),
                "drop__average" => net.average_drop = Some(value),
                _ => {}
            }
        }
    }

    /// Adds what the metrics do not have, which are more precise.
    pub(crate) fn add_report(&mut self, report: &str) {
        let mut net = String::new();
        let mut corner = None;
        for line in report.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            let volts = || {
                let number = value.strip_suffix('V').unwrap_or(value).trim();
                number.parse::<f64>().ok().filter(|v| v.is_finite())
            };
            let name = name.trim();
            match name {
                "Net" => (net, corner) = (value.into(), None),
                "Corner" => corner = Some(value.to_string()),
                _ if net.is_empty() => {}
                "Supply voltage" | "Worstcase voltage" | "Worstcase IR drop"
                | "Average IR drop" => {
                    let entry = self.nets.entry((net.clone(), corner.clone())).or_default();
                    let field = match name {
                        "Supply voltage" => &mut entry.supply,
                        "Worstcase voltage" => &mut entry.worst_voltage,
                        "Worstcase IR drop" => &mut entry.worst_drop,
                        _ => &mut entry.average_drop,
                    };
                    *field = field.or_else(volts);
                }
                _ => {}
            }
        }
    }

    /// Power nets first, and the drop of each in percent of the supply. For ground nets, that is the
    /// lowest supply of the same corner.
    pub(crate) fn summaries(&self, corner_name: impl Fn(&str) -> String) -> Vec<IrDropNetSummary> {
        let supplies = self.nets.iter().filter_map(|((_, corner), net)| {
            let supply = net.supply().filter(|supply| *supply > 0.0)?;
            Some((corner, supply))
        });
        let supplies: Vec<(&Option<String>, f64)> = supplies.collect();
        let lowest = |corner: &Option<String>| {
            let own = supplies.iter().filter(|(c, _)| *c == corner);
            own.map(|(_, supply)| *supply).reduce(f64::min)
        };
        let mut summaries = Vec::new();
        for ((name, corner), net) in &self.nets {
            let Some(worst) = net.worst_drop.map(f64::abs) else {
                continue;
            };
            let own = net.supply().filter(|supply| *supply > 0.0);
            let supply = own.or_else(|| lowest(corner));
            let drop_pct = supply.map(|supply| round(worst / supply * 100.0));
            let summary = IrDropNetSummary {
                net_name: name.clone(),
                corner_name: corner.as_deref().map(&corner_name),
                supply_v: supply,
                worst_drop_mv: round(worst * 1e3),
                avg_drop_mv: net.average_drop.map(|drop| round(drop.abs() * 1e3)),
                drop_pct,
                passed: drop_pct.is_none_or(|pct| pct <= LIMIT_PCT),
            };
            summaries.push((own.is_none(), summary));
        }
        summaries.sort_by_key(|(is_ground, _)| *is_ground);
        summaries.into_iter().map(|(_, summary)| summary).collect()
    }
}

impl Net {
    /// 0 for ground nets. Known from the worst voltage, unless a report tells it.
    fn supply(&self) -> Option<f64> {
        let supply = self.supply.or_else(|| {
            let (voltage, drop) = (self.worst_voltage?.abs(), self.worst_drop?.abs());
            // The voltage of a ground net is its drop.
            let is_ground = (voltage - drop).abs() <= voltage * 1e-6;
            Some(if is_ground { 0.0 } else { voltage + drop })
        })?;
        Some((supply * 1e4).round() / 1e4)
    }
}
