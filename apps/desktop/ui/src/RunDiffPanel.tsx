import { RefreshCw, TriangleAlert } from "lucide-react";
import { useEffect, useState, type ReactNode } from "react";
import type { AnalogCornerDelta, MetricDelta, RunDiffResponse, RunRecord, SeedNoiseEstimate } from "./contracts/protocol";
import { DigitalTable } from "./DigitalTable";
import { friendlyError } from "./friendlyError";
import {
  amount, defaultPair, filterFor, filterPaths, measurement, oneSided, pathFilters, percent, runNumbers, sourcesPill, transition, verdict, type PathFilter,
} from "./runDiffModel";
import type { OpenHighwayClient } from "./transport/client";
import "./runDiff.css";

function Pill({ tone, title, children }: { tone: string; title?: string; children: ReactNode }) {
  return <span className={"diff-pill " + tone} title={title}>{children}</span>;
}

type UnitFor = (name: string, fallback?: string | null) => string;

function MetricPill({ row }: { row: MetricDelta }) {
  if (oneSided(row)) return <Pill tone="muted" title="Only one of the runs has this value.">{row.base_value == null ? "Compare only" : "Baseline only"}</Pill>;
  const [label, tone] = verdict(row.verdict);
  return <Pill tone={tone} title={row.noise_band != null ? `Seed noise band ±${amount(row.noise_band, row.unit)} ${row.unit}` : undefined}>{label}</Pill>;
}

function metricRows(rows: MetricDelta[], unitFor?: UnitFor) {
  return rows.map(row => {
    // An analog value carries its unit, because its prefix depends on its size.
    const unit = unitFor ? unitFor(row.key, row.unit) : row.unit, format = unitFor ? measurement : amount;
    const tone = row.verdict === "improved" ? "green" : row.verdict === "regressed" ? "red" : "";
    return [
      <>{row.label}{unit && !unitFor && <small> {unit}</small>}</>, format(row.base_value, unit), format(row.compare_value, unit),
      <span className={tone}>{format(row.delta, unit, true)}</span>, <span className={tone}>{percent(row.delta_pct)}</span>, <MetricPill row={row} />,
    ];
  });
}
const metricColumns = ["Metric", "Baseline", "Compare", "Δ", "Δ%", "Verdict"];

function Section({ title, note, children }: { title: string; note?: ReactNode; children: ReactNode }) {
  return <section aria-label={title}><div className="diff-title"><h3>{title}</h3>{note}</div>{children}</section>;
}

function NoiseBand({ noise, numbers }: { noise: SeedNoiseEstimate; numbers: Map<string, number> }) {
  const bands = [["WNS", noise.wns_band_ns, "ns"], ["Area", noise.area_band_um2, "µm²"],
    ["Wire length", noise.wirelength_band_um, "µm"], ["Power", noise.power_band_mw, "mW"]] as const;
  const names = noise.run_ids.map(id => numbers.has(id) ? "#" + numbers.get(id) : id);
  return <div className="noise-band" role="note">
    <Pill tone="noise" title={"Measured on runs " + names.join(", ")}>Seed noise band (N={noise.sample_count})</Pill>
    {bands.map(([label, value, unit]) => value != null && <span key={label}>{label} <code>±{amount(value, unit)} {unit}</code></span>)}
    <small>Spread of {noise.sample_count} runs with the same settings apart from seeds. A change inside the band is no real gain or loss.</small>
  </div>;
}

function DigitalDiff({ diff }: { diff: RunDiffResponse }) {
  const [filter, show] = useState<PathFilter>("All");
  const { digital_metrics: metrics = [], corner_timing: corners = [], path_deltas: paths = [] } = diff;
  const shown = filterPaths(paths, filter);
  const change = (from?: number | null, to?: number | null, delta?: number | null) => <span className="diff-change">
    {amount(from, "ns")} → {amount(to, "ns")}{delta != null && <b className={delta > 1e-9 ? "green" : delta < -1e-9 ? "red" : "muted"}>{amount(delta, "ns", true)}</b>}
  </span>;
  return <>
    {!!metrics.length && <Section title="PPA & Signoff">
      <DigitalTable title="PPA & Signoff" columns={metricColumns} rows={metricRows(metrics)} />
    </Section>}
    {!!corners.length && <Section title="Multi-Corner STA">
      <DigitalTable title="Timing by corner" columns={["Corner", "Setup WNS (ns)", "Hold WNS (ns)", "Setup TNS (ns)", "Power (mW)", "Verdict"]}
        rows={corners.map(c => {
          const [label, tone] = verdict(c.verdict);
          return [c.corner_name, change(c.base_setup_wns_ns, c.compare_setup_wns_ns, c.delta_setup_wns_ns),
            change(c.base_hold_wns_ns, c.compare_hold_wns_ns, c.delta_hold_wns_ns),
            change(c.base_setup_tns_ns, c.compare_setup_tns_ns, c.delta_setup_tns_ns),
            <span className="diff-change">{amount(c.base_power_mw, "mW")} → {amount(c.compare_power_mw, "mW")}</span>,
            <Pill tone={tone}>{label}</Pill>];
        })} />
    </Section>}
    {!!paths.length && <Section title="Critical Path ΔSlack" note={<div className="diff-filters" role="group" aria-label="Filter paths">
      {pathFilters.map(name => <button key={name} aria-pressed={filter === name} onClick={() => show(name)}>
        {name} <small>{filterPaths(paths, name).length}</small></button>)}
    </div>}>
      {shown.length ? <DigitalTable title="Critical Path ΔSlack" columns={["Startpoint → Endpoint", "Type", "Corner", "Baseline (ns)", "Compare (ns)", "Δ (ns)", "Status"]}
        rows={shown.map(path => {
          const [label, tone] = verdict(path.status);
          const target = filterFor[path.status];
          return [<code className="path-name">{path.startpoint} → {path.endpoint}</code>, <span className="path-type">{path.path_type}</span>, path.corner || "—",
            amount(path.base_slack_ns, "ns"), amount(path.compare_slack_ns, "ns"),
            <span className={tone === "noise" ? "" : tone}>{amount(path.delta_slack_ns, "ns", true)}</span>,
            target ? <button className={"diff-pill " + tone} title={filter === target ? "Show all paths" : "Show only " + target.toLowerCase()}
              onClick={() => show(filter === target ? "All" : target)}>{label}</button> : <Pill tone={tone}>{label}</Pill>];
        })} /> : <p className="empty">No {filter.toLowerCase()} between these runs.</p>}
    </Section>}
  </>;
}

function AnalogDiff({ corners, unitFor }: { corners: AnalogCornerDelta[]; unitFor: UnitFor }) {
  const flips = corners.filter(c => c.base_passed != null && c.compare_passed != null && c.base_passed !== c.compare_passed).length;
  return <Section title="PVT Corners" note={<small>{corners.length} corners · {flips || "none"} with another result</small>}>
    <div className="diff-corners">{corners.map(corner => {
      const [text, tone] = transition(corner.base_passed, corner.compare_passed);
      return <section key={corner.corner_name} className="diff-corner" aria-label={"Corner " + corner.corner_name}>
        <h4><code>{corner.corner_name}</code><Pill tone={tone + (text.includes("→") ? " flip" : "")}>{text}</Pill></h4>
        {corner.metrics.length ? <DigitalTable title={"Metrics of " + corner.corner_name} columns={metricColumns} rows={metricRows(corner.metrics, unitFor)} />
          : <p className="empty">No measurements.</p>}
      </section>;
    })}</div>
  </Section>;
}

const sections: Record<string, string> = { config: "Flow config", floorplan: "Floorplan", project: "Project" };

export function RunDiffPanel({ client, projectId, backend, runs, selected, unitFor }: {
  client: OpenHighwayClient;
  projectId: string;
  /** The active backend. Its runs come first. */
  backend: string;
  /** All runs of the project, oldest first. */
  runs: RunRecord[];
  /** The run in view. */
  selected?: string;
  /** The unit of a custom measurement. */
  unitFor: UnitFor;
}) {
  const [picked, pick] = useState<{ base: string; compare: string }>();
  const exists = (id: string) => runs.some(run => run.run_id === id);
  // A run that is gone after a clean build cannot be compared any more.
  const pair = picked && exists(picked.base) && exists(picked.compare) ? picked : defaultPair(runs, backend, selected);
  const { base, compare } = pair;
  const [result, setResult] = useState<{ key: string; diff?: RunDiffResponse; error?: string }>();
  const [retry, refresh] = useState(0);
  const key = JSON.stringify([projectId, base, compare, retry]);
  useEffect(() => {
    if (!base || !compare) return;
    let active = true;
    client.diffRuns({ project_id: projectId, base_run_id: base, compare_run_id: compare }).then(
      diff => { if (active) setResult({ key, diff }); },
      e => { if (active) setResult({ key, error: friendlyError(e) }); },
    );
    return () => { active = false; };
  }, [client, projectId, base, compare, key]);
  const current = result?.key === key ? result : undefined;
  // Keep the previous tables until the next ones are here, so that the page does not jump.
  const diff = current ? current.diff : result?.diff;
  const numbers = runNumbers(runs);
  const backends = [...new Set([backend, ...runs.map(run => run.backend_id)])].filter(id => runs.some(run => run.backend_id === id));
  const options = (id: string, other?: string) => runs.filter(run => run.backend_id === id).map(run =>
    <option key={run.run_id} value={run.run_id} disabled={run.run_id === other}>
      #{numbers.get(run.run_id)} · {run.pdk} · {run.label}{run.succeeded ? "" : " (failed)"}</option>).reverse();
  const ends = [base, compare].map(id => runs.find(run => run.run_id === id));
  const picker = (label: string, value: string | undefined, other: string | undefined, change: (id: string) => void) =>
    <label>{label}<select aria-label={label} value={value} onChange={e => change(e.target.value)}>
      {backends.length > 1 ? backends.map(id => <optgroup key={id} label={id}>{options(id, other)}</optgroup>) : options(backends[0], other)}
    </select></label>;
  const pill = diff && sourcesPill(diff, ends);
  const mismatch = diff && [
    diff.base_pdk !== diff.compare_pdk && `PDK ${diff.base_pdk} → ${diff.compare_pdk}`,
    diff.base_backend_id !== diff.compare_backend_id && `Backend ${diff.base_backend_id} → ${diff.compare_backend_id}`,
  ].filter(Boolean).join(" · ");
  const configs = diff?.config_diffs ?? [];
  const empty = diff && !diff.digital_metrics?.length && !diff.analog_corners?.length;
  return <div className="run-diff" role="region" aria-label="Run Diff" aria-busy={!current}>
    <div className="diff-head">
      {picker("Baseline Run", base, compare, id => pick({ base: id, compare: compare! }))}
      <button onClick={() => pick({ base: compare!, compare: base! })} title="Exchange baseline and compare run">Swap ⇄</button>
      {picker("Compare Run", compare, base, id => pick({ base: base!, compare: id }))}
      {pill && <Pill tone={pill[1]} title={pill[2]}>{pill[0]}</Pill>}
      <button className="push" aria-label="Refresh run diff" title="Compare the runs again" onClick={() => refresh(n => n + 1)}><RefreshCw /></button>
    </div>
    {current?.error && <div className="error" role="alert">{current.error}</div>}
    {!diff && !current?.error && <p className="empty" role="status">Comparing runs…</p>}
    {diff && <>
      {mismatch && <div className="pdk-notice amber" role="status"><TriangleAlert /> {mismatch}. Most values of these runs cannot be compared directly.</div>}
      {diff.warnings?.map((text, i) => <div className="pdk-notice amber" role="status" key={i}>{text}</div>)}
      {diff.seed_noise && <NoiseBand noise={diff.seed_noise} numbers={numbers} />}
      <DigitalDiff key={projectId} diff={diff} />
      {!!diff.analog_corners?.length && <AnalogDiff corners={diff.analog_corners} unitFor={unitFor} />}
      {empty && <p className="empty">Neither run has metrics to compare.</p>}
      <details className="diff-config" open>
        <summary><h3>Config &amp; Floorplan Diff</h3><small>{configs.length ? configs.length + (configs.length === 1 ? " change" : " changes") : "No changes"}</small></summary>
        {configs.length ? <DigitalTable title="Config & Floorplan Diff" columns={["Section", "Parameter", "Baseline", "Compare"]}
          rows={configs.map(({ section, key, base_value, compare_value }) => [sections[section] ?? section, <code>{key}</code>,
            base_value == null ? <span className="muted">Not set</span> : <code>{base_value}</code>,
            compare_value == null ? <span className="muted">Not set</span> : <code className="changed">{compare_value}</code>])} />
          : <p className="empty">Both runs used the same recorded settings.</p>}
      </details>
    </>}
  </div>;
}
