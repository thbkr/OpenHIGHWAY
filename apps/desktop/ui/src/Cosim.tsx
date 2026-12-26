import { friendlyError } from "./friendlyError";
import { FileBrowse } from "./FileBrowse";
import { appendFiles, fileSlots } from "./filePick";
import { JobNotice, isCancelled, jobFailure, recoverJob } from "./JobNotice";
import { scanProjectTop } from "./rtlTools";
import { useId, useEffect, useMemo, useRef, useState } from "react";
import { Play, Plus, TriangleAlert, X } from "lucide-react";
import type { RtlPortInfo, LogLine, MixedSignalBridgePin, MixedSignalCosimResult, MixedSignalCosimSetup, WaveformInfo } from "./contracts/protocol";
import { cosimOutcome, missingOutputs, type SavedCosim } from "./cosimResult";
import { analogNodes, bridgeNodes, missingNodes } from "./netlistNodes";
import { useCircuits } from "./useCircuits";
import type { RunnerProps } from "./SimulationRunner";
import { useRunGuard } from "./SaveGuard";

export type CosimStream = {
  cosimLogs: LogLine[];
  clearCosim: () => void;
  updateCosim: (setup: MixedSignalCosimSetup) => void;
  savedCosim: SavedCosim;
  /** Counts the source files saved here, whose nodes may have changed. */
  sourceSaves: number;
};
const blankPin = (): MixedSignalBridgePin => ({ name: "", analog_node: "", direction: "analog_to_digital", bit_width: 1 });

export function Cosim({ visible, waveform, client, project, locked, jump, busyChanged, cosimLogs, clearCosim, updateCosim, savedCosim, sourceSaves, open }: CosimStream &
  Pick<RunnerProps, "client" | "project" | "locked" | "jump" | "busyChanged"> & { visible: boolean; waveform?: WaveformInfo; open: (path: string) => void }) {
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
  const scan = visible || !!waveform;
  useEffect(() => {
    if (!scan) return;
    setPorts([]);
    let current = true;
    const timer = setTimeout(() => {
      void scanProjectTop(client, { ...project, top_module: setup.digital_top || project.top_module, source_files: paths.split("\n").filter(Boolean) })
        .then(report => { if (current) setPorts(report.top_ports ?? []); }, () => { /* Manual entry remains available. */ });
    }, 250);
    return () => { current = false; clearTimeout(timer); };
  }, [scan, client, paths, setup.digital_top, project.id, sourceSaves]);
  const netlist = setup.analog_netlist?.trim() ?? "";
  const circuit = useCircuits(client, [netlist], sourceSaves, visible);
  const analog = useMemo(() => analogNodes(circuit?.files ?? []), [circuit]);
  const untimed = setup.tran_step_ns == null || setup.tran_stop_ns == null;
  const pins = setup.bridges;
  const patch = (fields: MixedSignalCosimSetup) => updateCosim({ ...setup, ...fields });
  const setPins = (bridges: MixedSignalBridgePin[]) => patch({ bridges });
  // Keep unfinished lines editable while the manifest contains only workspace paths.
  const [sources, editSources] = useState<string>();
  const [busy, running] = useState(false);
  const [stopping, stop] = useState(false);
  const { result, record: finish } = savedCosim;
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

  const missing = useMemo(() => {
    const signals = waveform?.signals.map(s => s.name) ?? result?.digital_signals;
    return signals && missingOutputs(ports, signals);
  }, [waveform, result, ports]);
  const outputNotice = missing?.length ? <small className="amber ade-warning" role="status">
    Digital outputs missing from waveform · {missing.join(", ")}
  </small> : null;

  const panel = <div className="ade lab-panel cosim">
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
        <datalist id={list + "-nodes"}>{analog.nodes.map(({ name, detail }) =>
          <option key={detail + name} value={name}>{detail}</option>)}</datalist>
        <small className="bus-hint">For multi-bit buses like <code>dac[3:0]</code>, connect analog nodes named <code>dac_0</code>, <code>dac_1</code>, …
          {" "}Enter <code>dac</code> as the node and set the width to 4.</small>
        {analog.pinsOnly && <small className="amber bus-hint">This netlist only defines subcircuits. Add an instance of the circuit
          to it, because bridges connect to nodes outside of subcircuits.</small>}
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
              <td data-label="Analog Node"><input aria-label="Analog Node" required pattern=".*\S.*" list={list + "-nodes"}
                spellCheck={false} value={pin.analog_node} onChange={e => patch({ analog_node: e.target.value })}
                onBlur={() => {
                  // A bridge names the bus and its width instead of a range.
                  const bus = /^\s*([^\s[]+)\[(\d+):(\d+)\]\s*$/.exec(pin.analog_node);
                  if (bus) patch({ analog_node: bus[1], bit_width: Math.abs(+bus[2] - +bus[3]) + 1 });
                }} />
                <NodeHint pin={pin} circuit={circuit} /></td>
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
        <button className="primary" disabled={locked || busy || stopping || !pins.length || untimed}
          aria-describedby={untimed ? list + "-untimed" : undefined}><Play />Run Co-Sim</button>
        <button type="button" className="cancel" disabled={!busy || stopping} onClick={() => void cancel()}>Cancel</button>
        {busy && <span role="status">{stopping ? "Cancelling…" : "Running…"}</span>}
        {untimed && !busy && <small id={list + "-untimed"} className="amber" role="status">
          Enter {[setup.tran_step_ns == null && "Tran Step", setup.tran_stop_ns == null && "Tran Stop"].filter(Boolean).join(" and ")} (ns) to run.
        </small>}
      </div>
    </form>
    <JobNotice {...notice} job="Co-simulation" stopping={stopping} cancel={cancel} />
    {error && <div className="red" role="alert">{error}</div>}
    {!!cosimLogs.length && <pre ref={log} role="log">{cosimLogs.map(l => l.text).join("\n")}</pre>}
    {result && !busy && <Result {...{ result, open, jump }} missing={visible && outputNotice} />}
  </div>;
  return <>{panel}{waveform && !visible && outputNotice}</>;
}

/** The nodes that a bus connects, and those that are not in the netlist. */
function NodeHint({ pin, circuit }: { pin: MixedSignalBridgePin; circuit: ReturnType<typeof useCircuits> }) {
  const node = pin.analog_node.trim(), width = pin.bit_width ?? 1;
  if (!node || /[[\]]/.test(node)) return null;
  const missing = circuit ? missingNodes(circuit, node, width) : [];
  const names = bridgeNodes(circuit?.files ?? [], node, width);
  const list = (items: string[]) => items.length > 3 ? items[0] + " … " + items.at(-1) : items.join(", ");
  return <>
    {width > 1 && <small>{list(names)}</small>}
    {missing.length > 0 && <small className="amber">Not in the netlist · {list(missing)}</small>}
  </>;
}

function Result({ result, open, jump, missing }: {
  missing: React.ReactNode; result: MixedSignalCosimResult; open: (path: string) => void; jump: RunnerProps["jump"];
}) {
  const { tone, text, warnings } = cosimOutcome(result);
  return <section className="ade-card" aria-label="Co-simulation result">
      <div className="ade-row">
        <strong className={"cosim-badge " + tone}>{text}</strong>
        <strong className={tone}>{result.engine} · {result.duration_ms} ms</strong>
        {result.waveform_path && <button className="purple" onClick={() => open(result.waveform_path!)}>Open Synchronized Waveform</button>}
        {result.bridge_spice_path && <button onClick={() => jump({ path: result.bridge_spice_path!, generated: true })}>Open Wrapper Deck</button>}
      </div>
      {missing}
      {result.error && <span className="red">{result.error}</span>}
      {!!warnings.length && <div className="ade-warning cosim-warnings" role="alert">
        {warnings.map(({ text, unconnected }, i) => <div key={i}>
          <TriangleAlert />{unconnected && <b>Unconnected bridge · </b>}{text}
        </div>)}
      </div>}
      <div>Analog · <code>{result.analog_signals?.join(", ") || "—"}</code></div>
      <div>Digital · <code>{result.digital_signals?.join(", ") || "—"}</code></div>
      <div className="ade-row"><b>.meas</b>{Object.entries(result.measurements ?? {}).map(([name, n]) =>
        <code className="green" key={name}>{name} = {n}</code>)}</div>
    </section>;
}
