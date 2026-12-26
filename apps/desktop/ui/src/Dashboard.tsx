import { friendlyError } from "./friendlyError";
import { comparisonRows, reportSource } from "./runSnapshots";
import { Audits, type AuditProps } from "./Audits";
import { TrrReport } from "./TrrReport";
import { useOverlays } from "./LayoutSignoff";
import { timingMarker } from "./signoffCanvas";
import type { SignoffOverlayMarker } from "./contracts/protocol";
import { engineering as measurement, measurementUnits, power as formatPower } from "./engineering";
import { runOutcome } from "./flowHistory";
import { Badge, DigitalTable } from "./DigitalTable";
import { FormalLec, SignoffTables, StaCorners, Tapeout, tapeoutRisks, type DigitalProps } from "./DigitalSignoff";
import { DeviceInspector } from "./DeviceInspector";
import { LvsPanel, type Verification } from "./Verification";
import { useEffect, useState } from "react";
import {
  Activity,
  Box,
  Check,
  ChevronDown,
  CircleCheck,
  CircleX,
  Clock3,
  Cpu,
  Gauge,
  FileChartColumn,
  ArrowLeft,
  RefreshCw,
  TriangleAlert,
  Zap,
} from "lucide-react";
import type { DesignReport, AnalogCornerMetrics, DigitalMetrics, RunMetrics, RunRecord } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { LayoutPreview } from "./Layout";

function fmt(value?: number | null, decimals = 2, signed = false) {
  if (value == null) return "—";
  return (
    (signed && value > 0 ? "+" : "") +
    value.toLocaleString("en-US", {
      minimumFractionDigits: decimals,
      maximumFractionDigits: decimals,
    })
  );
}
const checks = [
  ["DRC", "drc_violations"],
  ["LVS", "lvs_errors"],
  ["Antenna", "antenna_violations"],
] as const;

function hasSynthesis(data: DigitalMetrics) {
  return data.synth_area_um2 != null || data.instance_count != null || data.sequential_count != null;
}

export function powerBasis(backend: string, corners?: DesignReport["sta_corners"], total?: number | null) {
  const matches = corners?.filter(c => total != null && c.total_power_mw != null &&
    Math.abs(c.total_power_mw - total) <= 1e-6 * Math.max(Math.abs(total), 1));
  if (matches?.length === 1) return "STA corner · " + matches[0].corner_name;
  return backend === "librelane" ? "Single STA corner · default or fallback" : "Stage power report";
}

function Summary({ data, backend }: { data: DigitalMetrics; backend: string }) {
  const [power, powerUnit = "mW"] = formatPower(data.total_power_mw).split(" ");
  const cards = [
    [Box, "Synth Cell Area (µm²)", fmt(data.synth_area_um2), "", "purple"],
    [Cpu, "Instances", fmt(data.instance_count, 0), "", "blue"],
    [Activity, "Sequential (FFs)", fmt(data.sequential_count, 0), "", "cyan"],
    [Box, "Die area", fmt(data.die_area_um2, 0), "µm²", "purple"],
    [Cpu, "Utilization", fmt(data.utilization_pct, 1), "%", "blue"],
    [
      Clock3,
      "WNS / TNS",
      fmt(data.wns_ns, 2, true) + " / " + fmt(data.tns_ns),
      "ns",
      data.wns_ns == null || data.tns_ns == null ? "" : data.wns_ns < 0 || data.tns_ns < 0 ? "red" : "green",
    ],
    [Gauge, "Fmax", fmt(data.fmax_mhz, 1), "MHz", "cyan"],
    [Zap, "Total power", power, powerUnit, "amber"],
  ] as const;
  const synthOnly = hasSynthesis(data) && [data.die_area_um2, data.utilization_pct, data.wns_ns,
    data.tns_ns, data.fmax_mhz, data.total_power_mw].every(n => n == null);
  return (
    <div className={synthOnly ? "metrics synthesis" : "metrics"}>
      {(synthOnly ? cards.slice(0, 3) : cards).map(([Icon, label, value, unit, color]) => (
        <div className="panel metric" key={label}>
          <span>
            <Icon className={color} />
            {label}
          </span>
          <strong className={label === "WNS / TNS" ? color : ""}>
            {value} <small>{unit}</small>
          </strong>
          {label === "Total power" && <small className="power-basis">
            {backend === "librelane" ? "Worst STA corner" : "Latest reporting stage"}
          </small>}
        </div>
      ))}
    </div>
  );
}

const series = [
  ["wns_ns", "Setup WNS", "#a38bff"],
  ["hold_wns_ns", "Hold WNS", "#45d6c1"],
] as const;
function Trend({
  records,
  select,
  selected,
}: {
  records: RunRecord[];
  select: (i: number) => void;
  selected: number;
}) {
  const [hover, setHover] = useState<number>();
  const [hidden, setHidden] = useState<string>();
  const x = (i: number) => (records.length === 1 ? 50 : (i * 100) / (records.length - 1));
  const values = records.flatMap(({ metrics }) => series.map(([key]) => metrics.digital?.[key]));
  const extent = values.reduce<number>((max, value) => Math.max(max, Math.abs(value ?? 0)), 0.4);
  const limit = Math.ceil(extent * 5) / 5;
  const y = (v: number) => 50 - (v / limit) * 50;
  const active = hover ?? selected;
  return (
    <div className="panel trend">
      <div className="panel-title">
        Timing trend <small>ns</small>
        <div className="spacer" />
        {series.map(([key, title, color]) => (
          <button
            key={key}
            aria-pressed={hidden !== key}
            onClick={() => setHidden(hidden === key ? undefined : key)}
          >
            <i style={{ background: color }} />
            {title}
          </button>
        ))}
      </div>
      {!values.some((v) => v != null) ? (
        <p className="empty">No timing results yet.</p>
      ) : (
        <div className="plot" onMouseLeave={() => setHover(undefined)}>
          {[limit, limit / 2, 0, -limit / 2, -limit].map((tick) => (
            <div
              className={"gridline " + (tick === 0 ? "zero" : "")}
              key={tick}
              style={{ top: y(tick) + "%" }}
            >
              <code>{tick.toFixed(1)}</code>
            </div>
          ))}
          <svg width="100%" height="100%" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
            {series.map(([key, , color]) => {
              if (hidden === key) return null;
              const path = records.map(({ metrics }, i) => {
                const value = metrics.digital?.[key];
                if (value == null) return "";
                const command = records[i - 1]?.metrics.digital?.[key] == null ? "M" : "L";
                return command + x(i) + "," + y(value);
              });
              return (
                <path
                  key={key}
                  d={path.join(" ")}
                  fill="none"
                  stroke={color}
                  vectorEffect="non-scaling-stroke"
                  strokeWidth="2.1"
                  strokeLinejoin="round"
                />
              );
            })}
          </svg>
          {records.map(({ run_id, metrics: { digital } }, i) => (
            <button
              key={run_id}
              className="plot-point"
              style={{ left: x(i) + "%", width: Math.min(10.5, 100 / records.length) + "%" }}
              aria-label={"View run " + run_id}
              onFocus={() => setHover(i)}
              onBlur={() => setHover(undefined)}
              onMouseEnter={() => setHover(i)}
              onClick={() => select(i)}
            >
              {series.map(
                ([key, , color]) =>
                  hidden !== key &&
                  digital?.[key] != null && <i key={key} style={{ top: y(digital[key]) + "%", color }} />,
              )}
              {i % Math.ceil(records.length / 10) === 0 && (
                <code className={active === i ? "purple" : ""}>#{i + 1}</code>
              )}
            </button>
          ))}
          {hover != null && records[hover] && (
            <div className="tooltip" style={{ left: Math.min(x(hover), 70) + "%" }}>
              Run #{hover + 1} · {records[hover].pdk} · {records[hover].label}
              {series.map(([key, label, color]) => (
                <div key={key} style={{ color }}>
                  {label} {fmt(records[hover].metrics.digital?.[key])} ns
                </div>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

function Status({ pass }: { pass: boolean }) {
  return pass ? (
    <span className="green">
      <CircleCheck /> Pass
    </span>
  ) : (
    <span className="red">
      <CircleX /> Fail
    </span>
  );
}

// Backend-specific entries in RunMetrics.extra.
type Signoff = {
  route_drc: number | null;
  magic_drc: number | null;
  klayout_drc: number | null;
  lvs_errors: number | null;
  lvs_result: string | null;
};

type CornerSummary = {
  corners: number;
  passed: boolean;
  failed_corners: string[];
  ranges: Record<string, { min: number; min_corner: string; max: number; max_corner: string }>;
};

function SignoffChecks({ data }: { data: Signoff }) {
  const results = [
    ["Routing DRC", data.route_drc],
    ["Magic DRC", data.magic_drc],
    ["KLayout DRC", data.klayout_drc],
    ["Netgen LVS", data.lvs_errors],
  ] as const;
  return (
    <section aria-label="LibreLane signoff" className="panel signoff">
      {results.map(([name, count]) => (
        <div key={name}>
          {name}{" "}
          <strong className={count == null ? "muted" : count === 0 ? "green" : "red"}>
            {fmt(count, 0)}
          </strong>
        </div>
      ))}
      {data.lvs_result && <small>{data.lvs_result}</small>}
    </section>
  );
}

const measurements = [
  ["dc_gain_db", "DC gain", "dB"],
  ["ugbw_hz", "UGBW", "Hz"],
  ["phase_margin_deg", "Phase margin", "°"],
  ["power_mw", "Power", "mW"],
] as const;

function CornerOverview({ summary, unitFor }: { summary: CornerSummary; unitFor: ReturnType<typeof measurementUnits> }) {
  const { corners, passed, failed_corners, ranges } = summary;
  const custom = Object.keys(ranges).filter((key) => !measurements.some(([name]) => name === key));
  const fields = [
    ...measurements.filter(([key]) => ranges[key]),
    ...custom.map((key) => [key, key, unitFor(key)] as const),
  ];
  return (
    <section className="corner-summary">
      <h3>
        Corner summary
        <Status pass={passed} />
        <small>{corners - failed_corners.length} of {corners} passed</small>
        {failed_corners.length > 0 && <small className="red">Failed · {failed_corners.join(", ")}</small>}
      </h3>
      <div className="ranges">
        {fields.map(([key, label, unit]) => {
          const range = ranges[key];
          return (
            <div key={key} className="panel range">
              <h3>{label}</h3>
              {(["min", "max"] as const).map((bound) => (
                <div key={bound}>
                  <small>{bound}</small>
                  <strong>{measurement(range[bound], unit)}</strong>
                  <code>{range[`${bound}_corner`]}</code>
                </div>
              ))}
            </div>
          );
        })}
      </div>
    </section>
  );
}

function CornerMatrix({ corners, unitFor }: { corners: AnalogCornerMetrics[]; unitFor: ReturnType<typeof measurementUnits> }) {
  const optional = [
    ["gain_margin_db", "Gain Margin (dB)", ""], ["integrated_noise_uvrms", "Noise (µVrms)", "µVrms"],
    ["non_sat_mosfets", "Non-Sat", ""],
  ] as const;
  const visible = [...measurements, ...optional.filter(([key]) => corners.some(c => c[key] != null))];
  const custom = [...new Set(corners.flatMap((c) => Object.keys(c.custom_specs)))].sort();
  return (
    <table aria-label="PVT corner matrix">
      <thead>
        <tr>
          <th>Corner</th>
          <th>Status</th>
          <th>Process</th>
          <th>Voltage</th>
          <th>Temp.</th>
          {visible.map(([key, label]) => <th key={key}>{label}</th>)}
          {custom.map((key) => <th key={key}>{key}</th>)}
        </tr>
      </thead>
      <tbody>
        {corners.map((c) => (
          <tr key={c.corner_name}>
            <td data-label="Corner">{c.corner_name}</td>
            <td data-label="Status"><Status pass={c.passed} /></td>
            <td data-label="Process">{c.process}</td>
            <td data-label="Voltage">{measurement(c.voltage_v, "V")}</td>
            <td data-label="Temp.">{measurement(c.temperature_c, "°C")}</td>
            {visible.map(([key, label, unit]) => <td key={key} data-label={label}>{measurement(c[key], unit)}</td>)}
            {custom.map((key) => <td key={key} data-label={key}>{measurement(c.custom_specs[key], unitFor(key))}</td>)}
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function Dashboard({
  synthReady, gdsReady, restore, outdated, sources, run, runDisabled,
  physical, jump, generate, probe,
  lvs, lvsEnabled, lvsProgress,
  client,
  open,
  analog,
  documentId,
  project, locked, lec, progress, command, openReport,
  reportRevision, partial,
  runs, outcomes, activeRun,
  metrics,
  selected,
  selectRun,
  live,
}: Pick<Verification, "lvs"> & DigitalProps & AuditProps & {
  probe: (marker: SignoffOverlayMarker) => void;
  physical?: React.ReactNode;
  synthReady: boolean;
  gdsReady: boolean;
  outdated: boolean;
  /** The stage at which the latest run stopped, when it was not a full run. */
  partial?: string;
  restore: (record: RunRecord) => void;
  sources: () => void;
  run: () => void;
  runDisabled: boolean;
  lvsEnabled: boolean;
  lvsProgress?: string;
  client: OpenHighwayClient;
  documentId: string;
  open: (path?: string) => void;
  analog: boolean;
  reportRevision: number;
  outcomes: Map<string, ReturnType<typeof runOutcome>>;
  runs: RunRecord[];
  metrics?: RunMetrics;
  selected?: RunRecord;
  activeRun?: RunRecord;
  selectRun: (id?: string) => void;
  live: boolean;
}) {
  const { name: projectName, id: projectId } = project;
  const digital = project.domain !== "analog";
  const [filter, setFilter] = useState("");
  const [sort, setSort] = useState("newest");
  const [pvt, setPvt] = useState(analog);
  const [details, showReport] = useState(false);
  const unitFor = measurementUnits(project.analog_setup);
  const source = reportSource(runs, selected, live);
  const [sta, setSta] = useState<DesignReport["sta_corners"]>();
  const [reportError, failReport] = useState("");
  useEffect(() => {
    if (!pvt || analog) return;
    let active = true;
    setSta(undefined);
    failReport("");
    client.getDesignReport(projectId, source.runId).then(
      report => { if (active) setSta(report.sta_corners ?? []); },
      e => { if (active) failReport(friendlyError(e)); },
    );
    return () => { active = false; };
  }, [client, projectId, source.runId, pvt, analog, live, reportRevision]);
  const index = runs.findIndex((r) => r.run_id === selected?.run_id);
  if (details && digital) return <ReportPanel client={client} projectId={projectId} source={source} run={index + 1}
    probe={probe} revision={reportRevision} live={live} back={() => showReport(false)} />;
  const audits = digital && <Audits key={reportRevision} {...{ project, client, locked, jump, generate }} />;
  const select = (i: number) => selectRun(runs[i]?.run_id);
  const latest = selected === activeRun;
  const missing = !live && !activeRun;
  const lastGood = activeRun && !activeRun.succeeded && !live && latest && !outcomes.get(activeRun.run_id)?.stopped ?
    runs.map((r, i) => ({ r, i })).filter(({ r }) => r.pdk === activeRun.pdk && r.succeeded).at(-1) : undefined;
  const reviewingOther = selected && selected.pdk !== project.pdk;
  const result = latest ? lvs?.result : undefined;
  const data = metrics?.digital ?? {};
  const corners = metrics?.analog_corners ?? [];
  const signoff = metrics?.extra.signoff as Signoff | undefined;
  const summary = metrics?.extra.corner_summary as CornerSummary | undefined;
  const synthesis = !analog && !documentId && hasSynthesis(data);
  const compact = synthesis && !runs.some(r => series.some(([key]) => r.metrics.digital?.[key] != null));
  const rows = comparisonRows(runs, filter, sort);
  function rowKey(e: React.KeyboardEvent<HTMLTableRowElement>, i: number) {
    const row = e.currentTarget;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const next = e.key === "ArrowDown" ? row.nextElementSibling : row.previousElementSibling;
      (next as HTMLElement | null)?.focus();
    } else if ((e.key === "Enter" || e.key === " ") && e.target === row) {
      // The buttons inside the row handle these keys themselves.
      e.preventDefault();
      select(i);
    }
  }
  const count = !pvt ? runs.length : analog ? corners.length : sta?.length ?? 0;
  return (
    <div className={analog ? "dashboard analog" : compact ? "dashboard compact" : "dashboard"}>
      <div className="dash-head">
        <h2>Run overview</h2>
        {outdated && latest && !live && <span className="pdk-pill amber" title="Inputs changed since the latest run">Outdated</span>}
        {selected?.target_node_id && <span className="purple">Partial ({selected.target_node_id})</span>}
        {lastGood && <div className="amber">Latest run failed · <button onClick={() => select(lastGood.i)}>
          View last successful run (#{lastGood.i + 1})</button></div>}
        <span className="pdk-pill">{selected?.pdk ?? project.pdk}</span>
        <label className="selector">
          <Activity />
          <select
            aria-label="Review run"
            title={selected?.run_id}
            value={index}
            disabled={!runs.length}
            onChange={(e) => select(+e.target.value)}
          >
            {live && <option value={-1}>Live run</option>}
            {missing && <option value={-1}>No runs for {project.pdk} yet</option>}
            {runs
              .map((r, i) => (
                <option value={i} key={r.run_id}>
                  Run #{i + 1} · {r.pdk} · {r.label}
                </option>
              ))
              .reverse()}
          </select>
          <ChevronDown />
        </label>
        {digital && <button className="report-link" onClick={() => showReport(true)}>
          <FileChartColumn />Design Report
        </button>}
        {digital && <Tapeout enabled={gdsReady} risks={tapeoutRisks(outdated, partial)} {...{ project, client, locked }} />}
        <TrrReport {...{ project, client, locked }} />
        {client.mode === "mock" && <small>Sample data</small>}
        {!analog && (
          <div className="checks">
            {checks.map(([label, key]) => key === "lvs_errors" && result ?
              <span key={key} title={result.detail} className={!result.supported ? "muted" : result.passed ? "green" : "red"}>
                LVS {result.supported ? result.error_count : "N/A"}
              </span> : (
              <span key={key} className={data[key] === 0 ? "green" : data[key] == null ? "amber" : "red"}>
                {data[key] == null ? null : data[key] === 0 ? <Check /> : <CircleX />} {label}{" "}
                {fmt(data[key], 0)}
              </span>
            ))}
            {lvs?.busy ? <button className="red" disabled={lvs.cancelling} onClick={lvs.cancel}>
              {lvs.cancelling ? "Cancelling…" : "Cancel LVS"}
            </button> : lvs && <button disabled={!lvsEnabled} title="Check the latest 6_final.gds"
              onClick={() => { if (!latest) selectRun(undefined); void lvs.run(); }}>
              Run LVS
            </button>}
          </div>
        )}
        {reviewingOther ? <div className="pdk-notice amber" role="status">
          Viewing {selected.pdk} run (active PDK: {project.pdk})
          <button className="purple" onClick={() => selectRun(undefined)}>Return to {project.pdk}</button>
        </div> : missing && (!!runs.length || analog) && <div className="pdk-notice amber" role="status">
          No runs for {project.pdk} yet — click {analog ? "Run PVT" : "Run to GDSII"}{runs.length ? ", or pick a previous run below" : ""}
        </div>}
      </div>
      {analog ? (
        <>
          {digital && <FormalLec enabled={synthReady} {...{ lec, locked, progress, command, openReport }} />}
          {audits}
          {summary && <CornerOverview summary={summary} unitFor={unitFor} />}
        </>
      ) : (
        <>
          <div className="digital-summary">
            {lvs?.busy && <div role="status" className="lvs-progress">
              <progress aria-label="LVS in progress" /> {lvsProgress || "Starting LVS…"}
            </div>}
            {latest && <LvsPanel lvs={lvs} />}
            {digital && <FormalLec enabled={synthReady} {...{ lec, locked, progress, command, openReport }} />}
            {audits}
            {missing && !selected ? <section className="panel onboarding">
              <h3>Start your first run</h3>
              <button onClick={sources}>Add sources in Sources</button>
              <button className="primary" aria-label="Start first flow" disabled={runDisabled} onClick={run}>Run to GDSII</button>
            </section> : <Summary data={data} backend={project.backend_id} />}
            {signoff && <SignoffChecks data={signoff} />}
          </div>
          {compact ? <button className="panel inspect-link" onClick={() => open("1_synth")}>
            <Cpu />Open Synthesis Netlist Inspector
          </button> : <div className="charts">
            <Trend records={runs} selected={index} select={select} />
            <LayoutPreview
              key={selected?.run_id}
              client={client}
              documentId={documentId}
              open={() => open()}
            />
          </div>}
        </>
      )}
      <div className="panel comparison">
        <div className="panel-title">
          {analog ? (
            <h3>PVT corner matrix</h3>
          ) : (
            <>
              <button aria-pressed={!pvt} onClick={() => setPvt(false)}>
                Run comparison
              </button>
              <button aria-pressed={pvt} onClick={() => setPvt(true)}>
                PVT corners
              </button>
            </>
          )}
          {!pvt && !!runs.length && <>
            <input type="search" aria-label="Filter runs" placeholder="Filter runs…" value={filter}
              onChange={e => setFilter(e.target.value)} />
            <select aria-label="Sort runs" value={sort} onChange={e => setSort(e.target.value)}>
              <option value="newest">Newest first</option><option value="oldest">Oldest first</option>
              <option value="pdk">PDK</option><option value="wns">Best WNS</option>
            </select>
          </>}
          <small className="push">
            {projectName} · {count} {pvt ? "corner" : "run"}
            {count !== 1 && "s"}
          </small>
        </div>
        {pvt && !analog ? <>
          <h3>Multi-Corner STA · {source.runId ? "Run #" + (index + 1) : "Latest project artifacts"}</h3>
          {source.missing && <ReportNotice run={source.missing} />}
          {reportError ? <p className="amber">STA corners unavailable · {reportError}</p>
            : sta ? <StaCorners corners={sta} /> : <p role="status">Reading STA corners…</p>}
        </> : <div className="table-wrap">
          {pvt ? (
            <CornerMatrix corners={corners} unitFor={unitFor} />
          ) : (
            <table>
              <thead>
                <tr>
                  {[
                    "Run",
                    "Label",
                    "Instances",
                    "FFs",
                    "Cell Area (µm²)",
                    "Die / Synth (µm²)",
                    "Utilization",
                    "WNS (ns)",
                    "TNS (ns)",
                    "Fmax (MHz)",
                    "Power",
                    "Status",
                  ].map((t) => (
                    <th key={t}>{t}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {rows.map(({ run, i }) => {
                    const { run_id, label, metrics, succeeded } = run;
                    const cancelled = (outcomes.get(run_id) ?? runOutcome(run)).stopped;
                    const d = metrics.digital ?? {};
                    const violations = checks.some(([, key]) => (d[key] ?? 0) > 0) ||
                      (d.wns_ns ?? 0) < 0 || (d.hold_wns_ns ?? 0) < 0;
                    return (
                      <tr key={run_id} className={index === i ? "current" : ""} aria-current={index === i || undefined}
                        tabIndex={0} onKeyDown={e => rowKey(e, i)} onClick={() => select(i)}>
                        <td>
                          <button title={run_id} tabIndex={-1}>
                            #{i + 1}
                          </button>
                        </td>
                        <td className="snapshot">
                          <span className="pdk-pill">{run.pdk}</span> <span>{label}</span>
                          {run.target_node_id && <strong className="purple"> Partial ({run.target_node_id})</strong>}
                          <time dateTime={run.started_at} title={run.started_at}>{new Date(run.started_at).toLocaleString()}</time>
                          {run.config_snapshot && <>
                            <code title={JSON.stringify(run.config_snapshot)}>{Object.entries(run.config_snapshot)
                              .map(([k, v]) => k + " = " + JSON.stringify(v)).join(" · ") || "Backend defaults"}</code>
                            <button disabled={locked} onClick={e => { e.stopPropagation(); restore(run); }}>Restore Settings</button>
                          </>}
                        </td>
                        <td>{fmt(d.instance_count, 0)}</td>
                        <td>{fmt(d.sequential_count, 0)}</td>
                        <td>{fmt(d.synth_area_um2)}</td>
                        <td title={d.die_area_um2 == null ? "Synth Cell Area" : "Die Area"}>{fmt(d.die_area_um2 ?? d.synth_area_um2)}</td>
                        <td>
                          {fmt(d.utilization_pct, 1)}
                          {d.utilization_pct != null && "%"}
                        </td>
                        <td className={d.wns_ns == null ? "" : d.wns_ns < 0 ? "red" : "green"}>
                          {fmt(d.wns_ns, 2, true)}
                        </td>
                        <td>{fmt(d.tns_ns)}</td>
                        <td>{fmt(d.fmax_mhz, 1)}</td>
                        <td>{formatPower(d.total_power_mw)}</td>
                        <td>
                          {cancelled ? <Badge status="Cancelled" /> : succeeded && violations ? (
                            <span className="amber"><TriangleAlert /> Warning</span>
                          ) : (
                            <Status pass={succeeded} />
                          )}
                        </td>
                      </tr>
                    );
                  })}
              </tbody>
            </table>
          )}
          {!pvt && !!count && !rows.length && <p className="empty">No matching runs.</p>}
          {!count && <p className="empty">{pvt ? "No corner data." : "Completed runs will appear here."}</p>}
        </div>}
      </div>
      {physical}
      {analog && <DeviceInspector {...{ client, projectId, live }} revision={reportRevision}
        hasResults={corners.length > 0 || runs.some(r => r.backend_id === "spice" && (r.succeeded || r.metrics.analog_corners?.length > 0))} />}
    </div>
  );
}

function ReportNotice({ run }: { run: number }) {
  return <p className="pdk-notice amber" role="status">
    <TriangleAlert />Showing latest project report — no archived report for Run #{run}
  </p>;
}

function ReportPanel({ client, projectId, source, run, revision, live, back, probe }: {
  source: ReturnType<typeof reportSource>;
  /** The number of the run under review, from 1. */
  run: number;
  probe: (marker: SignoffOverlayMarker) => void;
  client: OpenHighwayClient;
  projectId: string;
  revision: number;
  live: boolean;
  back: () => void;
}) {
  const [report, setReport] = useState<DesignReport>();
  const [error, fail] = useState("");
  const [retry, refresh] = useState(0);
  const [limit, setLimit] = useState(10);
  useEffect(() => {
    let active = true;
    fail("");
    setReport(undefined);
    client.getDesignReport(projectId, source.runId).then(
      data => { if (active) setReport(data); },
      e => { if (active) fail(friendlyError(e)); },
    );
    return () => { active = false; };
  }, [client, projectId, source.runId, revision, live, retry]);

  const overlays = useOverlays(client, projectId, retry + revision);
  const paths = report?.critical_paths.slice(0, limit || undefined) ?? [];
  // The markers belong to the latest layout, so an archived report must not point at them.
  const markers = source.runId ? [] : overlays.data?.markers ?? [];
  const probes = paths.map(path => timingMarker(path, markers));
  const violations = markers.filter(m => m.kind === "drc_violation" || m.kind === "antenna_violation");
  const hasCorners = report?.critical_paths.some(p => !!p.corner);
  const power = report?.power;
  const parts = [
    ["Internal", power?.internal_mw, "var(--accent)"],
    ["Switching", power?.switching_mw, "var(--mint)"],
    ["Leakage", power?.leakage_mw, "var(--amber)"],
  ] as const;
  const sum = parts.reduce((total, [, value]) => total + (value ?? 0), 0);
  const total = power?.total_mw ?? (parts.every(([, value]) => value != null) ? sum : undefined);
  return <div className="report">
    <div className="strip">
      <button onClick={back}><ArrowLeft />Run overview</button>
      <h2>Design Report</h2>
      <small>{source.runId ? "Run #" + run + " · Archived report" : "Latest project artifacts"}{report && " · " + report.backend_id}{report?.stage && " / " + report.stage}</small>
      {client.mode === "mock" && <small>Sample data</small>}
      <button className="push" title="Refresh report" onClick={() => refresh(n => n + 1)}><RefreshCw /></button>
    </div>
    {source.missing && <ReportNotice run={source.missing} />}
    {error && <div className="error" role="alert">{error}</div>}
    {!report && !error && <p role="status">Reading reports…</p>}
    {report && <>
      <section className="panel power-report">
        <h3>Power Breakdown <code className="push">{formatPower(total)}</code></h3>
        {power ? <>
          <small className="power-basis">{powerBasis(report.backend_id, report.sta_corners, total)}</small>
          <div className="power-bar">
            {parts.map(([label, value, color]) => <i key={label} style={{ background: color,
              width: (sum ? 100 * (value ?? 0) / sum : 0) + "%" }} />)}
          </div>
          <div className="power-labels">
            {parts.map(([label, value, color]) => <span key={label}>
              <b style={{ color }}>{label}</b> {formatPower(value)}
              {value != null && sum > 0 && <small> · {fmt(100 * value / sum, 1)}%</small>}
            </span>)}
          </div>
        </> : <p>No power report available.</p>}
      </section>
      <SignoffTables report={report} />
      <section className="panel">
        <div className="panel-title">
          <h3>Critical Timing Paths</h3>
          <label className="push">Top-N <select value={limit} onChange={e => setLimit(+e.target.value)}>
            {[5, 10, 20, 50].map(n => <option key={n}>{n}</option>)}
            <option value={0}>All</option>
          </select></label>
        </div>
        {report.critical_paths.length ? <DigitalTable title="Critical Timing Paths"
          columns={["Rank", ...(hasCorners ? ["Corner"] : []), "Type", "Startpoint → Endpoint", "Slack (ns)",
            "Arrival (ns)", "Required (ns)", "Logic levels"]}
          onRowClick={i => { const marker = probes[i]; if (marker) probe(marker); }}
          rows={paths.map((p, i) => [
            "#" + p.rank, ...(hasCorners ? [p.corner || "—"] : []), <span className="path-type">{p.path_type}</span>,
            probes[i] ? <button className="probe-link path-name" title="Focus in Layout">{p.startpoint} → {p.endpoint}</button>
              : <code className="path-name" title="No matching layout marker">{p.startpoint} → {p.endpoint}</code>,
            <span className={p.slack_ns < 0 ? "red" : "green"}>{fmt(p.slack_ns, 3, true)}</span>,
            fmt(p.arrival_ns, 3), fmt(p.required_ns, 3), p.logic_levels,
          ])} /> : <p>No timing paths available.</p>}
      </section>
      {!source.runId && overlays.error && <small className="amber">Layout markers unavailable · {overlays.error}</small>}
      {!!violations.length && <section className="panel">
        <h3 className="panel-title">Signoff Overlays</h3>
        <DigitalTable title="Signoff Overlays" columns={["Marker", "Severity", "Rule", "Details"]}
          onRowClick={i => probe(violations[i])} rows={violations.map(m => [
            <button className="probe-link" title="Focus in Layout">
              {m.kind === "drc_violation" ? "DRC" : "Antenna"} · {m.label}
            </button>, m.severity, m.rule, m.details,
          ])} />
      </section>}
      <section className="panel">
        <h3 className="panel-title">Hierarchy Area Breakdown</h3>
        {report.hierarchy_area.length ? <div className="table-wrap">
          <table><thead><tr><th>Module</th><th>Area (µm²)</th><th>Share</th><th>Instances</th><th>FFs</th></tr></thead>
            <tbody>{report.hierarchy_area.map((entry, i) => <tr key={i}>
              <td className="path-name">{entry.module_name}</td><td>{fmt(entry.area_um2)}</td>
              <td>{entry.area_pct == null ? "—" : <span className="area-share">
                <progress max={100} value={entry.area_pct} />{fmt(entry.area_pct, 1)}%
              </span>}</td>
              <td>{fmt(entry.instance_count, 0)}</td><td>{fmt(entry.sequential_count, 0)}</td>
            </tr>)}</tbody>
          </table>
        </div> : <p>No hierarchy report available.</p>}
      </section>
    </>}
  </div>;
}
