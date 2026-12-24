import { useEffect, useId, useState } from "react";
import type { AnalogSetupConfig } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

export const layoutFile = /\.(gds|mag)$/i;

export function LayoutPath({ client, value, update, disabled }: {
  client: OpenHighwayClient; value: string; update: (path: string) => void; disabled: boolean;
}) {
  const list = useId();
  const [paths, setPaths] = useState<string[]>([]);
  const [error, fail] = useState("");
  const [picking, pick] = useState(false);
  const [revision, reload] = useState(0);
  useEffect(() => {
    let active = true;
    client.listWorkspaceTree().then(files => {
      if (active) setPaths(files.filter(f => !f.is_dir && layoutFile.test(f.path)).map(f => f.path));
    }, e => { if (active) fail(String(e)); });
    return () => { active = false; };
  }, [client, revision]);

  async function browse() {
    pick(true);
    fail("");
    try {
      const selected = await client.pickImportPaths!(false);
      if (!selected.length) return;
      if (selected.length !== 1 || !layoutFile.test(selected[0])) throw new Error("Choose one .gds or .mag file.");
      const { imported_paths, skipped } = await client.importFilesToWorkspace({ source_paths: selected, target_dir: "layouts" });
      if (!imported_paths.length) throw new Error(skipped.join(" ") || "Unable to import the layout.");
      update(imported_paths[0]);
      reload(n => n + 1);
    } catch (e) { fail(String(e)); }
    finally { pick(false); }
  }

  return <div className="physical-path">
    <div className="ade-row">
      <label htmlFor={list + "-file"}>Layout file</label>
      <input id={list + "-file"} list={list} placeholder="Workspace .gds or .mag" spellCheck={false}
        value={value} disabled={disabled || picking} required aria-invalid={!!value && !layoutFile.test(value)}
        onChange={e => update(e.target.value)} />
      <datalist id={list}>{paths.map(path => <option value={path} key={path} />)}</datalist>
      <button type="button" disabled={disabled || picking} title="Refresh layout files"
        onClick={() => { fail(""); reload(n => n + 1); }}>Refresh files</button>
      {client.pickImportPaths && <button type="button" title="Import a layout into the workspace layouts folder"
        disabled={disabled || picking} onClick={browse}>Browse &amp; import…</button>}
    </div>
    {error && <small role="alert" className="red">{error}</small>}
    {value && !layoutFile.test(value) && <small className="amber">Choose a .gds or .mag file.</small>}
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
    <label>PEX netlist<input disabled={disabled} spellCheck={false} value={path} placeholder="Extract PEX or enter a workspace path"
      onChange={e => update({ ...setup, pex_netlist_path: e.target.value || null,
        sim_view: e.target.value.trim() ? view : "schematic" })} /></label>
    {!path && <small>Extract or select a PEX netlist to enable post-layout simulation.</small>}
  </div>;
}
