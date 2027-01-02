import { technicalInput } from "./desktopInput";
import "./schematic.css";
import { friendlyError } from "./friendlyError";
import { lazy, Suspense, useEffect, useState } from "react";
import type { NetlistSummary } from "./contracts/protocol";
import type { SchematicProbes } from "./SchematicCanvas";
import type { SchematicView } from "./schematicModel";
import type { OpenHighwayClient } from "./transport/client";

const PathSchematicViewer = lazy(async () => ({ default: (await import("./PathSchematicViewer")).PathSchematicViewer }));
const ModuleSchematic = lazy(async () => ({ default: (await import("./ModuleSchematic")).ModuleSchematic }));
const tabs = { summary: "Summary", path: "Critical Path Schematic", module: "Module Schematic" };

const number = (n?: number | null) => n?.toLocaleString("en-US", { maximumFractionDigits: 2 }) ?? "—";

function NetlistTables({ client, projectId }: { client: OpenHighwayClient; projectId: string }) {
  const [query, search] = useState("");
  const [sort, order] = useState("count");
  const [summary, setSummary] = useState<NetlistSummary>();
  const [error, fail] = useState("");
  useEffect(() => {
    let active = true;
    client.getNetlistSummary(projectId).then(
      data => { if (active) setSummary(data); },
      e => { if (active) fail(friendlyError(e)); },
    );
    return () => { active = false; };
  }, [client, projectId]);
  if (error) return <div className="layout-message" role="alert">{error}</div>;
  if (!summary) return <p role="status" className="empty">Reading synthesis netlist…</p>;
  const { cell_types, modules, ports, total_instances } = summary;
  const cells = cell_types.filter(c => c.cell_name.toLowerCase().includes(query.trim().toLowerCase()))
    .sort((a, b) => sort === "name" ? a.cell_name.localeCompare(b.cell_name) :
      sort === "area" ? (b.area_um2 ?? 0) - (a.area_um2 ?? 0) : b.count - a.count);
  return <section className="netlist">
    <h2>Synthesis Netlist Inspector</h2>
    <code className="purple">{summary.top_module} · {summary.stage || "synth"}</code>
    {!total_instances && !cell_types.length && <p>No synthesized cells yet. Run Synthesis to populate the netlist.</p>}
    <div className="metrics">
      {Object.entries({
        "Total Instances": total_instances, "Sequential (FFs)": summary.sequential_count,
        "Combinational": summary.combinational_count, "Cell Area (µm²)": summary.cell_area_um2,
      }).map(([name, value]) => <div className="panel metric" key={name}>
        <span>{name}</span><strong>{number(value)}</strong>
      </div>)}
    </div>
    {!!cell_types.length && <section className="panel">
      <div className="panel-title"><h3>Standard Cell Distribution</h3>
        <input {...technicalInput} type="search" aria-label="Search cells" placeholder="Search cells…" value={query} onChange={e => search(e.target.value)} />
        <select aria-label="Sort cells" value={sort} onChange={e => order(e.target.value)}>
          <option value="count">Count ↓</option><option value="area">Area ↓</option><option value="name">Name A–Z</option>
        </select>
      </div>
      <div className="table-wrap"><table>
        <thead><tr><th>Cell type</th><th>Category</th><th>Count</th><th>Share</th><th>Area (µm²)</th></tr></thead>
        <tbody>{cells.map(cell => <tr key={cell.cell_name}>
          <td>{cell.cell_name}</td><td>{cell.category}</td><td>{number(cell.count)}</td>
          <td><progress max={total_instances || 1} value={cell.count} aria-label={cell.cell_name} /> {number(100 * cell.count / (total_instances || 1))}%</td>
          <td>{number(cell.area_um2)}</td>
        </tr>)}</tbody>
      </table></div>
    </section>}
    {!!modules.length && <section className="panel">
      <h3 className="panel-title">Module Hierarchy</h3>
      <div className="table-wrap"><table>
        <thead><tr><th>Module</th><th>Instances</th><th>FFs</th><th>Area (µm²)</th><th>Share</th></tr></thead>
        <tbody>{modules.map(m => <tr key={m.module_name}>
          <td>{m.module_name}</td><td>{number(m.instance_count)}</td><td>{number(m.sequential_count)}</td>
          <td>{number(m.area_um2)}</td><td>{m.area_pct == null ? "—" : number(m.area_pct) + "%"}</td>
        </tr>)}</tbody>
      </table></div>
    </section>}
    {!!ports.length && <section className="panel">
      <h3 className="panel-title">Top Ports</h3>
      <div className="table-wrap"><table>
        <thead><tr><th>Port</th><th>Direction</th><th>Width (bits)</th></tr></thead>
        <tbody>{ports.map(port => <tr key={port.name}>
          <td>{port.name}</td><td>{port.direction}</td><td>{number(port.width)}</td>
        </tr>)}</tbody>
      </table></div>
    </section>}
  </section>;
}

export type Schematic = {
  view: SchematicView;
  change: (next: SchematicView) => void;
  /** Which result the timing paths come from, as in the design report. */
  source: { runId?: string; missing?: number };
  revision?: string;
  probes: SchematicProbes;
};

export function NetlistInspector({ client, projectId, schematic }: {
  client: OpenHighwayClient; projectId: string; schematic: Schematic;
}) {
  const { view, change, source, revision, probes } = schematic;
  const props = { client, projectId, revision, view, change, probes };
  return <div className="netlist-inspector">
    <div className="strip netlist-views" role="group" aria-label="Netlist view">
      {(Object.keys(tabs) as (keyof typeof tabs)[]).map(tab =>
        <button key={tab} aria-pressed={view.tab === tab} onClick={() => change({ ...view, tab })}>{tabs[tab]}</button>)}
      {view.tab === "path" && source.missing && <small className="amber">
        Showing the latest project report. Run #{source.missing} has no archived report.
      </small>}
    </div>
    {view.tab === "summary" ? <NetlistTables client={client} projectId={projectId} />
      : <Suspense fallback={<p role="status" className="empty">Loading schematic…</p>}>
        {view.tab === "path" ? <PathSchematicViewer runId={source.runId} {...props} /> : <ModuleSchematic {...props} />}
      </Suspense>}
  </div>;
}
