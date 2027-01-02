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

/** A custom measurement has no standard optimization direction. Show the
 * largest value across corners and default to minimization. */
export function sweepObjectives(points: SweepPoint[]) {
  const names = new Set<string>();
  for (const point of points) {
    for (const corner of point.metrics?.analog_corners ?? []) {
      for (const [key, value] of Object.entries(corner.custom_specs ?? {})) {
        if (Number.isFinite(value)) names.add(key);
      }
    }
  }
  return [...analogAxes, ...[...names].sort().map((key): Objective => ({
    label: key, maximize: false,
    value: metrics => {
      const values = metrics.analog_corners.map(c => c.custom_specs?.[key]).filter(Number.isFinite);
      return values.length ? Math.max(...values) : undefined;
    },
  }))];
}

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

export function failedSpecs(point: SweepPoint, metrics: RunMetrics) {
  const failed = (value: object) =>
    ("specs_passed" in value && value.specs_passed === false) || ("spec_pass" in value && value.spec_pass === false);
  const summary = metrics.extra?.corner_summary as { passed?: boolean; failed_corners?: string[] } | undefined;
  return failed(point) || failed(metrics) || failed(metrics.extra ?? {}) ||
    summary?.passed === false || !!summary?.failed_corners?.length ||
    metrics.analog_corners?.some(c => c.passed === false || c.failed_specs?.length || failed(c));
}

export function frontier(points: SweepPoint[], objectives: Objective[]) {
  const candidates = points.flatMap(point => {
    if (point.status !== "succeeded" || !point.metrics || point.metrics.digital?.drc_violations) return [];
    if (failedSpecs(point, point.metrics)) return [];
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
