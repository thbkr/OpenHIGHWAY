import { signature } from "../runSnapshots";
import type {
  AnalogCornerDelta, AnalogCornerMetrics, ConfigDiffEntry, CornerTimingDelta, DeltaVerdict, DigitalMetrics, MetricDelta,
  PathSlackDelta, RunDiffRequest, RunDiffResponse, RunRecord, SeedNoiseEstimate,
} from "../contracts/protocol";

type Values = Record<string, unknown>;
const exact = 1e-9;
const tidy = (n: number) => +n.toFixed(6);

const digital: [keyof DigitalMetrics, string, string, boolean | undefined][] = [
  ["wns_ns", "Setup WNS", "ns", true], ["hold_wns_ns", "Hold WNS", "ns", true], ["tns_ns", "Setup TNS", "ns", true],
  ["fmax_mhz", "Fmax", "MHz", true], ["die_area_um2", "Die area", "µm²", false], ["synth_area_um2", "Synth cell area", "µm²", false],
  ["utilization_pct", "Utilization", "%", undefined], ["instance_count", "Instances", "", undefined],
  ["sequential_count", "Sequential cells", "", undefined], ["total_wirelength_um", "Wire length", "µm", false],
  ["total_power_mw", "Total power", "mW", false], ["drc_violations", "DRC violations", "", false],
  ["lvs_errors", "LVS errors", "", false], ["antenna_violations", "Antenna violations", "", false],
];
const analog: [keyof AnalogCornerMetrics, string, string, boolean][] = [
  ["dc_gain_db", "DC Gain", "dB", true], ["ugbw_hz", "UGBW", "Hz", true], ["phase_margin_deg", "Phase Margin", "°", true],
  ["gain_margin_db", "Gain Margin", "dB", true], ["power_mw", "Power", "mW", false],
  ["integrated_noise_uvrms", "Integrated Noise", "µVrms", false], ["non_sat_mosfets", "Non-Sat MOSFETs", "", false],
];

function verdict(delta: number, better?: boolean | null, band?: number): DeltaVerdict {
  if (Math.abs(delta) <= exact) return "unchanged";
  if (band != null && Math.abs(delta) <= band + exact) return "within_noise";
  return better == null ? "changed" : delta > 0 === better ? "improved" : "regressed";
}

function metric(key: string, label: string, unit: string, base?: number | null, compare?: number | null, better?: boolean, band?: number): MetricDelta[] {
  if (base == null && compare == null) return [];
  const row = { key, label, unit, base_value: base, compare_value: compare, higher_is_better: better, noise_band: band };
  if (base == null || compare == null) return [{ ...row, verdict: "changed" }];
  const delta = tidy(compare - base);
  return [{ ...row, delta, delta_pct: base ? tidy(100 * delta / Math.abs(base)) : undefined, verdict: verdict(delta, better, band) }];
}

/** The sample runs have no snapshot of their own. Their labels hold the clock period and the seed. */
export function settings(run: RunRecord): Values {
  if (run.config_snapshot) return run.config_snapshot;
  const [, period, seed] = /^([\d.]+) ns(?: · seed (\d+))?$/.exec(run.label) ?? [];
  if (!period) return {};
  return { clock_period_ns: +period, core_utilization: +period > 10 ? 40 : 45, place_density: +period > 9 ? .6 : .65,
    extra_mk_vars: { GPL_RANDOM_SEED: +(seed ?? 1), GRT_SEED: +(seed ?? 1) } };
}

function flatten(value: unknown, path = ""): [string, string][] {
  if (value && typeof value === "object" && !Array.isArray(value))
    return Object.entries(value).flatMap(([key, item]) => flatten(item, path ? path + "." + key : key));
  return value == null ? [] : [[path, typeof value === "string" ? value : JSON.stringify(value)]];
}

function floorplan(run: RunRecord): Values {
  if (run.floorplan_snapshot) return { ...run.floorplan_snapshot };
  const area = run.metrics.digital?.die_area_um2;
  if (!area) return {};
  const side = Math.round(Math.sqrt(area) / 5) * 5;
  return { die_area_um: [0, 0, side, side], core_area_um: [10, 10, side - 10, side - 10] };
}

const seedKey = /seed/i;
function withoutSeeds(run: RunRecord) {
  return signature([run.backend_id, run.pdk, run.target_node_id, run.sim_view, run.sources_fingerprint && !run.config_snapshot,
    flatten(settings(run)).filter(([key]) => !seedKey.test(key))]);
}

// Two-sided 95% Student-t critical values indexed by degrees of freedom minus one.
const t975 = [
  12.706204736, 4.302652730, 3.182446305, 2.776445105, 2.570581836, 2.446911851,
  2.364624252, 2.306004135, 2.262157163, 2.228138852, 2.200985160, 2.178812830,
  2.160368656, 2.144786688, 2.131449546, 2.119905299, 2.109815578, 2.100922040,
  2.093024054, 2.085963447, 2.079613845, 2.073873068, 2.068657610, 2.063898562,
  2.059538553, 2.055529439, 2.051830516, 2.048407142, 2.045229642, 2.042272456,
];

/** Prediction band for the difference between two independent seed runs. */
export function seedBand(samples: number[]) {
  const values = samples.filter(Number.isFinite);
  const n = values.length;
  if (n < 3) return;
  const range = Math.max(...values) - Math.min(...values);
  if (range === 0) return 0;
  const mean = values.reduce((sum, x) => sum + x, 0) / n;
  const df = n - 1;
  const variance = values.reduce((sum, x) => sum + (x - mean) ** 2, 0) / df;
  return Math.max(range, (t975[df - 1] ?? 1.96) * Math.sqrt(2 * variance));
}

function noise(runs: RunRecord[], pair: RunRecord[]): SeedNoiseEstimate | undefined {
  const [base, compare] = pair;
  if (base.pdk !== compare.pdk || base.backend_id !== compare.backend_id || base.backend_id === "spice") return;
  const groups = new Map<string, RunRecord[]>();
  for (const run of runs) {
    if (!run.succeeded || run.pdk !== base.pdk || run.backend_id !== base.backend_id) continue;
    const key = withoutSeeds(run);
    groups.set(key, [...(groups.get(key) ?? []), run]);
  }
  const samples = (group: RunRecord[]) => new Set(group.map(run => signature(settings(run)))).size;
  const usable = [...groups.values()].filter(group => samples(group) >= 3);
  const group = usable.find(group => pair.some(run => group.includes(run))) ?? usable[0];
  if (!group) return;
  const band = (key: keyof DigitalMetrics) => seedBand(group.flatMap(run => run.metrics.digital?.[key] ?? []));
  return { method: "student_t_95", confidence_pct: 95, sample_count: group.length, run_ids: group.map(run => run.run_id), wns_band_ns: band("wns_ns"),
    area_band_um2: band("die_area_um2"), wirelength_band_um: band("total_wirelength_um"), power_band_mw: band("total_power_mw") };
}

function timingCorners(run: RunRecord) {
  const { wns_ns: wns, hold_wns_ns: hold, tns_ns: tns, total_power_mw: power } = run.metrics.digital ?? {};
  if (wns == null || hold == null || tns == null || power == null) return [];
  return [
    { name: "max_ss_100C_1v60", setup: wns, hold: hold + .06, tns, power: power * .83 },
    { name: "nom_tt_025C_1v80", setup: wns + .37, hold: hold + .02, tns: Math.min(0, tns + 4), power },
    { name: "min_ff_n40C_1v95", setup: wns + .69, hold, tns: 0, power: power * 1.2 },
  ];
}

const endpoints = [
  ["setup", "u_decode/rd_q", "u_alu/sum_d", 0], ["setup", "u_decode/op_q[2]", "u_alu/flags_q[0]", .03],
  ["setup", "u_alu/sum_q", "u_regs/data_d", .09], ["setup", "u_regs/rs1_q[4]", "u_alu/operand_q[31]", .14],
  ["setup", "mem_ready", "mem_valid", .2], ["setup", "u_fetch/pc_q[7]", "mem_addr[31]", .26],
  ["hold", "u_fifo/ptr_q", "u_fifo/valid_d", 0], ["hold", "u_regs/we_q", "u_regs/we_sync_q", .012],
] as const;
/** The worst slack is the one in the metrics. The other paths move a little from run to run. */
function slacks(run: RunRecord, index: number) {
  const { wns_ns: wns, hold_wns_ns: hold } = run.metrics.digital ?? {};
  return new Map(endpoints.flatMap(([kind, from, to, offset], i) => {
    const worst = kind === "setup" ? wns : hold;
    if (worst == null || (i === 5 && index % 3 === 0)) return [];
    const drift = offset && .02 * ((index * 7 + i * 3) % 5);
    return [[i, { kind, from, to, slack: tidy(worst + offset + drift) }] as const];
  }));
}

function pathStatus(base: number | undefined, compare: number | undefined, band?: number) {
  if (base == null) return "added";
  if (compare == null) return "removed";
  if (base >= 0 && compare < 0) return "new_violation";
  if (base < 0 && compare >= 0) return "fixed_violation";
  return verdict(compare - base, true, band);
}

export function compareRuns(runs: RunRecord[], { project_id, base_run_id, compare_run_id }: RunDiffRequest): RunDiffResponse {
  const find = (id: string) => {
    const run = runs.find(run => run.run_id === id);
    if (!run) throw new Error("not found: run " + id);
    return run;
  };
  const base = find(base_run_id), compare = find(compare_run_id), pair = [base, compare];
  const seed_noise = noise(runs, pair);
  const warnings: string[] = [];
  const response: RunDiffResponse = {
    project_id, base_run_id, base_label: base.label, base_pdk: base.pdk, base_backend_id: base.backend_id,
    compare_run_id, compare_label: compare.label, compare_pdk: compare.pdk, compare_backend_id: compare.backend_id,
    same_sources_fingerprint: withoutSeeds(base) === withoutSeeds(compare), seed_noise, warnings,
  };
  if (seed_noise && !pair.some(run => seed_noise.run_ids.includes(run.run_id)))
    warnings.push("The seed noise band comes from other runs on the same PDK and backend.");
  if (seed_noise && seed_noise.sample_count < 5)
    warnings.push(`Only ${seed_noise.sample_count} seed-only runs yield a wide 95% interval. Use 5+ seed runs to tighten the band.`);

  if (pair.some(run => run.backend_id !== "spice")) {
    const bands: Partial<Record<keyof DigitalMetrics, number | null>> = {
      wns_ns: seed_noise?.wns_band_ns, die_area_um2: seed_noise?.area_band_um2,
      total_wirelength_um: seed_noise?.wirelength_band_um, total_power_mw: seed_noise?.power_band_mw,
    };
    response.digital_metrics = digital.flatMap(([key, label, unit, better]) =>
      metric(key, label, unit, base.metrics.digital?.[key], compare.metrics.digital?.[key], better, bands[key] ?? undefined));
    const band = seed_noise?.wns_band_ns ?? undefined;
    const [before, after] = pair.map(timingCorners);
    response.corner_timing = before.flatMap((from, i): CornerTimingDelta[] => {
      const to = after[i];
      if (!to) return [];
      const change = (key: "setup" | "hold" | "tns" | "power") => tidy(to[key] - from[key]);
      return [{
        corner_name: from.name, base_setup_wns_ns: tidy(from.setup), compare_setup_wns_ns: tidy(to.setup), delta_setup_wns_ns: change("setup"),
        base_hold_wns_ns: tidy(from.hold), compare_hold_wns_ns: tidy(to.hold), delta_hold_wns_ns: change("hold"),
        base_setup_tns_ns: tidy(from.tns), compare_setup_tns_ns: tidy(to.tns), delta_setup_tns_ns: change("tns"),
        base_power_mw: tidy(from.power), compare_power_mw: tidy(to.power), delta_power_mw: change("power"),
        verdict: verdict(change("setup"), true, band),
      }];
    });
    const [old, next] = pair.map(run => slacks(run, runs.indexOf(run)));
    const order = ["new_violation", "regressed", "added", "removed", "within_noise", "unchanged", "improved", "fixed_violation"];
    response.path_deltas = endpoints.flatMap(([path_type, startpoint, endpoint], i): PathSlackDelta[] => {
      const from = old.get(i)?.slack, to = next.get(i)?.slack;
      if (from == null && to == null) return [];
      return [{ path_type, startpoint, endpoint, corner: path_type === "setup" ? "max_ss_100C_1v60" : "min_ff_n40C_1v95",
        base_slack_ns: from, compare_slack_ns: to, delta_slack_ns: from != null && to != null ? tidy(to - from) : undefined,
        status: pathStatus(from, to, band) }];
    }).sort((a, b) => order.indexOf(a.status) - order.indexOf(b.status) || (a.delta_slack_ns ?? 0) - (b.delta_slack_ns ?? 0));
  }

  if (pair.some(run => run.backend_id === "spice")) {
    const names = new Set(pair.flatMap(run => run.metrics.analog_corners.map(c => c.corner_name)));
    response.analog_corners = [...names].map((corner_name): AnalogCornerDelta => {
      const [from, to] = pair.map(run => run.metrics.analog_corners.find(c => c.corner_name === corner_name));
      const specs = new Set([from, to].flatMap(c => Object.keys(c?.custom_specs ?? {})));
      return { corner_name, base_passed: from?.passed, compare_passed: to?.passed, metrics: [
        ...analog.flatMap(([key, label, unit, better]) =>
          metric(key, label, unit, from?.[key] as number | undefined, to?.[key] as number | undefined, better)),
        ...[...specs].flatMap(name => metric(name, name, "", from?.custom_specs[name], to?.custom_specs[name])),
      ] };
    });
  }

  const project = (run: RunRecord) => ({ pdk: run.pdk, backend_id: run.backend_id, target_node_id: run.target_node_id, sim_view: run.sim_view });
  const sections = { config: settings, floorplan, project } satisfies Record<string, (run: RunRecord) => Values>;
  response.config_diffs = Object.entries(sections).flatMap(([section, read]): ConfigDiffEntry[] => {
    const [from, to] = pair.map(run => Object.fromEntries(flatten(read(run))));
    return [...new Set([...Object.keys(from), ...Object.keys(to)])].sort().filter(key => from[key] !== to[key])
      .map(key => ({ section, key, base_value: from[key], compare_value: to[key] }));
  });
  return response;
}
