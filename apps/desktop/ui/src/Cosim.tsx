import { friendlyError } from "./friendlyError";
import { FileBrowse } from "./FileBrowse";
import { appendFiles, fileSlots } from "./filePick";
import { JobNotice, isCancelled, jobFailure, recoverJob } from "./JobNotice";
import { scanProjectTop } from "./rtlTools";
import { useId, useEffect, useRef, useState } from "react";
import { Play, Plus, X } from "lucide-react";
import type { RtlPortInfo, LogLine, MixedSignalBridgePin, MixedSignalCosimResult, MixedSignalCosimSetup } from "./contracts/protocol";
import type { RunnerProps } from "./SimulationRunner";
import { useRunGuard } from "./SaveGuard";

export type CosimStream = {
  cosimLogs: LogLine[];
  clearCosim: () => void;
  updateCosim: (setup: MixedSignalCosimSetup) => void;
};
const blankPin = (): MixedSignalBridgePin => ({ name: "", analog_node: "", direction: "analog_to_digital", bit_width: 1 });

export function Cosim({ visible, client, project, locked, jump, busyChanged, cosimLogs, clearCosim, updateCosim, open }: CosimStream &
  Pick<RunnerProps, "client" | "project" | "locked" | "jump" | "busyChanged"> & { visible: boolean; open: (path: string) => void }) {
  const guard = useRunGuard();
  const tran = project.analog_setup?.analyses?.find(a => a.kind === "tran");
  const setup = {
    digital_top: project.domain === "mixed_signal" ? project.top_module : "",
    digital_sources: project.source_files.filter(f => /\.s?v$/i.test(f)),
    analog_netlist: project.source_files.find(f => /\.(spice|sp|cir|sch)$/i.test(f)) ?? "",
    bridges: [blankPin()],
    vdd_v: Number(project.config.vdd_v ?? 1.8),
    tran_step_ns: tran?.step_ns,
    tran_stop_ns: tran?.stop_ns,
    ...project.cosim_setup,
  };
  const list = useId();
  const [ports, setPorts] = useState<RtlPortInfo[]>([]);
  const paths = setup.digital_sources.join("\n");
  useEffect(() => {
    if (!visible) return;
    setPorts([]);
    let current = true;
    const timer = setTimeout(() => {
      void scanProjectTop(client, { ...project, top_module: setup.digital_top || project.top_module, source_files: paths.split("\n").filter(Boolean) })
        .then(report => { if (current) setPorts(report.top_ports ?? []); }, () => { /* Manual entry remains available. */ });
    }, 250);
    return () => { current = false; clearTimeout(timer); };
  }, [visible, client, paths, setup.digital_top, project.id]);
  const pins = setup.bridges;
  const patch = (fields: MixedSignalCosimSetup) => updateCosim({ ...setup, ...fields });
  const setPins = (bridges: MixedSignalBridgePin[]) => patch({ bridges });
  // Keep unfinished lines editable while the manifest contains only workspace paths.
  const [sources, editSources] = useState<string>();
  const [busy, running] = useState(false);
  const [stopping, stop] = useState(false);
  const [result, finish] = useState<MixedSignalCosimResult>();
  const [notice, setNotice] = useState<JobNotice>({});
  const [error, fail] = useState("");
  const log = useRef<HTMLPreElement>(null);
  useEffect(() => {
    if (log.current) log.current.scrollTop = log.current.scrollHeight;
  }, [cosimLogs]);

  async function start() {
    const { vdd_v, v_il_v, v_ih_v, tran_step_ns, tran_stop_ns } = setup;
    if (vdd_v == null || tran_step_ns == null || tran_stop_ns == null) return;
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
      // The run request carries its setup at the top level.
      const { cosim_setup: _, ...manifest } = project;
      const response = await client.runMixedSignalCosim({
        project: manifest, digital_top: setup.digital_top?.trim() ?? "", analog_netlist: setup.analog_netlist?.trim() ?? "",
        digital_sources: setup.digital_sources,
        bridges: pins.map(p => ({ ...p, name: p.name.trim(), analog_node: p.analog_node.trim() })),
        vdd_v, v_il_v: v_il_v ?? null, v_ih_v: v_ih_v ?? null,
        t_rise_ns: setup.t_rise_ns ?? null, t_fall_ns: setup.t_fall_ns ?? null,
        tran_step_ns, tran_stop_ns, corner: setup.corner?.trim() || null,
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
    } catch (e) { fail(friendlyError(e)); stop(false); }
  }

  return <div className="ade lab-panel cosim">
    <form className="ade-card" onSubmit={e => { e.preventDefault(); if (!locked && !busy && !stopping) guard("The co-simulation", () => void start()); }}>
      <h3>Mixed-Signal Co-Simulation <small>Verilator + ngspice</small></h3>
      <fieldset className="ade-fields" disabled={locked || busy}>
        <label>Digital Top<input name="digital_top" required pattern=".*\S.*" value={setup.digital_top ?? ""}
          onChange={e => patch({ digital_top: e.target.value })} /></label>
        <div><label>Analog Netlist<input name="analog_netlist" required pattern=".*\S.*" placeholder="SPICE or Xschem path"
          value={setup.analog_netlist ?? ""} onChange={e => patch({ analog_netlist: e.target.value })} /></label>
          <FileBrowse client={client} slot={fileSlots.netlist} apply={([analog_netlist]) => patch({ analog_netlist })} />
        </div>
        <label>Corner<input name="corner" placeholder="PDK default" value={setup.corner ?? ""}
          onChange={e => patch({ corner: e.target.value || null })} /></label>
        <div className="ade-full"><label>Digital Sources · one workspace path per line
          <textarea name="digital_sources" rows={2} placeholder="Leave blank to use project RTL"
            value={sources ?? setup.digital_sources.join("\n")} onBlur={() => editSources(undefined)}
            onChange={e => {
              editSources(e.target.value);
              patch({ digital_sources: e.target.value.split(/\r?\n/).map(s => s.trim()).filter(Boolean) });
            }} /></label>
          <FileBrowse client={client} slot={fileSlots.rtl}
            apply={paths => patch({ digital_sources: appendFiles(setup.digital_sources, paths) })} />
        </div>
      </fieldset>
      <fieldset className="ade-fields" disabled={locked || busy}>
        {([
          ["vdd_v", "VDD (V)"], ["v_il_v", "VIL (V)", "0.3 × VDD"], ["v_ih_v", "VIH (V)", "0.7 × VDD"],
          ["t_rise_ns", "Rise (ns)", "Default"], ["t_fall_ns", "Fall (ns)", "Default"],
          ["tran_step_ns", "Tran Step (ns)"], ["tran_stop_ns", "Tran Stop (ns)"],
        ] as const).map(([key, label, placeholder]) =>
          <label key={key}>{label}<input name={key} type="number" min="0" step="any" required={!placeholder}
            placeholder={placeholder} value={setup[key] ?? ""}
            onChange={e => patch({ [key]: e.target.value === "" ? null : e.target.valueAsNumber })} /></label>)}
      </fieldset>
      <fieldset disabled={locked || busy}>
        <div className="ade-row"><h3>A/D &amp; D/A Bridge Pin Mapping</h3>
          <button type="button" className="push" onClick={() => setPins([...pins, blankPin()])}><Plus />Add Bridge</button>
        </div>
        <datalist id={list}>{ports.map(p => <option key={p.name} value={p.name}>{p.direction} · {p.width ?? 1} bit</option>)}</datalist>
        <div className="table-wrap"><table aria-label="Bridge Pin Mapping">
          <thead><tr><th>Port</th><th>Analog Node</th><th>Direction</th><th>Width</th><th /></tr></thead>
          <tbody>{pins.map((pin, i) => {
            const patch = (fields: Partial<MixedSignalBridgePin>) => setPins(pins.map(p => p === pin ? { ...p, ...fields } : p));
            return <tr key={i}>
              <td data-label="Port"><input aria-label="Port" required pattern=".*\S.*" list={list} value={pin.name} onChange={e => {
                const name = e.target.value;
                const port = ports.find(p => p.name === name);
                patch(port ? { name, bit_width: port.width || 1, direction: port.direction === "input" ? "analog_to_digital"
                  : port.direction === "output" ? "digital_to_analog" : pin.direction } : { name });
              }} /></td>
              <td data-label="Analog Node"><input aria-label="Analog Node" required pattern=".*\S.*" value={pin.analog_node} onChange={e => patch({ analog_node: e.target.value })} /></td>
              <td data-label="Direction"><select aria-label="Direction" value={pin.direction}
                onChange={e => patch({ direction: e.target.value as MixedSignalBridgePin["direction"] })}>
                <option value="analog_to_digital">A→D</option><option value="digital_to_analog">D→A</option>
              </select></td>
              <td data-label="Width"><input type="number" min={1} max={1024} required aria-label="Width"
                value={(pin.bit_width ?? 1) || ""} onChange={e => {
                  if (!e.target.value || e.target.validity.valid) patch({ bit_width: +e.target.value });
                }} /></td>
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
