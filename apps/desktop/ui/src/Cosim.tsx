import { JobNotice, isCancelled, jobFailure, recoverJob } from "./JobNotice";
import { useEffect, useRef, useState } from "react";
import { Play, Plus, X } from "lucide-react";
import type { LogLine, MixedSignalBridgePin, MixedSignalCosimResult } from "./contracts/protocol";
import type { RunnerProps } from "./SimulationRunner";

export type CosimStream = { cosimLogs: LogLine[]; clearCosim: () => void };
const blankPin = (): MixedSignalBridgePin => ({ name: "", analog_node: "", direction: "analog_to_digital", bit_width: 1 });

export function Cosim({ client, project, locked, jump, busyChanged, cosimLogs, clearCosim, open }: CosimStream &
  Pick<RunnerProps, "client" | "project" | "locked" | "jump" | "busyChanged"> & { open: (path: string) => void }) {
  const tran = project.analog_setup?.analyses?.find(a => a.kind === "tran");
  const [pins, setPins] = useState([blankPin()]);
  const [busy, running] = useState(false);
  const [stopping, stop] = useState(false);
  const [result, finish] = useState<MixedSignalCosimResult>();
  const [notice, setNotice] = useState<JobNotice>({});
  const [error, fail] = useState("");
  const log = useRef<HTMLPreElement>(null);
  useEffect(() => {
    if (log.current) log.current.scrollTop = log.current.scrollHeight;
  }, [cosimLogs]);

  async function start(data: FormData) {
    const value = (key: string) => String(data.get(key) ?? "").trim();
    const optional = (key: string) => value(key) ? Number(value(key)) : null;
    const vdd_v = Number(value("vdd_v"));
    const v_il_v = optional("v_il_v"), v_ih_v = optional("v_ih_v");
    const tran_step_ns = Number(value("tran_step_ns")), tran_stop_ns = Number(value("tran_stop_ns"));
    if ((v_il_v ?? .3 * vdd_v) >= (v_ih_v ?? .7 * vdd_v) || (v_ih_v ?? 0) > vdd_v)
      return fail("Use VIL < VIH ≤ VDD.");
    if (!(tran_stop_ns >= tran_step_ns && tran_step_ns > 0)) return fail("Use a positive step no larger than the stop time.");
    fail("");
    finish(undefined);
    setNotice({});
    clearCosim();
    busyChanged(true);
    running(true);
    try {
      const response = await client.runMixedSignalCosim({
        project, digital_top: value("digital_top"), analog_netlist: value("analog_netlist"),
        digital_sources: value("digital_sources").split(/\r?\n/).map(s => s.trim()).filter(Boolean),
        bridges: pins.map(p => ({ ...p, name: p.name.trim(), analog_node: p.analog_node.trim() })),
        vdd_v, v_il_v, v_ih_v, t_rise_ns: optional("t_rise_ns"), t_fall_ns: optional("t_fall_ns"),
        tran_step_ns, tran_stop_ns, corner: value("corner") || null,
      });
      if (isCancelled(response)) setNotice({ status: "cancelled" });
      else finish(response);
    } catch (e) { setNotice(jobFailure(e)); }
    finally { busyChanged(false); running(false); stop(false); }
  }
  async function cancel() {
    stop(true);
    if (notice.status === "conflict") {
      setNotice(await recoverJob(() => client.cancelMixedSignalCosim(project.id)));
      stop(false);
      return;
    }
    try {
      if (!(await client.cancelMixedSignalCosim(project.id)).cancelled) stop(false);
    } catch (e) { fail(String(e)); stop(false); }
  }

  return <div className="ade lab-panel cosim">
    <form className="ade-card" onSubmit={e => { e.preventDefault(); if (!locked && !busy && !stopping) void start(new FormData(e.currentTarget)); }}>
      <h3>Mixed-Signal Co-Simulation <small>Verilator + ngspice</small></h3>
      <fieldset className="ade-fields" disabled={busy}>
        <label>Digital Top<input name="digital_top" required pattern=".*\S.*" defaultValue={project.domain === "mixed_signal" ? project.top_module : ""} /></label>
        <label>Analog Netlist<input name="analog_netlist" required pattern=".*\S.*" placeholder="SPICE or Xschem path"
          defaultValue={project.source_files.find(f => /\.(spice|sp|cir|sch)$/i.test(f))} /></label>
        <label>Corner<input name="corner" placeholder="PDK default" /></label>
        <label className="ade-full">Digital Sources · one workspace path per line
          <textarea name="digital_sources" rows={2} placeholder="Leave blank to use project RTL"
            defaultValue={project.source_files.filter(f => /\.s?v$/i.test(f)).join("\n")} /></label>
      </fieldset>
      <fieldset className="ade-fields" disabled={busy}>
        <label>VDD (V)<input name="vdd_v" type="number" required min="0" step="any" defaultValue={Number(project.config.vdd_v ?? 1.8)} /></label>
        <label>VIL (V)<input name="v_il_v" type="number" min="0" step="any" placeholder="0.3 × VDD" /></label>
        <label>VIH (V)<input name="v_ih_v" type="number" min="0" step="any" placeholder="0.7 × VDD" /></label>
        <label>Rise (ns)<input name="t_rise_ns" type="number" min="0" step="any" placeholder="Default" /></label>
        <label>Fall (ns)<input name="t_fall_ns" type="number" min="0" step="any" placeholder="Default" /></label>
        <label>Tran Step (ns)<input name="tran_step_ns" type="number" required min="0" step="any" defaultValue={tran?.step_ns} /></label>
        <label>Tran Stop (ns)<input name="tran_stop_ns" type="number" required min="0" step="any" defaultValue={tran?.stop_ns} /></label>
      </fieldset>
      <fieldset disabled={busy}>
        <div className="ade-row"><h3>A/D &amp; D/A Bridge Pin Mapping</h3>
          <button type="button" className="push" onClick={() => setPins([...pins, blankPin()])}><Plus />Add Bridge</button>
        </div>
        <div className="table-wrap"><table aria-label="Bridge Pin Mapping">
          <thead><tr><th>Port</th><th>Analog Node</th><th>Direction</th><th>Width</th><th /></tr></thead>
          <tbody>{pins.map((pin, i) => {
            const patch = (fields: Partial<MixedSignalBridgePin>) => setPins(pins.map(p => p === pin ? { ...p, ...fields } : p));
            return <tr key={i}>
              <td data-label="Port"><input aria-label="Port" required pattern=".*\S.*" value={pin.name} onChange={e => patch({ name: e.target.value })} /></td>
              <td data-label="Analog Node"><input aria-label="Analog Node" required pattern=".*\S.*" value={pin.analog_node} onChange={e => patch({ analog_node: e.target.value })} /></td>
              <td data-label="Direction"><select aria-label="Direction" value={pin.direction}
                onChange={e => patch({ direction: e.target.value as MixedSignalBridgePin["direction"] })}>
                <option value="analog_to_digital">A→D</option><option value="digital_to_analog">D→A</option>
              </select></td>
              <td data-label="Width"><input type="number" min={1} required aria-label="Width" value={pin.bit_width || ""} onChange={e => patch({ bit_width: +e.target.value })} /></td>
              <td><button type="button" aria-label="Remove bridge" onClick={() => setPins(pins.filter(p => p !== pin))}><X /></button></td>
            </tr>;
          })}</tbody>
        </table></div>
      </fieldset>
      <div className="ade-row actions">
        <button className="primary" disabled={locked || busy || stopping || !pins.length}><Play />Run Co-Sim</button>
        <button type="button" className="cancel" disabled={!busy || stopping} onClick={() => void cancel()}>Cancel</button>
        {busy && <span role="status">{stopping ? "Cancelling…" : "Running…"}</span>}
      </div>
    </form>
    <JobNotice {...notice} job="Co-simulation" stopping={stopping} cancel={cancel} />
    {error && <div className="red" role="alert">{error}</div>}
    {!!cosimLogs.length && <pre ref={log} role="log">{cosimLogs.map(l => l.text).join("\n")}</pre>}
    {result && <section className="ade-card">
      <div className="ade-row">
        <strong className={result.succeeded ? "green" : "red"}>{result.succeeded ? "Succeeded" : "Stopped"} · {result.engine} · {result.duration_ms} ms</strong>
        {result.waveform_path && <button className="purple" onClick={() => open(result.waveform_path!)}>Open Synchronized Waveform</button>}
        {result.bridge_spice_path && <button onClick={() => jump({ path: result.bridge_spice_path!, generated: true })}>Open Wrapper Deck</button>}
      </div>
      {result.error && <span className="red">{result.error}</span>}
      {result.warnings?.map((w, i) => <span key={i} className="amber">{w}</span>)}
      <div>Analog · <code>{result.analog_signals?.join(", ") || "—"}</code></div>
      <div>Digital · <code>{result.digital_signals?.join(", ") || "—"}</code></div>
      <div className="ade-row"><b>.meas</b>{Object.entries(result.measurements ?? {}).map(([name, n]) =>
        <code className="green" key={name}>{name} = {n}</code>)}</div>
    </section>}
  </div>;
}
