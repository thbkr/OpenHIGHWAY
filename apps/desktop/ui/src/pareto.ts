import type { AnalogCornerMetrics, DigitalMetrics, RunMetrics, SweepPoint } from "./contracts/protocol";

export type Objective = {
  label: string;
  maximize: boolean;
  value: (metrics: RunMetrics) => number | null | undefined;
};

function digital(key: keyof DigitalMetrics, label: string, maximize = false): Objective {
  return { label, maximize, value: m => m.digital?.[key] };
}

function worst(key: keyof AnalogCornerMetrics, label: string, maximize = true): Objective {
  return {
    label, maximize,
    value: m => {
      const values = m.analog_corners.map(c => c[key]).filter((n): n is number => typeof n === "number");
      if (values.length) return (maximize ? Math.min : Math.max)(...values);
    },
  };
}

export const digitalAxes = [
  digital("total_power_mw", "Power (mW)"), digital("fmax_mhz", "Fmax (MHz)", true),
  digital("die_area_um2", "Die area (µm²)"), digital("wns_ns", "WNS (ns)", true),
  digital("total_wirelength_um", "Wire length (µm)"), digital("drc_violations", "DRC"),
  digital("synth_area_um2", "Synth Area (µm²)"), digital("instance_count", "Instances"),
];
export const analogAxes = [
  worst("power_mw", "Max power (mW)", false), worst("dc_gain_db", "Min gain (dB)"),
  worst("ugbw_hz", "Min UGBW (Hz)"), worst("phase_margin_deg", "Min phase margin (°)"),
];

/** Prefer the first pair in display order with both coordinates on the same successful point. */
export function defaultAxes(points: SweepPoint[], objectives: Objective[]) {
  for (let x = 0; x < objectives.length; x++) {
    for (let y = x + 1; y < objectives.length; y++) {
      if (points.some(p => p.status === "succeeded" && p.metrics &&
        Number.isFinite(objectives[x].value(p.metrics)) && Number.isFinite(objectives[y].value(p.metrics)))) return [x, y];
    }
  }
  return [0, 1];
}

export function frontier(points: SweepPoint[], objectives: Objective[]) {
  const candidates = points.flatMap(point => {
    if (point.status !== "succeeded" || !point.metrics || point.metrics.digital?.drc_violations) return [];
    const scores = objectives.map(axis => {
      const n = axis.value(point.metrics!);
      return n == null ? NaN : axis.maximize ? n : -n;
    });
    return scores.every(Number.isFinite) ? [{ index: point.index, scores }] : [];
  });
  return new Set(candidates.filter(({ scores }) => !candidates.some(other =>
    other.scores.every((s, i) => s >= scores[i]) && other.scores.some((s, i) => s > scores[i]),
  )).map(p => p.index));
}
