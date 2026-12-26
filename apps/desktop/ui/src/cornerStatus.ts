import type { AnalogCornerMetrics } from "./contracts/protocol";

const fixedSupply = (text: string) => /\bfixed\b.*\bsupply\b/i.test(text);

/** The badge of a corner whose result does not say what the corner is meant to say. */
export const warningLabel = (warnings: string[]) =>
  warnings.length > 0 && warnings.every(fixedSupply) ? "Warning · Fixed VDD" : "Warning";

/** Every distinct warning of a sweep, and how many corners have one. */
export function cornerWarnings(corners: AnalogCornerMetrics[]) {
  return {
    warnings: [...new Set(corners.flatMap(c => (c.warnings ?? []).map(w => c.corner_name + " · " + w)))],
    affected: corners.filter(c => c.warnings?.length).length,
  };
}

/** The failed specification of one measurement, such as `dc_gain_db: 52.1 < 60`. */
export const failedSpec = (corner: AnalogCornerMetrics, key: string) => corner.passed ? undefined :
  corner.failed_specs?.find(spec => spec.split(":")[0].trim().toLowerCase() === key.toLowerCase());
