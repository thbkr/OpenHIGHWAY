import { CircleCheck, CircleX, TriangleAlert } from "lucide-react";
import type { AnalogCornerMetrics } from "./contracts/protocol";
import { cornerWarnings, failedSpec, warningLabel } from "./cornerStatus";
import { engineering as measurement, type measurementUnits } from "./engineering";

export type CornerSummary = {
  corners: number;
  passed: boolean;
  failed_corners: string[];
  ranges: Record<string, { min: number; min_corner: string; max: number; max_corner: string }>;
};

type Units = ReturnType<typeof measurementUnits>;

export function Status({ pass }: { pass: boolean }) {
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

function CornerWarning({ warnings }: { warnings: string[] }) {
  return <span className="corner-warning amber" title={warnings.join("\n")}><TriangleAlert /> {warningLabel(warnings)}</span>;
}

/** The result of one corner: which specification failed and by how much, and what makes a pass doubtful. */
function CornerStatus({ corner }: { corner: AnalogCornerMetrics }) {
  const failed = corner.passed ? [] : corner.failed_specs ?? [];
  const warnings = corner.warnings ?? [];
  const [first, ...rest] = failed;
  return <div className="corner-status">
    {!corner.passed && <span title={failed.join("\n") || undefined}><Status pass={false} /></span>}
    {warnings.length > 0 ? <CornerWarning warnings={warnings} /> : corner.passed && <Status pass />}
    {first && <code className="red" title={first}>{first}</code>}
    {rest.length > 0 && <details>
      <summary title={rest.join("\n")}>{rest.length} more failed</summary>
      {rest.map(spec => <code className="red" key={spec}>{spec}</code>)}
    </details>}
    {warnings.map(text => <small key={text} title={text}>{text}</small>)}
  </div>;
}

const measurements = [
  ["dc_gain_db", "DC gain", "dB"],
  ["ugbw_hz", "UGBW", "Hz"],
  ["phase_margin_deg", "Phase margin", "°"],
  ["power_mw", "Power", "mW"],
] as const;

export function CornerOverview({ summary, corners, unitFor }: {
  summary: CornerSummary;
  corners: AnalogCornerMetrics[];
  unitFor: Units;
}) {
  const { corners: count, passed, failed_corners, ranges } = summary;
  const { warnings, affected } = cornerWarnings(corners);
  const custom = Object.keys(ranges).filter((key) => !measurements.some(([name]) => name === key));
  const fields = [
    ...measurements.filter(([key]) => ranges[key]),
    ...custom.map((key) => [key, key, unitFor(key)] as const),
  ];
  return (
    <section className="corner-summary">
      <h3>
        Corner summary
        {(!passed || !affected) && <Status pass={passed} />}
        {affected > 0 && <CornerWarning warnings={warnings} />}
        <small>{count - failed_corners.length} of {count} passed</small>
        {affected > 0 && <small className="amber">{affected} with warnings</small>}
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

export function CornerMatrix({ corners, unitFor }: { corners: AnalogCornerMetrics[]; unitFor: Units }) {
  const optional = [
    ["gain_margin_db", "Gain Margin (dB)", ""], ["integrated_noise_uvrms", "Noise (µVrms)", "µVrms"],
    ["non_sat_mosfets", "Non-Sat", ""],
  ] as const;
  const visible = [...measurements, ...optional.filter(([key]) => corners.some(c => c[key] != null))];
  const custom = [...new Set(corners.flatMap((c) => Object.keys(c.custom_specs)))].sort();
  const cell = (c: AnalogCornerMetrics, key: string, label: string, value: string) => {
    const failed = failedSpec(c, key);
    return <td key={key} data-label={label} className={failed && "red"} title={failed}>{value}</td>;
  };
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
            <td data-label="Status"><CornerStatus corner={c} /></td>
            <td data-label="Process">{c.process}</td>
            <td data-label="Voltage">{measurement(c.voltage_v, "V")}</td>
            <td data-label="Temp.">{measurement(c.temperature_c, "°C")}</td>
            {visible.map(([key, label, unit]) => cell(c, key, label, measurement(c[key], unit)))}
            {custom.map((key) => cell(c, key, key, measurement(c.custom_specs[key], unitFor(key))))}
          </tr>
        ))}
      </tbody>
    </table>
  );
}
