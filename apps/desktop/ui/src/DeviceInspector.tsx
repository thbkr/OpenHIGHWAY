import { useEffect, useRef, useState } from "react";
import type { AnalogOpReport, DeviceOpEntry } from "./contracts/protocol";
import { HttpError, type OpenHighwayClient } from "./transport/client";

const columns = [
  ["instance", "Instance"], ["model", "Model"], ["region", "Region"], ["id_ua", "Id (µA)"],
  ["vgs_v", "Vgs"], ["vds_v", "Vds"], ["vth_v", "Vth"], ["vdsat_v", "Vdsat"],
  ["headroom_v", "Headroom"], ["gm_us", "gm (µS)"], ["gm_id", "gm/Id"], ["ro_kohm", "ro (kΩ)"], ["cgg_ff", "Cgg (fF)"],
] as const;
const filters = ["All", "Non-Sat / Low Headroom", "NMOS", "PMOS", "BJT"];

export function biasWarning(d: DeviceOpEntry) {
  return (d.device_type === "nmos" || d.device_type === "pmos") &&
    (["linear", "cutoff", "subthreshold"].includes(d.region) || (d.headroom_v != null && d.headroom_v < .05));
}

export function DeviceInspector({ client, projectId, live, revision, hasResults }: {
  client: OpenHighwayClient; projectId: string; live: boolean; revision: number; hasResults: boolean;
}) {
  const [report, setReport] = useState<AnalogOpReport>();
  const [loading, setLoading] = useState(false);
  const [error, fail] = useState("");
  const [corner, select] = useState<string>();
  const manual = useRef(false);
  const [refresh, reload] = useState(0);
  const [filter, setFilter] = useState("All");
  const [search, setSearch] = useState("");
  const [sort, order] = useState<{ key: keyof DeviceOpEntry; direction: number }>({ key: "instance", direction: 1 });
  useEffect(() => {
    let active = true;
    setReport(undefined);
    fail("");
    const load = !live && (hasResults || manual.current);
    manual.current = false;
    setLoading(load);
    if (load) client.getAnalogOpReport({ project_id: projectId, corner }).then(
      data => { if (active) setReport(data); },
      e => { if (active && !(e instanceof HttpError && e.status === 404)) fail(String(e)); },
    ).finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [client, projectId, live, revision, hasResults, corner, refresh]);
  const devices = report?.devices ?? [];
  const flagged = devices.filter(biasWarning);
  const rows = devices.filter(d => {
    if (![d.instance, d.model].some(v => v.toLowerCase().includes(search.trim().toLowerCase()))) return false;
    if (filter === filters[1]) return biasWarning(d);
    if (filter === "BJT") return ["npn", "pnp"].includes(d.device_type);
    return filter === "All" || filter === d.device_type.toUpperCase();
  }).sort((a, b) => {
    const x = a[sort.key], y = b[sort.key];
    if (x == null || y == null) return Number(x == null) - Number(y == null);
    return sort.direction * (typeof x === "number" && typeof y === "number" ? x - y :
      String(x).localeCompare(String(y), "en", { numeric: true }));
  });

  return <section className="ade ade-card ade-op">
    <div className="ade-row">
      <h3>Device OP Inspector</h3>
      <small>Latest .op · voltages in V</small>
      {report && <select aria-label="OP corner" value={report.corner} onChange={e => { manual.current = true; select(e.target.value); }}>
        {report.available_corners.map(c => <option key={c}>{c}</option>)}
      </select>}
      <button disabled={live} onClick={() => {
        manual.current = true;
        if (!report) select(undefined);
        reload(n => n + 1);
      }}>Refresh</button>
    </div>
    {error ? <div className="muted">Run OP with the device table enabled. {error}</div> : !report ?
      <small>{live ? "Waiting for PVT…" : loading ? "Loading device bias…" : "Run Operating Point / PVT to inspect device bias"}</small> : <>
      {!!(flagged.length || report.warnings?.length) && <div className="ade-warning" role="status">
        {flagged.length > 0 && <b>{flagged.length} MOSFETs outside saturation or below 50 mV headroom. </b>}
        {report.warnings?.join(" ")}
      </div>}
      <div className="ade-row">
        {filters.map(f => <button key={f} aria-pressed={filter === f} onClick={() => setFilter(f)}>{f}</button>)}
        <input type="search" aria-label="Search devices" placeholder="Instance or model" value={search} onChange={e => setSearch(e.target.value)} />
        <small>{rows.length} / {devices.length}</small>
      </div>
      <div className="table-wrap">
        <table aria-label="Device bias"><thead><tr>{columns.map(([key, label]) =>
          <th key={key} aria-sort={sort.key !== key ? "none" : sort.direction > 0 ? "ascending" : "descending"}>
            <button onClick={() => order({ key, direction: sort.key === key ? -sort.direction : 1 })}>
              {label}{sort.key === key && (sort.direction > 0 ? " ↑" : " ↓")}
            </button></th>)}</tr></thead>
          <tbody>{rows.map(d => <tr key={d.instance}>{columns.map(([key, label]) => {
            const value = d[key];
            return <td key={key} data-label={label} className={key === "headroom_v" && biasWarning(d) ? "amber" : ""}>
              {key === "region" ? <span className={"ade-badge " + d.region}>{d.region.replace("_", " ")}</span>
                : typeof value === "number" ? +value.toPrecision(5) : value ?? "—"}
            </td>;
          })}</tr>)}</tbody>
        </table>
        {!rows.length && <p>No matching devices.</p>}
      </div>
    </>}
  </section>;
}
