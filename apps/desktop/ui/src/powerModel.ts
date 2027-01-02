import type { DynamicPowerRequest, DynamicPowerResult, PowerBreakdown } from "./contracts/protocol";
import { workspacePath } from "./transport/workspace";

export type PowerInputs = Omit<DynamicPowerRequest, "project">;

// Undefined fields still follow the saved result, including when it arrives after editing starts.
export interface PowerDraft {
  activity?: string;
  scope?: string;
  window?: [string, string];
  ir?: boolean;
}

export function powerForm(draft: PowerDraft, result?: DynamicPowerResult) {
  return {
    activity: draft.activity ?? result?.activity_path ?? "",
    scope: draft.scope ?? result?.scope ?? "",
    window: draft.window ?? result?.time_window_ns?.map(String) ?? ["", ""],
    ir: draft.ir ?? !!(result?.engine.includes("pdnsim") || result?.dynamic_ir_drop?.length || result?.heatmap),
  };
}

function activityKey(path: string) {
  try { return workspacePath(path.trim(), true); }
  catch { return path.trim(); } // Allow incomplete paths while typing. Validate on submit.
}

export function changeActivity(draft: PowerDraft, previous: string, activity: string): PowerDraft {
  if (activityKey(previous) === activityKey(activity)) return { ...draft, activity };
  // A new trace invalidates both times and the inferred scope. Keep explicit scope edits and the IR choice.
  return { ...draft, activity, window: ["", ""], scope: draft.scope ?? "" };
}

export function lowActivity({ toggle_coverage_pct, annotated_nets, total_nets }: DynamicPowerResult) {
  return (toggle_coverage_pct != null && toggle_coverage_pct < 5) ||
    (annotated_nets != null && total_nets != null && total_nets >= 20 && annotated_nets <= 2);
}

export function powerInputs(path: string, scope: string, start: string, end: string, ir: boolean, net: string): PowerInputs {
  const activity_path = workspacePath(path.trim());
  if (!/\.(vcd|saif)$/i.test(activity_path)) throw new Error("Choose a .vcd or .saif activity file.");
  const input: PowerInputs = { activity_path, format: /\.saif$/i.test(activity_path) ? "saif" : "vcd", run_dynamic_ir_drop: ir };
  if (scope.trim()) input.scope = scope.trim();
  if (ir && net.trim()) input.supply_net = net.trim();
  if (start || end) {
    const a = Number(start), b = Number(end);
    if (!start.trim() || !end.trim() || !Number.isFinite(a) || !Number.isFinite(b) || a < 0 || b <= a)
      throw new Error("Enter both times in ns, with a nonnegative start and a later end.");
    input.time_window_ns = [a, b];
  }
  return input;
}

const powerDigits = new Intl.NumberFormat("en-US", { maximumSignificantDigits: 3, useGrouping: false });

export function formatPower(mw?: number | null) {
  if (mw == null || !Number.isFinite(mw)) return "—";
  if (mw === 0) return "0 mW";
  const magnitude = Math.abs(mw);
  if (magnitude >= 1000) return powerDigits.format(mw / 1000) + " W";
  if (magnitude >= 1) return powerDigits.format(mw) + " mW";
  if (magnitude >= 1e-3) return powerDigits.format(mw * 1e3) + " µW";
  if (magnitude >= 1e-6) return powerDigits.format(mw * 1e6) + " nW";
  return powerDigits.format(mw * 1e9) + " pW";
}

export function powerRows(dynamic: PowerBreakdown, baseline?: PowerBreakdown | null) {
  const components = ["internal", "switching", "leakage", "total"] as const;
  return components.map(name => {
    const key = (name + "_mw") as keyof PowerBreakdown;
    const value = dynamic[key], reference = baseline?.[key];
    const delta = value == null || !reference ? undefined : 100 * (value - reference) / reference;
    return [name[0].toUpperCase() + name.slice(1), value, reference,
      delta == null ? null : (delta > 0 ? "+" : "") + delta.toFixed(1) + "%"] as const;
  });
}
