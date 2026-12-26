import { friendlyError } from "./friendlyError";
import { useState } from "react";
import type { MacroPinRole, MacroPinSpec, PackageAnalogMacroResponse } from "./contracts/protocol";
import { Modal } from "./Modal";
import type { PackageProps } from "./PackageMacro";
import { layoutFile, LayoutPath } from "./PhysicalFields";
import { attachMacro } from "./signoffModel";
import { parentDir, workspacePath } from "./transport/workspace";

const roles: Record<MacroPinRole, string> = {
  digital_in: "Digital In", digital_out: "Digital Out", digital_inout: "Digital Inout",
  analog_io: "Analog IO", power: "Power", ground: "Ground",
};

function OutputFiles({ result, client }: { result: PackageAnalogMacroResponse; client: PackageProps["client"] }) {
  const [preview, read] = useState("");
  const [status, report] = useState("");
  async function open(path: string) {
    read("");
    report("");
    try {
      if (path === result.gds_path) {
        const response = await client.openExternalViewer("k_layout", path);
        report(response.launched ? "Opened in KLayout" : "KLayout is unavailable");
      } else read((await client.readWorkspaceFile(path)).content);
    } catch (e) { report(friendlyError(e)); }
  }
  return <>
    {[result.lef_path, result.gds_path, result.blackbox_verilog_path, result.lib_path].map(path =>
      <div className="ade-row macro-file" key={path}>
        <code>{path}</code>
        <button type="button" aria-label={"Copy " + path} onClick={async () => {
          try { await navigator.clipboard.writeText(path); report("Copied " + path); }
          catch { report("Clipboard unavailable. Select the path to copy it."); }
        }}>Copy</button>
        <button type="button" aria-label={"Open " + path} onClick={() => open(path)}>
          {path === result.gds_path ? "Open in KLayout" : "Open"}
        </button>
      </div>)}
    {status && <small role="status">{status}</small>}
    {preview && <pre>{preview}</pre>}
  </>;
}

export default function MacroDialog({ client, project, locked, update, close, projectPath }: PackageProps & { close: () => void; projectPath: string }) {
  const [layout, setLayout] = useState(project.analog_setup?.layout_path ?? "");
  const [name, rename] = useState(project.backend_id === "spice" ? project.top_module : "");
  const [folder, setFolder] = useState<string>();
  const [obs, setObs] = useState(true);
  const [leakage, setLeakage] = useState("0.1");
  const [pins, setPins] = useState<MacroPinSpec[]>([]);
  const [busy, wait] = useState(false);
  const [error, fail] = useState("");
  const [result, display] = useState<PackageAnalogMacroResponse>();
  const [stub, include] = useState(true);
  const parent = parentDir(projectPath.replaceAll("\\", "/"));
  const directory = folder ?? (parent && parent !== "." ? parent + "/" : "") + "macros/" + name;
  const duplicate = result && project.macros.some(m => m.name === result.macro_reference.name);
  function edit(index: number, change: Partial<MacroPinSpec>) {
    setPins(pins.map((p, i) => index === i ? { ...p, ...change } : p));
  }

  async function submit() {
    fail("");
    wait(true);
    try {
      if (new Set(pins.map(p => p.name.trim().toLowerCase())).size !== pins.length) throw new Error("Pin names must be unique.");
      // Tauri opens absolute project paths. The native workspace resolves the derived folder
      // relative to its root, which can be the project directory itself.
      const output_dir = client.mode === "tauri" && folder === undefined ? directory : workspacePath(directory);
      const data = await client.packageAnalogMacro({ project, layout_path: workspacePath(layout), macro_name: name.trim(),
        output_dir, pins: pins.map(p => ({ ...p, name: p.name.trim() })),
        add_obstructions: obs, leakage_power_mw: +leakage });
      display(data);
    } catch (e) { fail(friendlyError(e)); }
    finally { wait(false); }
  }

  return <Modal title="Hard Macro Packager" busy={busy} close={close}>
    <div className="ade macro-dialog">
      {error && <div role="alert" className="ade-warning">{error}</div>}
      {result ? <>
        <div className="ade-row"><b className="green">{result.macro_name}</b>
          <code>{result.width_um} × {result.height_um} µm</code><small>{result.pins.length} pins · {result.duration_ms} ms</small>
        </div>
        {!!result.warnings?.length && <div className="ade-warning" role="alert">
          <strong>Packaging warnings</strong>
          {result.warnings.map((warning, i) => <div key={i}>{warning}</div>)}
        </div>}
        <div className="ade-row">{result.pins.map(pin => <small key={pin.name}>{pin.name} · {roles[pin.role]}</small>)}</div>
        <OutputFiles result={result} client={client} />
        {project.domain !== "analog" && <label className="inline-check">
          <input type="checkbox" checked={stub} onChange={e => include(e.target.checked)} />Add .bb.v to project sources
        </label>}
        {duplicate && <small className="amber">This macro name is already in the library.</small>}
        <div className="actions">
          <button onClick={() => { setPins(result.pins); display(undefined); }}>Edit package</button>
          <button className="primary" disabled={locked || duplicate} onClick={() => {
            update(attachMacro(project, result, stub)); close();
          }}>Attach to Project Macros</button>
        </div>
      </> : <form onSubmit={e => { e.preventDefault(); void submit(); }}>
        <fieldset disabled={busy || locked}>
          <LayoutPath client={client} value={layout} update={setLayout} disabled={busy || locked} />
          {!layout.trim() && <small className="amber">Choose a layout file to enable Package Hard Macro.</small>}
          <div className="ade-fields">
            <label>Macro name<input value={name} required pattern="[a-zA-Z_][a-zA-Z0-9_]*" onChange={e => rename(e.target.value)} /></label>
            <label>Output folder<input value={directory} required onChange={e => setFolder(e.target.value)} /></label>
            <label>Leakage power (mW)<input type="number" min="0" step="any" required value={leakage} onChange={e => setLeakage(e.target.value)} /></label>
          </div>
          <label className="inline-check"><input type="checkbox" checked={obs} onChange={e => setObs(e.target.checked)} />Include OBS obstructions</label>
          <div className="ade-row"><h3>Pin roles</h3>
            <button type="button" onClick={() => setPins([...pins, { name: "", role: "analog_io", capacitance_pf: .02 }])}>+ Add pin</button>
          </div>
          <small>Unspecified pins are inferred from the LEF. Review their roles before attaching.</small>
          {pins.map((pin, i) => <div key={i} className="macro-pin">
            <label>Pin name<input required pattern=".*\S.*" value={pin.name} onChange={e => edit(i, { name: e.target.value })} /></label>
            <label>Role<select value={pin.role} onChange={e => edit(i, { role: e.target.value as MacroPinRole })}>
              {Object.entries(roles).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
            </select></label>
            <label>Capacitance (pF)<input type="number" min="0" step="any" placeholder="0.02" value={pin.capacitance_pf ?? ""}
              onChange={e => edit(i, { capacitance_pf: e.target.value === "" ? null : +e.target.value })} /></label>
            <button type="button" aria-label={"Remove pin " + (i + 1)} onClick={() => setPins(pins.filter((_, n) => n !== i))}>Remove</button>
          </div>)}
          <div className="actions">
            <button type="button" className="cancel" onClick={close}>Cancel</button>
            <button className="primary" disabled={!layoutFile.test(layout)}>{busy ? "Packaging…" : "Package Hard Macro"}</button>
          </div>
        </fieldset>
      </form>}
    </div>
  </Modal>;
}
