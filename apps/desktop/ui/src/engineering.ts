import type { AnalogSetupConfig } from "./contracts/protocol";

const prefixes = ["f", "p", "n", "µ", "m", "", "k", "M", "G"];

export function measurementUnits(setup?: AnalogSetupConfig | null) {
  const units = new Map(setup?.measurements?.map(m => [m.name.toLowerCase(), m.unit?.trim()]));
  return (name: string, fallback?: string | null) => units.get(name.toLowerCase()) || fallback || "";
}

/** Power with three significant digits, such as 61 µW, 850 nW or 1.24 mW. */
export function power(mw?: number | null) {
  return engineering(mw == null ? mw : +mw.toPrecision(3), "mW");
}

export function engineering(value?: number | null, unit = "") {
  if (value == null || !Number.isFinite(value)) return "—";
  // Convert prefixed inputs (such as power_mw) before choosing a display scale.
  const match = /^([fpnuµmkMG]?)(Hz|V|Vrms|A|W|s|F|H|Ω|Ohm|J|C|S)$/.exec(unit);
  const original = match ? prefixes.indexOf(match[1].replace("u", "µ")) - 5 : 0;
  const exponent = value && (match || (!unit && (Math.abs(value) < 0.001 || Math.abs(value) >= 1000)))
    ? Math.floor(Math.log10(+Math.abs(value).toPrecision(6)) / 3) + original : original;
  const scale = Math.max(-5, Math.min(3, exponent));
  const scaled = +(value * 1000 ** (original - scale)).toPrecision(6);
  const suffix = prefixes[scale + 5] + (match?.[2] ?? unit);
  return String(scaled) + (suffix && suffix !== "°" ? " " : "") + suffix;
}
