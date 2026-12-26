import type { MonteCarloSpecStats } from "./contracts/protocol";

/** Limits further from the samples than this share of their spread are named at the edge instead. */
const near = .25;
const padding = .04;

export type EdgeLimit = { kind: "min" | "max"; limit: number; side: "left" | "right"; margin: number };

/** The range of the samples and of mean ± 3σ. A far limit must not squeeze the bars into thin lines. */
export function histogramScale(stat: MonteCarloSpecStats) {
  const { bins, sigma3_low, sigma3_high, limit_min, limit_max } = stat;
  const low = Math.min(bins[0].low, sigma3_low), high = Math.max(bins.at(-1)!.high, sigma3_high);
  const reach = (high - low) * near;
  let min = low, max = high;
  const lines: number[] = [], edges: EdgeLimit[] = [];
  for (const [kind, limit] of [["min", limit_min], ["max", limit_max]] as const) {
    if (limit == null) continue;
    if (limit < low - reach || limit > high + reach) {
      // How far the worst sample is inside the limit, or outside of it.
      const margin = kind === "min" ? stat.min - limit : limit - stat.max;
      edges.push({ kind, limit, margin, side: limit < low ? "left" : "right" });
    } else {
      lines.push(limit);
      min = Math.min(min, limit);
      max = Math.max(max, limit);
    }
  }
  const pad = (max - min) * padding || Math.abs(max) * padding || 1;
  return { min: min - pad, max: max + pad, lines, edges };
}

/** Rounds to a hundredth of the visible range, which is finer than a tick can be read. */
export function tick(value: number, range: number) {
  const step = 10 ** Math.floor(Math.log10(range / 100));
  return Number.isFinite(step) && step > 0 ? Math.round(value / step) * step : value;
}
