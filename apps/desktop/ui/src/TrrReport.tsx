import { technicalInput } from "./desktopInput";
import { FileText, FolderOpen } from "lucide-react";
import { useState } from "react";
import type { TrrReportResponse } from "./contracts/protocol";
import type { AuditProps } from "./Audits";
import { Badge, DigitalTable } from "./DigitalTable";
import { Modal } from "./Modal";

const options = [
  ["include_layout_snapshot", "Include Layout Snapshot"],
  ["include_cdc_audit", "Include CDC Audit"],
  ["include_sdc_audit", "Include SDC Audit"],
] as const;

export function TrustNote() {
  return <small className="muted">
    <strong>External signoff engines</strong> · OpenSTA, Magic/KLayout, Netgen, Yosys LEC · <strong>Built-in advisory pre-checks</strong> · CDC/RDC, SDC
  </small>;
}

export function TrrReport({ project, client, locked }: Pick<AuditProps, "project" | "client" | "locked">) {
  const [shown, show] = useState(false);
  const [result, setResult] = useState<TrrReportResponse>();
  const [busy, setBusy] = useState(false);
  const [error, fail] = useState("");
  const [revealed, setRevealed] = useState(false);
  async function submit(form: FormData) {
    setBusy(true);
    fail("");
    try {
      const output_path = String(form.get("output_path")).trim() || undefined;
      if (output_path && !output_path.endsWith(".html")) throw new Error("Output path must end in .html.");
      setResult(await client.generateTrrReport({ project, output_path,
        include_layout_snapshot: form.has("include_layout_snapshot"), include_cdc_audit: form.has("include_cdc_audit"),
        include_sdc_audit: form.has("include_sdc_audit") }));
    } catch (e) { fail(String(e)); }
    finally { setBusy(false); }
  }
  async function reveal(path: string) {
    fail("");
    setBusy(true);
    try {
      if (!(await client.revealInFileManager(path)).revealed) throw new Error("Could not reveal the report.");
      setRevealed(true);
    } catch (e) { fail(String(e)); }
    finally { setBusy(false); }
  }
  return <>
    <button className="report-link" disabled={locked} onClick={() => {
      setResult(undefined);
      setRevealed(false);
      fail("");
      show(true);
    }}><FileText />TRR Report</button>
    {shown && <Modal title="Tapeout Readiness Review" close={() => show(false)} busy={busy}>
      <div className="tapeout">
        <TrustNote />
        {!result ? <form onSubmit={e => { e.preventDefault(); void submit(new FormData(e.currentTarget)); }}>
          <small>{project.top_module} · {project.pdk} · Self-contained HTML</small>
          <fieldset disabled={busy}>
            {options.filter(([key]) => project.backend_id !== "spice" || key === "include_layout_snapshot").map(([name, label]) => <label className="inline-check" key={name}>
              <input type="checkbox" name={name} defaultChecked />{label}
            </label>)}
          </fieldset>
          <label>Output path (optional)<input {...technicalInput} name="output_path" placeholder="Use default .html path" disabled={busy} /></label>
          <div className="actions"><button className="primary" disabled={busy || locked}>
            <FileText />{busy ? "Generating…" : "Generate TRR Report"}
          </button></div>
        </form> : <>
          <h3 role="status" className={result.ready_for_tapeout ? "green" : "red"}>
            Ready for Tapeout · {result.ready_for_tapeout ? "Yes" : "No"}
          </h3>
          <div><code>{result.html_path}</code><small>{result.size_bytes.toLocaleString()} bytes</small></div>
          <div className="digital-row">
            <button className="report-link" disabled={busy} onClick={() => reveal(result.html_path)}>
              <FolderOpen />Reveal Report in File Manager
            </button>
            {revealed && <small role="status">{client.mode === "mock" ? "Mock reveal complete" : "Revealed"}</small>}
          </div>
          {result.warnings?.map((w, i) => <small className="amber" key={i}>{w}</small>)}
          <div className="digital-row">Included sections
            {result.sections_included.map(name => <span key={name} className="digital-badge purple">{name}</span>)}
          </div>
          <h3>Signoff Checklist <small>{result.checklist.filter(c => /^pass(ed)?$/i.test(c.status)).length} / {result.checklist.length} passed</small></h3>
          <DigitalTable title="Signoff Checklist" columns={["Check", "Status", "Detail"]}
            rows={result.checklist.map(c => [c.name, <Badge status={c.status} />, c.detail])} />
        </>}
        {error && <div className="error" role="alert">{error}</div>}
      </div>
    </Modal>}
  </>;
}
