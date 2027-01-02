import { engineering } from "./engineering";
import type { MetricDelta, PathSlackDelta, RunDiffResponse, RunRecord, SeedNoiseEstimate } from "./contracts/protocol";

export function seedNoiseText({ confidence_pct, method, sample_count }: SeedNoiseEstimate) {
  const name = confidence_pct == null ? "Seed" : `${confidence_pct}% seed`;
  const label = `${name} noise band (N=${sample_count}, advisory)`;
  const basis = method === "student_t_95" ? " It uses a Student-t prediction interval with the observed range as a minimum." : "";
  const hint = sample_count < 5 ? " Use 5+ seed runs to tighten the band." : "";
  return { label, help: `Empirical advisory threshold from ${sample_count} seed-only runs.${basis}${hint}` };
}

export const pathFilters = ["All", "Regressions", "New Violations", "Fixed"] as const;
export type PathFilter = typeof pathFilters[number];

export function filterPaths(paths: PathSlackDelta[], filter: PathFilter) {
  return filter === "All" ? paths : paths.filter(({ status }) =>
    filter === "Fixed" ? status === "fixed_violation"
      // A new violation is a regression as well.
      : status === "new_violation" || (filter === "Regressions" && status === "regressed"));
}
/** The filter that a status badge in the table leads to. */
export const filterFor: Partial<Record<string, PathFilter>> = {
  regressed: "Regressions", new_violation: "New Violations", fixed_violation: "Fixed",
};

const verdicts: Record<string, [label: string, tone: string]> = {
  improved: ["Improved", "green"], regressed: ["Regressed", "red"], within_noise: ["Within noise", "noise"],
  unchanged: ["Unchanged", "muted"], changed: ["Changed", "blue"], new_violation: ["New violation", "red"],
  fixed_violation: ["Fixed", "green"], added: ["Added", "blue"], removed: ["Removed", "muted"],
};
export function verdict(status: string): readonly [label: string, tone: string] {
  return verdicts[status] ?? [status.replaceAll("_", " "), "muted"];
}

/** Only one of the runs has this value, so there is nothing to compare. */
export function oneSided({ base_value, compare_value }: Pick<MetricDelta, "base_value" | "compare_value">) {
  return (base_value == null) !== (compare_value == null);
}

// Whole numbers of these units need no decimals.
const whole = ["", "count", "µm²", "µm"];
export function amount(value: number | null | undefined, unit: string, signed = false) {
  if (value == null) return "—";
  const size = Math.abs(value);
  const digits = Number.isInteger(value) && whole.includes(unit) ? 0 : unit === "ns" ? 3 : size < 1 ? 3 : size < 1000 ? 2 : 1;
  const text = value.toLocaleString("en-US", { maximumFractionDigits: digits, minimumFractionDigits: unit ? digits : 0 });
  // A tiny change must not read as none.
  const shown = size && !Number(text.replaceAll(",", "")) ? value.toPrecision(2) : text;
  return (signed && value > 0 ? "+" : "") + shown.replace("-", "−");
}
/** Analog values span many decades, so they get a prefix, as in 24 MHz. */
export function measurement(value: number | null | undefined, unit: string, signed = false) {
  if (value == null) return "—";
  return (signed && value > 0 ? "+" : "") + engineering(+value.toPrecision(4), unit).replace("-", "−");
}
export function percent(value: number | null | undefined) {
  if (value == null) return "—";
  const digits = Math.abs(value) < 10 ? 2 : 1;
  return (value > 0 ? "+" : "") + value.toFixed(digits).replace("-", "−") + "%";
}

export function transition(base: boolean | null | undefined, compare: boolean | null | undefined): [text: string, tone: string] {
  const name = (passed: boolean) => passed ? "PASS" : "FAIL";
  if (base == null || compare == null) {
    const only = base ?? compare;
    return [only == null ? "Not simulated" : name(only) + (base == null ? " · Compare only" : " · Baseline only"), "muted"];
  }
  return [base === compare ? name(base) : name(base) + " → " + name(compare), compare ? "green" : "red"];
}

/** The backend answers for sources and settings together, and only when both runs recorded their inputs. */
export function sourcesPill(diff: Pick<RunDiffResponse, "same_sources_fingerprint" | "config_diffs">, runs: (RunRecord | undefined)[]): [text: string, tone: string, title: string] {
  if (diff.same_sources_fingerprint) return ["Same sources", "green", "Both runs used the same sources and the same settings apart from seeds."];
  const settings = diff.config_diffs?.some(({ key }) => !/seed/i.test(key));
  if (!settings && runs.some(run => run && !run.sources_fingerprint)) return ["Sources not recorded", "muted", "At least one of the runs has no record of its inputs, so the sources cannot be compared."];
  return ["Sources or settings changed", "amber", "The RTL, the constraints or a setting other than a seed differs between the runs."];
}

/** Every backend counts its own runs, as in the run history. */
export function runNumbers(runs: RunRecord[]) {
  const counts = new Map<string, number>();
  return new Map(runs.map(run => {
    const number = (counts.get(run.backend_id) ?? 0) + 1;
    counts.set(run.backend_id, number);
    return [run.run_id, number];
  }));
}

/** Compares the run in view with the one before it, as long as nobody picked other runs. */
export function defaultPair(all: RunRecord[], backend: string, selected?: string) {
  const own = all.filter(run => run.backend_id === backend);
  const runs = own.length > 1 ? own : all;
  const at = runs.findIndex(run => run.run_id === selected);
  const compare = at > 0 ? at : at === 0 ? 1 : runs.length - 1;
  return { base: runs[compare - 1]?.run_id, compare: runs[compare]?.run_id };
}
