import { technicalInput } from "./desktopInput";
import { projectBounds } from "./floorplan";
import { SweepWarnings } from "./SweepWarnings";
import { friendlyError } from "./friendlyError";
import { AutoTune, type TuneProps } from "./AutoTune";
import { useState } from "react";
import { useRunGuard } from "./SaveGuard";
import { Play, Plus, X } from "lucide-react";
import type { ConfigField, ConfigSchema, FlowNode, ProjectManifest, SweepAxis, SweepPoint, SweepRecord } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { sweepObjectives, defaultAxes, digitalAxes, failedSpecs, frontier, type Objective } from "./pareto";
import { givenSupply, nominalSupply } from "./supplyVoltage";

type Draft = { field: ConfigField; text: string };
const samples: Record<string, string> = {
  clock_period_ns: "8, 10, 12", CLOCK_PERIOD: "8, 10, 12",
  core_utilization: "35, 45, 55", FP_CORE_UTIL: "35, 45, 55",
};
export function sweepsUtilization(axes: Pick<SweepAxis, "key">[]) {
  return axes.some(a => ["core_utilization", "FP_CORE_UTIL"].includes(a.key));
}

export function initialAxis(field: ConfigField, config: ProjectManifest["config"], mock: boolean, pdk = "") {
  const type = field.field_type;
  const value = config[field.key] ?? field.default_value;
  if (type.type !== "float" && type.type !== "integer") return String(value ?? "");
  const min = type.min ?? -Infinity, max = type.max ?? Infinity;
  const step = type.type === "integer" ? 1 : type.step || 0.1;
  const clamp = (n: number) => Math.max(min, Math.min(max, n));
  if (field.key === "vdd_v") {
    const center = clamp(givenSupply(config.vdd_v) ?? nominalSupply(pdk));
    return [...new Set([0.9, 0.95, 1, 1.05, 1.1].map(ratio => clamp(+(center * ratio).toPrecision(10))))].join(", ");
  }
  if (mock && samples[field.key])
    return [...new Set(samples[field.key].split(",").map(n => clamp(Number(n))))].join(", ");
  if (value != null && value !== "" && Number.isFinite(Number(value))) return String(clamp(Number(value)));
  if (type.min == null || type.max == null) return String(clamp(0));
  const middle = min + Math.round((max - min) / (2 * step)) * step;
  return [...new Set([middle - step, middle, middle + step].map(n => clamp(+n.toPrecision(12))))].join(", ");
}

function parse({ field, text }: Draft): SweepAxis {
  const type = field.field_type;
  const values = text.split(",").map(s => {
    const raw = s.trim();
    if (!raw) return undefined;
    switch (type.type) {
      case "float":
      case "integer": {
        const n = Number(raw);
        if (!Number.isFinite(n) || (type.type === "integer" && !Number.isSafeInteger(n)) ||
          (type.min != null && n < type.min) || (type.max != null && n > type.max)) return undefined;
        return n;
      }
      case "boolean": return raw === "true" ? true : raw === "false" ? false : undefined;
      case "enum": return type.options.some(o => o.value === raw) ? raw : undefined;
      default: return raw;
    }
  });
  return { key: field.key, label: field.label, values: [...new Set(values)] };
}

const fmt = (n?: number | null) => n == null ? "—" : String(+n.toPrecision(5));
function scale(values: number[], start: number, end: number) {
  const min = Math.min(...values), max = Math.max(...values);
  const pad = (max - min || Math.abs(min) || 1) * 0.1;
  const range = max - min + 2 * pad;
  const pos = (n: number) => start + (n - min + pad) * (end - start) / range;
  return { pos, ticks: Array.from({ length: 5 }, (_, i) => min - pad + range * i / 4) };
}

function Scatter({ sweep, x, y, best, selected, choose }: {
  sweep: SweepRecord; x: Objective; y: Objective; best: Set<number>; selected?: SweepPoint;
  choose: (index: number) => void;
}) {
  const data = sweep.points.flatMap(p => {
    if (!p.metrics || p.status !== "succeeded") return [];
    const a = x.value(p.metrics), b = y.value(p.metrics);
    return a == null || b == null || !Number.isFinite(a) || !Number.isFinite(b) ? [] : [{ p, a, b }];
  });
  if (!data.length) return <div className="layout-message">
    {sweep.completed || sweep.cancelled
      ? "No successful points have both metrics." + (sweep.backend_id === "spice" ? "" : " For synthesis, try Synth Area and Instances.")
      : "Waiting for successful points with both metrics."}
  </div>;
  const xs = scale(data.map(d => d.a), 78, 500);
  const ys = scale(data.map(d => d.b), 216, 18);
  const line = data.filter(d => best.has(d.p.index)).sort((l, r) => l.a - r.a);
  return <svg className="scatter" viewBox="-58 0 620 264" aria-label="Pareto front">
    {xs.ticks.map((n, i) => <g key={i} transform={`translate(${xs.pos(n)},0)`}>
      <line y1="18" y2="216" /><text y="234" textAnchor="middle">{fmt(n)}</text>
    </g>)}
    {ys.ticks.map((n, i) => <g key={i} transform={`translate(0,${ys.pos(n)})`}>
      <line x1="78" x2="500" /><text x="69" y="4" textAnchor="end">{fmt(n)}</text>
    </g>)}
    <text x="289" y="256" textAnchor="middle">{x.label}</text>
    <text transform="translate(-44,118) rotate(-90)" textAnchor="middle">{y.label}</text>
    <polyline points={line.map(d => xs.pos(d.a) + "," + ys.pos(d.b)).join(" ")} fill="none" stroke="var(--mint)" strokeWidth="2" />
    {data.map(({ p, a, b }) => <circle key={p.index} cx={xs.pos(a)} cy={ys.pos(b)} tabIndex={0} role="button"
      aria-label={"Point " + (p.index + 1)} aria-pressed={selected === p}
      r={selected === p ? 8 : 6} fill={best.has(p.index) ? "var(--mint)" : "var(--accent)"}
      onClick={() => choose(p.index)} onKeyDown={e => { if (e.key === "Enter") choose(p.index); }}>
      <title>{p.label} · {x.label} {fmt(a)} · {y.label} {fmt(b)}</title>
    </circle>)}
  </svg>;
}

function Results({ sweep, apply, locked, hasSpecs }: {
  hasSpecs: boolean;
  sweep: SweepRecord; apply: (overrides: ProjectManifest["config"]) => void; locked: boolean;
}) {
  const analog = sweep.backend_id === "spice";
  const objectives = analog ? sweepObjectives(sweep.points) : digitalAxes;
  // A later point can introduce a new measurement before an axis in the list.
  const [manualAxes, setAxes] = useState<string[]>();
  const defaults = defaultAxes(sweep.points, objectives);
  const chosen = manualAxes?.map(label => objectives.findIndex(o => o.label === label));
  const axes = chosen?.every(i => i >= 0) ? chosen : defaults;
  const [index, choose] = useState<number>();
  const [x, y] = axes.map(i => objectives[i]);
  const points = sweep.points;
  const evaluated = analog && (hasSpecs || points.some(p => p.metrics && failedSpecs(p, p.metrics)));
  const best = frontier(points, [x, y]);
  const stars = analog ? (axes === defaults ? best : frontier(points, defaults.map(i => objectives[i]))) : undefined;
  const selected = points.find(p => p.index === index);
  return <div className="sweep-results">
    <section>
      <div className="strip">
        <b>Pareto Front</b>
        {axes.map((value, i) => <label key={i}>{i ? "Y" : "X"} <select aria-label={i ? "Y axis" : "X axis"} value={value}
          onChange={e => setAxes(axes.map((a, j) => objectives[j === i ? +e.target.value : a].label))}>
          {objectives.map((o, j) => <option key={j} value={j} disabled={axes[1 - i] === j}>
            {o.label} {o.maximize ? "↑" : "↓"}
          </option>)}
        </select></label>)}
      </div>
      <Scatter {...{ sweep, x, y, best, selected, choose }} />
      <small><span className="green">● {best.size} optimal for X/Y</span> · {stars ? "Failed specs" : "DRC violations"} excluded · ★ Default objectives</small>
    </section>
    <section>
      <div className="strip">
        <span>{selected ? Object.entries(selected.overrides).map(([k, v]) => k + " = " + v).join(" · ") : "Select a point to apply its settings"}</span>
        <button className="push purple" disabled={!selected || locked} onClick={() => selected && apply(selected.overrides)}>Apply Config</button>
      </div>
      <div className="table-wrap">
        <table><thead><tr><th>Point</th><th>State</th><th>{x.label}</th><th>{y.label}</th></tr></thead>
          <tbody>{points.map(p => <tr key={p.index} className={selected === p ? "current" : ""} onClick={() => choose(p.index)}>
            <td><button className={best.has(p.index) ? "green" : ""}>
              {(stars ? stars.has(p.index) : p.is_pareto) && "★ "}#{p.index + 1} · {p.label}
            </button>{p.error && <div className="red trial-error">{p.error}</div>}</td>
            <td className={p.status}>{p.status}
              {p.status === "succeeded" && p.metrics?.analog_corners?.length && evaluated ?
                failedSpecs(p, p.metrics) ? <span className="digital-badge red">Spec fail</span> :
                  <span className="digital-badge green">Spec pass</span> : null}
            </td>
            <td>{fmt(p.metrics && x.value(p.metrics))}</td><td>{fmt(p.metrics && y.value(p.metrics))}</td>
          </tr>)}</tbody>
        </table>
      </div>
    </section>
  </div>;
}

export function Sweep({ tune, monteCarlo, project, client, schema, nodes, records, listError, apply, locked, jobsActive }: {
  tune: Omit<TuneProps, "jobsActive">;
  monteCarlo?: React.ReactNode;
  project: ProjectManifest; client: OpenHighwayClient; schema: ConfigSchema; nodes: FlowNode[];
  records: SweepRecord[]; listError: string; apply: (overrides: ProjectManifest["config"]) => void; locked: boolean;
  /** Another background job is running. Results can still be applied. */
  jobsActive: boolean;
}) {
  const guard = useRunGuard();
  const fields = schema.sections.flatMap(s => s.fields).filter(f => !["file_list", "key_value_map"].includes(f.field_type.type));
  function draft(field: ConfigField): Draft {
    return { field, text: initialAxis(field, project.config, client.mode === "mock", project.pdk) };
  }
  const [drafts, edit] = useState(() => {
    const preferred = fields.filter(f => f.key === "vdd_v" || Object.hasOwn(samples, f.key));
    return (preferred.length ? preferred : fields.slice(0, 1)).map(draft);
  });
  const [name, rename] = useState(project.name + " sweep");
  const [target, setTarget] = useState("");
  const [parallel, setParallel] = useState(2);
  const [id, select] = useState<string>();
  const [error, fail] = useState("");
  const [busy, setBusy] = useState(false);
  const axes = drafts.map(parse);
  const fixedDie = projectBounds(project).die;
  const invalid = axes.find(a => a.values.includes(undefined));
  const count = invalid || !axes.length ? 0 : axes.reduce((n, a) => n * a.values.length, 1);
  const unused = fields.filter(f => !axes.some(a => a.key === f.key));
  const sweep = records.find(r => r.sweep_id === id) ?? records.at(-1);
  const active = sweep && !sweep.completed && !sweep.cancelled;
  const done = sweep?.points.filter(p => !["pending", "running"].includes(p.status)).length;
  async function submit(cancel: boolean) {
    setBusy(true);
    fail("");
    try {
      if (cancel && sweep) await client.cancelSweep(sweep.sweep_id);
      else {
        const result = await client.runSweep({ project, name: name.trim(), axes, max_parallel: parallel, target_node_id: target || null });
        select(result.sweep_id);
      }
    } catch (e) {
      fail(friendlyError(e));
    } finally {
      setBusy(false);
    }
  }

  const canTune = project.domain !== "analog" && project.backend_id !== "spice";
  const [selectedMode, show] = useState<"grid" | "mc" | "tune">("grid");
  const mode = selectedMode === "tune" && !canTune ? "grid" : selectedMode;
  const modes = <div className="ade ade-row">
    <button aria-pressed={mode === "grid"} onClick={() => show("grid")}>Parameter Sweep</button>
    {monteCarlo && <button aria-pressed={mode === "mc"} onClick={() => show("mc")}>Monte Carlo</button>}
    {canTune && <button aria-pressed={mode === "tune"} onClick={() => show("tune")}>Auto-Tune</button>}
  </div>;
  if (mode === "tune") return <div className="sweep">{modes}
    <AutoTune {...tune} {...{ client, project, fields, locked, jobsActive, apply }} />
  </div>;
  if (mode === "mc" && monteCarlo) return <div className="sweep">{modes}{monteCarlo}</div>;
  return <div className="sweep">
    {modes}
    <form onSubmit={e => { e.preventDefault(); guard("The sweep", () => void submit(false)); }}>
      <div className="strip">
        <input {...technicalInput} aria-label="Sweep name" required value={name} onChange={e => rename(e.target.value)} />
        <select aria-label="Target stage" value={target} onChange={e => setTarget(e.target.value)}>
          <option value="">Full flow</option>
          {nodes.map(n => <option key={n.id} value={n.id}>{n.label}</option>)}
        </select>
        <label>Parallel <input type="number" min={1} max={64} required value={parallel} onChange={e => setParallel(+e.target.value)} /></label>
        <code className={count > 64 || !count ? "red" : "green"}>{count} / 64 points</code>
        <div className="actions">
          <button className="primary" disabled={locked || jobsActive || busy || active || !count || count > 64 || !name.trim()}><Play />Run Sweep</button>
          <button type="button" className="cancel" disabled={busy || !active} onClick={() => void submit(true)}>Cancel</button>
        </div>
      </div>
      <div className="strip sweep-axes">
        {drafts.map(({ field, text }, i) => <div key={field.key}>
          <select aria-label={"Parameter " + (i + 1)} value={field.key}
            onChange={e => edit(drafts.map((d, j) => i === j ? draft(fields.find(f => f.key === e.target.value)!) : d))}>
            {[field, ...unused].map(f => <option key={f.key} value={f.key}>{f.label || f.key}{f.unit ? " (" + f.unit + ")" : ""}</option>)}
          </select>
          <input {...technicalInput} aria-label={field.key + " values"} placeholder="Value, value…" value={text}
            aria-invalid={invalid?.key === field.key} onChange={e => edit(drafts.map((d, j) => i === j ? { field, text: e.target.value } : d))} />
          <button type="button" title="Remove axis" onClick={() => edit(drafts.filter((_, j) => i !== j))}><X /></button>
        </div>)}
        <button type="button" disabled={!unused.length} onClick={() => edit([...drafts, draft(unused[0])])}><Plus />Add axis</button>
      </div>
      <SweepWarnings project={project} axes={axes} />
      {fixedDie && sweepsUtilization(axes) && <div className="strip amber" role="status">
        Explicit Die Area overrides Core Utilization. Clear the die and core bounds before sweeping utilization.
      </div>}
    </form>
    {!invalid && axes.some((axis, i) => axis.values.length < drafts[i].text.split(",").length) &&
      <small role="status" className="amber">Duplicate values removed from the sweep.</small>}
    {invalid && <div className="error">Enter valid comma-separated values for {invalid.key}.</div>}
    {(error || listError) && <div className="error" role="alert">{error || listError}</div>}
    {sweep ? <>
      <div className="strip">
        <select aria-label="Sweep history" value={sweep.sweep_id} onChange={e => select(e.target.value)}>
          {records.map(r => <option key={r.sweep_id} value={r.sweep_id}>{r.name} · {new Date(r.started_at).toLocaleString()}</option>)}
        </select>
        <span role="status">{sweep.cancelled ? "Cancelled" : active ? "Running" : "Completed"} · {done} / {sweep.points.length}</span>
        <small>{sweep.axes.map(a => a.key).join(" / ")}</small>
      </div>
      <Results hasSpecs={!!String(project.config.specs ?? "").trim()} key={sweep.sweep_id} {...{ sweep, apply, locked }} />
    </> : <div className="layout-message">Run a sweep to compare points on the Pareto front.</div>}
  </div>;
}
