import { technicalInput } from "./desktopInput";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import type { CdcAuditResponse, ProjectManifest, SdcAuditResponse } from "./contracts/protocol";
import type { SourceLocation } from "./Sources";
import type { OpenHighwayClient } from "./transport/client";
import { useRunGuard } from "./SaveGuard";
import { Outdated } from "./Outdated";
import { staleAudit } from "./runSnapshots";
import type { FingerprintResponse } from "./contracts/protocol";
import { Badge, DigitalTable } from "./DigitalTable";
import { SdcButton, type GenerateSdc } from "./RtlActions";

export type AuditProps = {
  audits: ReturnType<typeof useAudits>;
  fingerprints?: FingerprintResponse;
  project: ProjectManifest;
  client: OpenHighwayClient;
  locked: boolean;
  jump: (location: SourceLocation) => void;
  generate: GenerateSdc;
};

function useAudit<T>(scope: string, enabled: boolean, request: () => Promise<T>, load: () => Promise<T | null>) {
  const [state, setState] = useState<{ scope: string; busy: boolean; result?: T; error?: string }>();
  const sequence = useRef(0);
  async function refresh() {
    const id = ++sequence.current;
    const result = await load().catch(() => null);
    if (id === sequence.current && result) setState({ scope, result, busy: false });
  }
  const hydrate = useEffectEvent(refresh);
  useEffect(() => {
    setState(undefined);
    if (enabled) void hydrate();
    return () => { sequence.current++; };
  }, [scope, enabled]);
  async function run() {
    sequence.current++;
    setState({ scope, busy: true });
    try {
      const result = await request();
      setState(prev => prev?.scope === scope ? { scope, busy: false, result } : prev);
    } catch (e) {
      setState(prev => prev?.scope === scope ? { scope, busy: false, error: String(e) } : prev);
    }
  }
  return { ...(state?.scope === scope ? state : undefined), run, refresh };
}

// Own results above the report and backend-specific panes. Clean Build starts a new scope.
export function useAudits(client: OpenHighwayClient, project: ProjectManifest, scope: string) {
  const enabled = project.domain !== "analog";
  const cdc = useAudit(scope, enabled, () => client.runCdcAudit({ project }), () => client.getCdcAudit({ project }));
  const sdc = useAudit(scope, enabled, () => client.runSdcAudit({ project }), () => client.getSdcAudit({ project }));
  return { cdc, sdc };
}

function Crossings({ data, jump }: { data: CdcAuditResponse; jump: AuditProps["jump"] }) {
  const [filter, setFilter] = useState("");
  const [severity, setSeverity] = useState("");
  const { clocks, matrix, violations } = data;
  const incomplete = data.incomplete === true || (data.incomplete === undefined && !data.passed &&
    violations.every(v => v.severity !== "error") && data.warnings?.some(w => /not in the sources/i.test(w)));
  const counts = new Map(matrix.map(cell => [JSON.stringify([cell.src_clock, cell.dst_clock]), cell]));
  const rows = violations.filter(v => (!severity || severity === v.severity) &&
    [v.rule_id, v.src_clock, v.dst_clock, v.signal, v.file_path, v.message, v.recommendation]
      .some(text => text?.toLowerCase().includes(filter.trim().toLowerCase())));
  function open(i: number) {
    const { file_path, line } = rows[i];
    if (file_path) jump({ path: file_path, line });
  }
  return <>
    <div className="digital-row">
      <code className="digital-badge purple">{data.engine}</code>
      <Badge status="Advisory" />
      <Badge status={incomplete ? "Incomplete" : data.passed ? "Pass" : "Fail"} />
      <small>{data.duration_ms} ms · {clocks.length} clocks · {data.resets.length} resets</small>
    </div>
    {data.coverage_note && <small className="muted">{data.coverage_note}</small>}
    {data.warnings?.map((w, i) => <small className="amber" key={i}>{w}</small>)}
    <h3>Source Clock × Dest Clock</h3>
    {clocks.length ? <>
      <small>Crossings / synchronized / violations</small>
      <div className="clock-matrix">
        <table aria-label="Source Clock × Dest Clock">
          <thead><tr><th>Src ↓ / Dst →</th>{clocks.map(c => <th key={c}>{c}</th>)}</tr></thead>
          <tbody>{clocks.map(src => <tr key={src}>
            <th scope="row">{src}</th>
            {clocks.map(dst => {
              const cell = counts.get(JSON.stringify([src, dst]));
              return <td key={dst} className={cell?.violation_count ? "red" : cell ? "green" : "muted"}>
                {cell ? [cell.crossing_count, cell.synced_count, cell.violation_count].join(" / ") : "—"}
              </td>;
            })}
          </tr>)}</tbody>
        </table>
      </div>
    </> : <small>No clocks detected.</small>}
    <div className="digital-row">
      <strong>Violations · {rows.length}/{violations.length}</strong>
      <input type="search" {...technicalInput} aria-label="Filter violations" placeholder="Rule, signal, clock or file"
        value={filter} onChange={e => setFilter(e.target.value)} />
      <select aria-label="Violation severity" value={severity} onChange={e => setSeverity(e.target.value)}>
        <option value="">All severities</option>
        <option value="error">Error</option><option value="warning">Warning</option><option value="info">Info</option>
      </select>
    </div>
    {rows.length ? <DigitalTable title="CDC / RDC violations" onRowClick={open}
      columns={["Rule", "Severity", "Src → Dst", "Signal [width]", "Recommendation"]}
      rows={rows.map(v => [
        <div title={v.message}>{v.rule_id}{v.file_path && <button className="probe-link">
          {v.file_path}{v.line != null && ":" + v.line}
        </button>}</div>,
        <Badge status={v.severity} />, v.src_clock + " → " + v.dst_clock, v.signal + " [" + v.bit_width + "]", v.recommendation,
      ])} /> : <small>{violations.length ? "No matching violations." : "No violations reported."}</small>}
  </>;
}

function Constraints({ data, generate, locked }: Pick<AuditProps, "generate" | "locked"> & { data: SdcAuditResponse }) {
  return <>
    <div className="digital-row">
      <Badge status={data.passed ? "Pass" : "Fail"} />
      <Badge status="Advisory" />
      <code>{data.sdc_path || "No SDC file"}</code>{data.summary}
    </div>
    {data.coverage_note && <small className="muted">{data.coverage_note}</small>}
    <h3>Defined clocks</h3>
    {data.defined_clocks.length ? <DigitalTable title="Defined clocks" columns={["Clock", "Period (ns)", "Ports"]}
      rows={data.defined_clocks.map(c => [c.name, c.period_ns, c.ports?.join(", ")])} /> : <small>No clocks defined.</small>}
    {(["inputs", "outputs"] as const).map(kind => {
      const ports = data[`unconstrained_${kind}`] ?? [];
      return <div className="digital-row" key={kind}>Unconstrained {kind} · {ports.length}
        {ports.map(port => <code className="digital-badge amber" key={port}>{port}</code>)}
      </div>;
    })}
    <strong>Unconstrained endpoints · {data.unconstrained_endpoints}</strong>
    {data.missing_clock_groups && <div className="digital-row amber">
      Missing clock groups <SdcButton generate={generate} disabled={locked} />
    </div>}
    {data.issues.length ? <DigitalTable title="SDC issues" columns={["Severity", "Issue", "Port / pin", "Detail"]}
      rows={data.issues.map(i => [<Badge status={i.severity} />, <div>{i.title}<br /><code>{i.code}</code></div>,
        i.port_or_pin, i.detail])} /> : <small>No constraint issues reported.</small>}
  </>;
}

export function Audits({ audits: { cdc, sdc }, fingerprints, jump, generate, locked }: AuditProps) {
  const guard = useRunGuard();
  return <div className="audit-panels">
    <section className="panel audit" aria-label="CDC / RDC Audit">
      <div className="digital-row"><h3>CDC / RDC Audit</h3>
        {staleAudit(cdc.result, fingerprints) && <Outdated />}
        <button className="report-link push" disabled={locked || cdc.busy} onClick={() => guard("The audit", cdc.run, "sources")}>
          {cdc.busy ? "Checking crossings…" : "Run CDC Audit"}
        </button>
      </div>
      {cdc.error && <div className="error" role="alert">{cdc.error}</div>}
      {cdc.result && <Crossings data={cdc.result} jump={jump} />}
    </section>
    <section className="panel audit" aria-label="SDC Constraint Audit">
      <div className="digital-row"><h3>SDC Constraint Audit</h3>
        {staleAudit(sdc.result, fingerprints) && <Outdated />}
        <button className="report-link push" disabled={locked || sdc.busy} onClick={() => guard("The audit", sdc.run, "sources")}>
          {sdc.busy ? "Checking constraints…" : "Audit SDC"}
        </button>
      </div>
      {sdc.error && <div className="error" role="alert">{sdc.error}</div>}
      {sdc.result && <Constraints data={sdc.result} generate={generate} locked={locked} />}
    </section>
  </div>;
}
