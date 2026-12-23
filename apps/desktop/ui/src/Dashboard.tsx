import { useState } from "react";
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
  Zap,
} from "lucide-react";
import type { DigitalMetrics, RunMetrics, RunRecord } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { LayoutPreview, layoutDocument } from "./Layout";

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

function Summary({ data }: { data: DigitalMetrics }) {
  const cards = [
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
    [Zap, "Total power", fmt(data.total_power_mw, 1), "mW", "amber"],
  ] as const;
  return (
    <div className="metrics">
      {cards.map(([Icon, label, value, unit, color]) => (
        <div className="panel metric" key={label}>
          <span>
            <Icon className={color} />
            {label}
          </span>
          <strong className={label === "WNS / TNS" ? color : ""}>
            {value} <small>{unit}</small>
          </strong>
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
              Run #{hover + 1} · {records[hover].label}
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

export function Dashboard({
  client,
  open,
  analog,
  projectName,
  runs,
  metrics,
  selected,
  selectRun,
  live,
}: {
  client: OpenHighwayClient;
  open: () => void;
  analog: boolean;
  projectName: string;
  runs: RunRecord[];
  metrics?: RunMetrics;
  selected?: RunRecord;
  selectRun: (id?: string) => void;
  live: boolean;
}) {
  const [pvt, setPvt] = useState(analog);
  const index = runs.findIndex((r) => r.run_id === selected?.run_id);
  const select = (i: number) => selectRun(runs[i]?.run_id);
  const data = metrics?.digital ?? {};
  const corners = metrics?.analog_corners ?? [];
  const count = pvt ? corners.length : runs.length;
  return (
    <div className="dashboard">
      <div className="dash-head">
        <h2>Run overview</h2>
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
            {!live && !runs.length && <option value={-1}>No runs yet</option>}
            {runs
              .map((r, i) => (
                <option value={i} key={r.run_id}>
                  Run #{i + 1} · {r.label}
                </option>
              ))
              .reverse()}
          </select>
          <ChevronDown />
        </label>
        {client.mode === "mock" && <small>Sample data</small>}
        <div className="checks">
          {checks.map(([label, key]) => (
            <span key={key} className={data[key] === 0 ? "green" : data[key] == null ? "amber" : "red"}>
              {data[key] == null ? null : data[key] === 0 ? <Check /> : <CircleX />} {label}{" "}
              {fmt(data[key], 0)}
            </span>
          ))}
        </div>
      </div>
      <Summary data={data} />
      <div className="charts">
        <Trend records={runs} selected={index} select={select} />
        <LayoutPreview
          key={selected?.run_id}
          client={client}
          documentId={layoutDocument(metrics)}
          open={open}
        />
      </div>
      <div className="panel comparison">
        <div className="panel-title">
          <button aria-pressed={!pvt} onClick={() => setPvt(false)}>
            Run comparison
          </button>
          <button aria-pressed={pvt} onClick={() => setPvt(true)}>
            PVT corners
          </button>
          <small className="push">
            {projectName} · {count} {pvt ? "corner" : "run"}
            {count !== 1 && "s"}
          </small>
        </div>
        <div className="table-wrap">
          {pvt ? (
            <table>
              <thead>
                <tr>
                  {[
                    "Corner",
                    "Process",
                    "Voltage",
                    "Temp.",
                    "DC gain",
                    "UGBW",
                    "Phase margin",
                    "Power",
                    "Status",
                  ].map((t) => (
                    <th key={t}>{t}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {corners.map((c) => (
                  <tr key={c.corner_name}>
                    <td>{c.corner_name}</td>
                    <td>{c.process}</td>
                    <td>{c.voltage_v} V</td>
                    <td>{c.temperature_c} °C</td>
                    <td>{fmt(c.dc_gain_db, 1)} dB</td>
                    <td>{c.ugbw_hz == null ? "—" : c.ugbw_hz / 1e6 + " MHz"}</td>
                    <td>{fmt(c.phase_margin_deg, 1)}°</td>
                    <td>{fmt(c.power_mw)} mW</td>
                    <td>
                      <Status pass={c.passed} />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : (
            <table>
              <thead>
                <tr>
                  {[
                    "Run",
                    "Label",
                    "Area (µm²)",
                    "Utilization",
                    "WNS (ns)",
                    "TNS (ns)",
                    "Fmax (MHz)",
                    "Power (mW)",
                    "Status",
                  ].map((t) => (
                    <th key={t}>{t}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {runs
                  .map(({ run_id, label, metrics, succeeded }, i) => {
                    const d = metrics.digital ?? {};
                    return (
                      <tr key={run_id} className={index === i ? "current" : ""} onClick={() => select(i)}>
                        <td>
                          <button title={run_id} onClick={() => select(i)}>
                            #{i + 1}
                          </button>
                        </td>
                        <td>{label}</td>
                        <td>{fmt(d.die_area_um2, 0)}</td>
                        <td>
                          {fmt(d.utilization_pct, 1)}
                          {d.utilization_pct != null && "%"}
                        </td>
                        <td className={d.wns_ns == null ? "" : d.wns_ns < 0 ? "red" : "green"}>
                          {fmt(d.wns_ns, 2, true)}
                        </td>
                        <td>{fmt(d.tns_ns)}</td>
                        <td>{fmt(d.fmax_mhz, 1)}</td>
                        <td>{fmt(d.total_power_mw, 1)}</td>
                        <td>
                          <Status pass={succeeded} />
                        </td>
                      </tr>
                    );
                  })
                  .reverse()}
              </tbody>
            </table>
          )}
          {!count && <p className="empty">{pvt ? "No corner data." : "Completed runs will appear here."}</p>}
        </div>
      </div>
    </div>
  );
}
