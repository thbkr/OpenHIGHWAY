import { technicalInput } from "./desktopInput";
import { confirmAction } from "./confirmAction";
import { friendlyError } from "./friendlyError";
import type { PowerProps } from "./DynamicPower";
import { lazy, Suspense, useState } from "react";
import { power } from "./engineering";
import { FileArchive, FolderOpen, Play, ShieldCheck, Square } from "lucide-react";
import type { DesignReport, LecTargetStage, ProjectManifest, TapeoutExportResponse } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { JobNotice } from "./JobNotice";
import type { LecOptions, LecState } from "./useLec";
import { Badge, DigitalTable } from "./DigitalTable";
import { DigitalPackager, type PackageProps } from "./PackageMacro";
import { Modal } from "./Modal";

export type DigitalProps = {
  project: ProjectManifest;
  locked: boolean;
  lec: LecState;
  lecOutdated: boolean;
  powerPanel: PowerProps;
  progress?: string;
  command: (stage: LecTargetStage | "cancel", options?: LecOptions) => void;
  openReport: (path: string) => void;
};

const stages = { post_synth: "Post-Synthesis", post_pnr: "Post-PnR" };

const DynamicPower = lazy(() => import("./DynamicPower"));

export function DigitalSignoff(props: DigitalProps & { enabled: boolean; client: OpenHighwayClient }) {
  return <>
    <FormalLec {...props} />
    <Suspense fallback={null}>
      <DynamicPower {...props.powerPanel} client={props.client} projectId={props.project.id}
        locked={props.locked} openReport={props.openReport} />
    </Suspense>
  </>;
}

function FormalLec({ project, enabled, lec, lecOutdated, progress, locked, command, openReport }: DigitalProps & { enabled: boolean }) {
  const { result, active, cancelling, error } = lec;
  const [target, select] = useState<LecTargetStage>();
  const [hierarchical, setHierarchical] = useState<boolean>();
  const [guidance, setGuidance] = useState(true);
  const blackbox = hierarchical ?? project.macros.length > 0;
  const stage = active ?? target ?? result?.target_stage ?? "post_synth";
  return <section className="panel lec" aria-label="Formal LEC">
    <div className="digital-row">
      <h3><ShieldCheck className="purple" />Formal LEC</h3>
      {lecOutdated ? <span className="digital-badge amber">Outdated</span> : <small>RTL vs. gate netlist</small>}
      <select className="push" aria-label="LEC stage" value={stage} disabled={!!active}
        onChange={e => select(e.target.value as LecTargetStage)}>
        {Object.entries(stages).map(([key, label]) => <option value={key} key={key}>{label}</option>)}
      </select>
      {active ? <button className="cancel" disabled={cancelling} onClick={() => command("cancel")}>
        <Square />{cancelling ? "Cancelling…" : "Cancel"}
      </button> : <button className="report-link" disabled={!enabled || locked || cancelling}
        title={enabled ? undefined : "Run synthesis to generate the gate netlist first."}
        onClick={() => command(stage, { hierarchical_blackbox: blackbox, use_svf_guidance: guidance })}>
        <Play />Run LEC
      </button>}
    </div>
    <div className="digital-row">
      <label className="inline-check"><input type="checkbox" checked={blackbox} disabled={!!active}
        onChange={e => setHierarchical(e.target.checked)} />Hierarchical blackbox sub-macros</label>
      <label className="inline-check"><input type="checkbox" checked={guidance} disabled={!!active}
        onChange={e => setGuidance(e.target.checked)} />Use SVF synthesis guidance</label>
    </div>
    {active && <div className="digital-row" role="status"><progress aria-label="LEC in progress" />{progress || "Starting LEC…"}</div>}
    <JobNotice job="Formal LEC" status={lec.status} error={error} stopping={cancelling} cancel={() => command("cancel")} />
    {result && <>
      <div className="digital-row">
        {lecOutdated ? <span className="amber">RTL or target netlist changed since this proof — rerun LEC.</span>
          : <Badge status={result.passed ? "Pass" : "Fail"} />}
        <code className="digital-badge purple">{result.engine}</code>
        {result.svf_guidance_used && <strong className="digital-badge green">SVF guided</strong>}
        <small title={result.netlist_path}>{lec.restored && "Saved · "}{stages[result.target_stage]} · {result.duration_ms} ms</small>
        <span>{result.checked_points} checked</span>
        <span className={result.unproven_points ? "red" : "green"}>{result.unproven_points} unproven</span>
        {result.report_path && <button className="purple push" onClick={() => openReport(result.report_path!)}>Open LEC Report</button>}
      </div>
      {!!result.blackboxed_macros?.length && <div className="digital-row">
        <small>Blackboxed</small>
        {result.blackboxed_macros.map(name => <code className="digital-badge blue" key={name}>{name}</code>)}
      </div>}
      <small>{result.detail}</small>
      {!!result.mismatches?.length && <DigitalTable title="LEC mismatches" columns={["Signal", "Reason"]}
        rows={result.mismatches.map(m => [m.signal, m.reason])} />}
    </>}
  </section>;
}

const num = (value?: number | null) => value == null ? "—" : value.toLocaleString("en-US", { maximumSignificantDigits: 5 });
const pair = (a?: number | null, b?: number | null) => num(a) + " / " + num(b);

export function StaCorners({ corners, status }: { status?: string; corners: DesignReport["sta_corners"] }) {
  return corners?.length ? <DigitalTable title="Multi-Corner STA"
    columns={["Corner", "Status", "Setup WNS/TNS (ns)", "Hold WNS/TNS (ns)", "Max Slew/Cap violations", "Power"]}
    rows={corners.map(c => [c.corner_name, <Badge status={status ?? (c.passed ? "Pass" : "Fail")} />,
      pair(c.setup_wns_ns, c.setup_tns_ns), pair(c.hold_wns_ns, c.hold_tns_ns),
      pair(c.max_slew_violations, c.max_cap_violations), power(c.total_power_mw)])} />
    : <p>No timing corners reported.</p>;
}

export function SignoffTables({ report }: { report: DesignReport }) {
  const { sta_corners: corners, ir_drop: nets } = report;
  return <>
    <section className="panel">
      <h3 className="panel-title">Multi-Corner STA</h3>
      <StaCorners corners={corners} />
    </section>
    <section className="panel">
      <h3 className="panel-title">Static IR Drop (PSM)<small className="push">Limit ≤ 5%</small></h3>
      {nets?.length ? <DigitalTable title="Static IR Drop (PSM)"
        columns={["Net", "Corner", "Supply (V)", "Worst Drop (mV)", "Avg Drop (mV)", "Drop %", "Status"]}
        rows={nets.map(n => [n.net_name, n.corner_name, num(n.supply_v), num(n.worst_drop_mv), num(n.avg_drop_mv),
          n.drop_pct == null ? "—" : num(n.drop_pct) + "%",
          <Badge status={n.drop_pct == null ? "missing" : n.drop_pct <= 5 ? "Pass" : "Fail"} />])} />
        : <p>No power grid report available.</p>}
    </section>
  </>;
}

const options = [
  ["include_netlists", "Include Netlists & Parasitics"],
  ["include_reports", "Include Signoff Reports"],
  ["include_sources", "Include Frozen Sources"],
] as const;

function digest(hash: string) {
  return <code title={hash}>{hash.slice(0, 12)}…</code>;
}

/** Why the final GDSII in the project folder may not be the design on screen. */
export function tapeoutRisks(outdated: boolean, stage?: string | null) {
  return [
    ...(stage ? [`The latest run stopped at ${stage}, so the GDSII comes from an older run.`] : []),
    ...(outdated ? ["Inputs changed since the latest run, so the GDSII does not contain the current sources and settings."] : []),
  ];
}

function TapeoutSummary({ result }: { result: TapeoutExportResponse }) {
  const issues = result.checklist.filter(item => !/^(pass|passed|succeeded|skipped)$/i.test(item.status));
  const analog = (item: typeof issues[number]) => /analog|mixed.signal/i.test(item.name + " " + item.detail);
  issues.sort((a, b) => Number(analog(b)) - Number(analog(a)));
  const warnings = result.warnings?.filter(text => !issues.some(item => item.detail === text)) ?? [];
  const blocked = !result.ready_for_tapeout || issues.some(item => /^(fail|failed|error)$/i.test(item.status));
  const caveats = issues.length || warnings.length;
  return <section className="tapeout-summary" role="status">
    <h3 className={blocked ? "red" : caveats ? "amber" : "green"}>
      {blocked ? "Signoff Issues Found" : caveats ? "Ready for Tapeout with warnings" : "Ready for Tapeout"}
    </h3>
    {issues.map(({ name, status, detail }, i) => <div key={i}>
      <Badge status={status} /> <strong>{name}</strong> · {detail}
    </div>)}
    {warnings.map((text, i) => <div className="amber" key={i}>{text}</div>)}
  </section>;
}

export function Tapeout({ project, client, locked, enabled, risks }: { enabled: boolean; risks: string[] } & Pick<DigitalProps, "project" | "locked"> & { client: OpenHighwayClient }) {
  const [shown, show] = useState(false);
  const [result, setResult] = useState<TapeoutExportResponse>();
  const [busy, setBusy] = useState(false);
  const [error, fail] = useState("");
  const [revealed, setRevealed] = useState(false);
  function close() {
    show(false);
    setResult(undefined);
    setRevealed(false);
    fail("");
  }
  async function submit(form: FormData) {
    if (risks.length && !await confirmAction(risks.join("\n") + "\n\nExport the tapeout package anyway?")) return;
    setBusy(true);
    fail("");
    try {
      const output_path = String(form.get("output_path")).trim() || undefined;
      if (output_path && !output_path.endsWith(".zip")) throw new Error("Output path must end in .zip.");
      setResult(await client.exportTapeoutPackage({ project, output_path, include_netlists: form.has("include_netlists"),
        include_reports: form.has("include_reports"), include_sources: form.has("include_sources") }));
    } catch (e) { fail(friendlyError(e)); }
    finally { setBusy(false); }
  }
  async function reveal(path: string) {
    fail("");
    try {
      if (!(await client.revealInFileManager(path)).revealed) throw new Error("Could not reveal the archive.");
      setRevealed(true);
    } catch (e) { fail(friendlyError(e)); }
  }
  return <>
    <button className="report-link" disabled={!enabled || locked} title={enabled ? undefined : "Run to GDSII before exporting a tapeout package."} onClick={() => show(true)}><FileArchive />Export Tapeout ZIP</button>
    {shown && <Modal title="Tapeout package" close={close} busy={busy}>
      <div className="tapeout">
        {!result ? <form onSubmit={e => { e.preventDefault(); void submit(new FormData(e.currentTarget)); }}>
          <small>{project.top_module} · {project.pdk} · Final GDSII required</small>
          {risks.map(text => <p className="amber" key={text}>{text}</p>)}
          <fieldset disabled={busy}>
            {options.map(([name, label]) => <label className="inline-check" key={name}>
              <input type="checkbox" name={name} defaultChecked />{label}
            </label>)}
          </fieldset>
          <label>Output path (optional)<input {...technicalInput} name="output_path" placeholder="Use default ZIP path" disabled={busy} /></label>
          <div className="actions"><button className="primary" disabled={busy || locked}>
            <FileArchive />{busy ? "Exporting…" : "Export Tapeout ZIP"}
          </button></div>
        </form> : <>
          <TapeoutSummary result={result} />
          <div><code>{result.zip_path}</code>
            <small>{result.size_bytes.toLocaleString()} bytes · SHA-256</small><code>{result.archive_sha256}</code>
          </div>
          <div className="digital-row">
            <button className="report-link" onClick={() => reveal(result.zip_path)}><FolderOpen />Reveal ZIP in File Manager</button>
            {revealed && <small role="status">{client.mode === "mock" ? "Mock reveal complete" : "Revealed"}</small>}
          </div>
          <h3>Signoff Checklist</h3>
          <DigitalTable title="Signoff Checklist" columns={["Check", "Status", "Detail"]}
            rows={result.checklist.map(c => [c.name, <Badge status={c.status} />, c.detail])} />
          <h3>Archived files <small>{result.files.length}</small></h3>
          <DigitalTable title="Archived files" columns={["File", "Bytes", "SHA-256"]}
            rows={result.files.map(f => [f.archive_path, f.size_bytes.toLocaleString(), digest(f.sha256)])} />
        </>}
        {error && <div className="error" role="alert">{error}</div>}
      </div>
    </Modal>}
  </>;
}

export function PackageDigitalMacro({ enabled, ...props }: PackageProps & {
  enabled: boolean; runId?: string;
}) {
  const [open, show] = useState(false);
  return <>
    <button className="report-link" disabled={!enabled || props.locked} onClick={() => show(true)}
      title={enabled ? undefined : "Run to GDSII before packaging a digital macro."}>Package Digital Macro</button>
    {open && <Suspense fallback="Opening packager…">
      <DigitalPackager {...props} close={() => show(false)} />
    </Suspense>}
  </>;
}
