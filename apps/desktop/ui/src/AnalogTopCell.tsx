import { technicalInput } from "./desktopInput";
import { useId } from "react";
import type { AnalogSetupConfig, ProjectManifest } from "./contracts/protocol";
import { ambiguousTops, topCells, type CircuitFile } from "./netlistNodes";

/** Whether a project needs to tell its analog circuit apart from its top module. */
export function hasAnalogTop(project: ProjectManifest) {
  return project.backend_id === "spice" && (project.domain === "mixed_signal" || !!project.analog_setup?.top_cell);
}

export function AnalogTopCell({ project, circuits, update }: {
  project: ProjectManifest;
  circuits?: { files: CircuitFile[]; complete: boolean };
  update: (setup: AnalogSetupConfig) => void;
}) {
  const id = useId();
  const value = project.analog_setup?.top_cell ?? "";
  const { top, inner } = topCells(circuits?.files ?? []);
  const cells = [...top, ...inner];
  const name = value.trim();
  const set = (cell: string) => {
    const { top_cell: _, ...setup } = project.analog_setup ?? {};
    update(cell ? { ...setup, top_cell: cell } : setup);
  };
  const invalid = !!name && !/^[a-z0-9_][a-z0-9_-]*$/i.test(name);
  const unknown = !invalid && !!name && circuits?.complete && !cells.some(cell => cell.toLowerCase() === name.toLowerCase());
  // Without a name, the backend only finds the circuit on its own if there is no choice.
  const analyses = !!project.analog_setup?.analyses?.length;
  const choices = name || cells.includes(project.top_module) ? [] : ambiguousTops(circuits?.files ?? [], analyses);
  return <>
    <div className="field" data-config-key="top_cell">
      <label htmlFor={id}>Analog Top Cell</label>
      <input {...technicalInput} id={id} list={id + "-cells"} autoComplete="off" value={value} aria-invalid={invalid}
        placeholder={top.length === 1 ? top[0] + " (detected)" : "Subcircuit or schematic name"}
        aria-describedby={id + "-note"} onChange={e => set(e.target.value)} onBlur={() => { if (value !== name) set(name); }} />
      <datalist id={id + "-cells"}>
        {top.map(cell => <option key={cell} value={cell}>Top circuit</option>)}
        {inner.map(cell => <option key={cell} value={cell}>Used by another circuit</option>)}
      </datalist>
    </div>
    <div className="top-note" id={id + "-note"}>
      {invalid && <small className="red" role="alert">Use letters, digits, _ and -, and do not start with -.</small>}
      {unknown && <small className="amber" role="status">No source netlist or schematic has a circuit named '{name}'.</small>}
      {choices.length > 0 && <small className="amber" role="status">Several circuits could be the top. Choose one:{" "}
        {choices.slice(0, 4).map(cell => <button type="button" key={cell} onClick={() => set(cell)}>{cell}</button>)}
      </small>}
      {project.domain === "mixed_signal" && <small>
        Digital top module <code>{project.top_module || "—"}</code> stays unchanged for the RTL flow. The analog top cell
        selects the circuit for PVT runs, and is the default cell for DRC, LVS, PEX and Co-Simulation.
      </small>}
    </div>
  </>;
}
