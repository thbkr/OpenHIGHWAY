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
import type { DigitalMetrics, RunRecord } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { runs } from "./demo";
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
  const x = (i: number) => (i * 100) / (records.length - 1);
  const y = (v: number) => 50 - v * 125;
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
      <div className="plot" onMouseLeave={() => setHover(undefined)}>
        {[0.4, 0.2, 0, -0.2, -0.4].map((tick) => (
          <div className={"gridline " + (tick === 0 ? "zero" : "")} key={tick} style={{ top: y(tick) + "%" }}>
            <code>{tick.toFixed(1)}</code>
          </div>
        ))}
        <svg width="100%" height="100%" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
          {series.map(([key, , color]) => {
            if (hidden === key) return null;
            const points = records
              .map((record, i) => [x(i), y(record.metrics.digital![key]!)].join(","))
              .join(" ");
            return (
              <g key={key}>
                <defs>
                  <linearGradient id={key} x2="0" y2="1">
                    <stop stopColor={color} stopOpacity=".21" />
                    <stop offset="1" stopColor={color} stopOpacity="0" />
                  </linearGradient>
                </defs>
                <polygon points={points + " 100,100 0,100"} fill={`url(#${key})`} />
                <polyline
                  points={points}
                  fill="none"
                  stroke={color}
                  vectorEffect="non-scaling-stroke"
                  strokeWidth="2.1"
                  strokeLinejoin="round"
                />
              </g>
            );
          })}
        </svg>
        {records.map(({ run_id, metrics: { digital } }, i) => (
          <button
            key={run_id}
            className="plot-point"
            style={{ left: x(i) + "%" }}
            aria-label={"View run " + run_id}
            onFocus={() => setHover(i)}
            onBlur={() => setHover(undefined)}
            onMouseEnter={() => setHover(i)}
            onClick={() => select(i)}
          >
            {series.map(
              ([key, , color]) =>
                hidden !== key && <i key={key} style={{ top: y(digital![key]!) + "%", color }} />,
            )}
            <code className={active === i ? "purple" : ""}>#{run_id}</code>
          </button>
        ))}
        {hover != null && (
          <div className="tooltip" style={{ left: Math.min(x(hover), 70) + "%" }}>
            Run #{records[hover].run_id}
            {series.map(([key, label, color]) => (
              <div key={key} style={{ color }}>
                {label} {fmt(records[hover].metrics.digital![key])} ns
              </div>
            ))}
          </div>
        )}
      </div>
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
}: {
  client: OpenHighwayClient;
  open: () => void;
  analog: boolean;
}) {
  const [index, select] = useState(runs.length - 1);
  const [pvt, setPvt] = useState(analog);
  const run = runs[index];
  const data = run.metrics.digital!;
  return (
    <div className="dashboard">
      <div className="dash-head">
        <h2>Run overview</h2>
        <label className="selector">
          <Activity />
          <select aria-label="Review run" value={index} onChange={(e) => select(+e.target.value)}>
            {runs
              .map((r, i) => (
                <option value={i} key={i}>
                  Run #{r.run_id} · {r.label}
                </option>
              ))
              .reverse()}
          </select>
          <ChevronDown />
        </label>
        <small title="Example data for PicoRV32 and an analog amplifier">Sample data</small>
        <div className="checks">
          {checks.map(([label, key]) => (
            <span key={key} className={data[key] === 0 ? "green" : data[key] == null ? "amber" : "red"}>
              {data[key] === 0 ? <Check /> : <CircleX />} {label} {fmt(data[key], 0)}
            </span>
          ))}
        </div>
      </div>
      <Summary data={data} />
      <div className="charts">
        <Trend records={runs} selected={index} select={select} />
        <LayoutPreview client={client} open={open} />
      </div>
      <div className="panel comparison">
        <div className="panel-title">
          <button aria-pressed={!pvt} onClick={() => setPvt(false)}>
            Run comparison
          </button>
          <button aria-pressed={pvt} onClick={() => setPvt(true)}>
            PVT corners
          </button>
          <small className="push">{pvt ? "OpAmp · 3 corners" : "PicoRV32 · 10 runs"}</small>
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
                {run.metrics.analog_corners.map((c) => (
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
                    "Clock",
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
                    const d = metrics.digital!;
                    return (
                      <tr key={run_id} className={index === i ? "current" : ""} onClick={() => select(i)}>
                        <td>
                          <button onClick={() => select(i)}>#{run_id}</button>
                        </td>
                        <td>{label}</td>
                        <td>{fmt(d.die_area_um2, 0)}</td>
                        <td>{fmt(d.utilization_pct, 1)}%</td>
                        <td className={d.wns_ns! < 0 ? "red" : "green"}>{fmt(d.wns_ns, 2, true)}</td>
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
        </div>
      </div>
    </div>
  );
}
