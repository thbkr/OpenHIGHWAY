import { useState } from "react";
import type { DeepScanResponse, ProjectManifest, RtlScanReport } from "./contracts/protocol";
import { Modal } from "./Modal";
import { applyDeepScan, needsSdc, scanBadge } from "./rtlTools";
import type { OpenHighwayClient } from "./transport/client";

export type GenerateSdc = () => Promise<void>;

export function SdcButton({ generate, disabled, done }: { generate: GenerateSdc; disabled: boolean; done?: () => void }) {
  const [error, fail] = useState("");
  const [busy, setBusy] = useState(false);
  async function run() {
    setBusy(true);
    fail("");
    try { await generate(); done?.(); }
    catch (e) { fail(String(e)); }
    finally { setBusy(false); }
  }
  return <>
    <button className="primary" disabled={disabled || busy} onClick={run}>
      {busy ? "Generating…" : "Generate Multi-Clock SDC"}
    </button>
    {error && <small className="red" role="alert">{error}</small>}
  </>;
}

export function DeepScan({ project, client, disabled, apply, generate }: {
  project: ProjectManifest;
  client: OpenHighwayClient;
  disabled: boolean;
  apply: (next: ProjectManifest, report: RtlScanReport) => void;
  generate: GenerateSdc;
}) {
  const [open, show] = useState(false);
  const [result, setResult] = useState<DeepScanResponse>();
  const [parameters, include] = useState(false);
  const [error, fail] = useState("");
  const report = result?.report;
  function run() {
    show(true);
    include(false);
    setResult(undefined);
    fail("");
    client.deepScanRtl({ project }).then(setResult, e => fail(String(e)));
  }
  return <>
    <button className="purple" disabled={disabled} onClick={run}>Deep Scan (slang)</button>
    {open && <Modal title="Deep Scan (slang)" close={() => show(false)} busy={!result && !error}>
      {error ? <div className="error" role="alert">{error}</div> : result && report ? <>
        <span className="scan-badge">{scanBadge(result)}</span>
        <div className="scan-summary">
          <div><small>Top Module</small><code>{report.suggested_top_module || "—"}</code></div>
          <div><small>{result.engine === "rust_fallback" ? "Estimated" : "Elaborated"} IO pins</small>
            <code>{report.estimated_io_pins ?? "—"}</code></div>
          <div><small>Detected clocks</small><code>{report.detected_clocks?.join(", ") || report.suggested_clock_port || "—"}</code></div>
        </div>
        {result.warnings.map((warning, i) => <small className="amber" key={i}>{warning}</small>)}
        {!!report.top_parameters.length && <>
          <code>{report.top_parameters.map(p => p.name + "=" + p.default_value).join(" · ")}</code>
          <label className="inline-check"><input type="checkbox" checked={parameters} onChange={e => include(e.target.checked)} />
            Replace top parameter overrides with these values</label>
        </>}
        {needsSdc(project, report.detected_clocks) && <div className="sdc-warning">
          <small className="amber">Multiple clocks need individual timing constraints.</small>
          <SdcButton {...{ disabled, generate }} done={() => show(false)} />
        </div>}
        <small>Apply updates the top module and primary clock while keeping your source list.</small>
        <div className="actions"><button className="primary" disabled={disabled} onClick={() => {
          apply(applyDeepScan(project, report, parameters), report);
          show(false);
        }}>Apply RTL</button></div>
      </> : <p role="status">Scanning {project.top_module}…</p>}
    </Modal>}
  </>;
}
