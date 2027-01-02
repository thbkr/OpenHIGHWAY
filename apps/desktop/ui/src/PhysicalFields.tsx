import { technicalInput } from "./desktopInput";
import { physicalLayout as layoutFile } from "./layoutFormats";
import { FileBrowse } from "./FileBrowse";
import { fileSlots } from "./filePick";
import { useEffect, useId, useState } from "react";
import type { AnalogSetupConfig } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

export { layoutFile };

export function LayoutPath({ client, value, update, disabled, inline }: {
  inline?: boolean;
  client: OpenHighwayClient; value: string; update: (path: string) => void; disabled: boolean;
}) {
  const list = useId();
  const [paths, setPaths] = useState<string[]>([]);
  const [error, fail] = useState("");
  const [revision, reload] = useState(0);
  useEffect(() => {
    let active = true;
    client.listWorkspaceTree().then(files => {
      if (active) setPaths(files.filter(f => !f.is_dir && layoutFile.test(f.path)).map(f => f.path));
    }, e => { if (active) fail(String(e)); });
    return () => { active = false; };
  }, [client, revision]);

  return <div className="physical-path">
    <div className="ade-row">
      <label htmlFor={list + "-file"}>Layout file <b aria-hidden="true">*</b></label>
      <input {...technicalInput} id={list + "-file"} autoComplete="off" list={inline ? undefined : list} placeholder="Workspace layout path"
        value={value} disabled={disabled} required aria-invalid={!!value && !layoutFile.test(value)}
        onChange={e => update(e.target.value)} />
      {!inline && <datalist id={list}>{paths.map(path => <option value={path} key={path} />)}</datalist>}
      <button type="button" disabled={disabled} title="Refresh layout files"
        onClick={() => { fail(""); reload(n => n + 1); }}>Refresh files</button>
      <FileBrowse client={client} slot={fileSlots.physical} label="Browse & import…" disabled={disabled}
        apply={([path]) => { fail(""); update(path); reload(n => n + 1); }} />
    </div>
    {inline && paths.length > 0 && <select className="layout-suggestions" aria-label="Matching workspace layouts"
      size={3} value={value} disabled={disabled} onChange={e => update(e.target.value)}>
      {paths.filter(path => path.toLowerCase().includes(value.toLowerCase())).map(path =>
        <option value={path} title={path} key={path}>{path}</option>)}
    </select>}
    {error && <small role="alert" className="red">{error}</small>}
    {value && !layoutFile.test(value) && <small className="amber">Choose a GDS, OASIS or Magic file.</small>}
  </div>;
}

export function SchematicPath({ client, value, update, disabled }: {
  client: OpenHighwayClient; value: string; update: (path: string) => void; disabled: boolean;
}) {
  const id = useId();
  return <div className="physical-path ade-row">
    <label htmlFor={id}>Schematic</label>
    <input {...technicalInput} id={id} value={value} placeholder="Use project schematic" disabled={disabled}
      onChange={e => update(e.target.value)} />
    <FileBrowse client={client} slot={fileSlots.schematic} label="Browse & import…" disabled={disabled}
      apply={([path]) => update(path)} />
  </div>;
}

export function SimulationView({ setup, update, disabled }: {
  setup: AnalogSetupConfig; update: (setup: AnalogSetupConfig) => void; disabled?: boolean;
}) {
  const view = setup.sim_view ?? "schematic";
  const path = setup.pex_netlist_path ?? "";
  return <div className="simulation-view">
    <div className="ade-row" role="group" aria-label="Simulation View">
      <b>Simulation View</b>
      {(["schematic", "post_layout_pex"] as const).map((sim_view, i) =>
        <button key={sim_view} type="button" aria-pressed={view === sim_view} disabled={disabled || (sim_view === "post_layout_pex" && !path.trim())}
          onClick={() => update({ ...setup, sim_view })}>{i ? "Post-Layout (PEX)" : "Schematic (Pre-Layout)"}</button>)}
    </div>
    <label>PEX netlist<input {...technicalInput} disabled={disabled} value={path} placeholder="Extract PEX or enter a workspace path"
      onChange={e => update({ ...setup, pex_netlist_path: e.target.value || null,
        sim_view: e.target.value.trim() ? view : "schematic" })} /></label>
    {!path && <small>Extract or select a PEX netlist to enable post-layout simulation.</small>}
  </div>;
}
