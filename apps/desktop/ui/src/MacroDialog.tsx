import { technicalInput } from "./desktopInput";
import { absolute, macroDirectory } from "./macroImport";
import { projectScope } from "./projectFile";
import { friendlyError } from "./friendlyError";
import { useContext, useState } from "react";
import type { MacroPinRole, MacroPinSpec, PackageAnalogMacroResponse, PackageDigitalMacroResponse } from "./contracts/protocol";
import { Modal } from "./Modal";
import { LastDigitalPackage, ProjectPath, type PackageProps } from "./PackageMacro";
import { layoutFile, LayoutPath } from "./PhysicalFields";
import { attachMacro } from "./signoffModel";
import { parentDir, workspacePath } from "./transport/workspace";

const roles: Record<MacroPinRole, string> = {
  digital_in: "Digital In", digital_out: "Digital Out", digital_inout: "Digital Inout",
  analog_io: "Analog IO", power: "Power", ground: "Ground",
};

function OutputFiles({ result, client, pdk }: { pdk: string; result: PackageAnalogMacroResponse | PackageDigitalMacroResponse; client: PackageProps["client"] }) {
  const [preview, read] = useState("");
  const [status, report] = useState("");
  async function open(path: string) {
    read("");
    report("");
    try {
      if (path === result.gds_path) {
        const response = await client.openExternalViewer("k_layout", path, { pdk });
        report(response.launched ? "Opened in KLayout" + (response.command ? " · " + response.command : "") : "KLayout is unavailable");
      } else read((await client.readWorkspaceFile(path)).content);
    } catch (e) { report(friendlyError(e)); }
  }
  return <>
    {[result.lef_path, result.gds_path, result.blackbox_verilog_path,
      ...("lib_path" in result ? [result.lib_path] : result.lib_paths ?? [])].filter(Boolean).map(path =>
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
  const directory = folder ?? macroDirectory(projectPath, name);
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
        <OutputFiles pdk={project.pdk} result={result} client={client} />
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
          <LayoutPath inline client={client} value={layout} update={setLayout} disabled={busy || locked} />
          {!layout.trim() && <small className="amber">Choose a layout file to enable Package Hard Macro.</small>}
          <div className="ade-fields">
            <label>Macro name<input {...technicalInput} value={name} required pattern="[a-zA-Z_][a-zA-Z0-9_]*" onChange={e => rename(e.target.value)} /></label>
            <label>Output folder<input {...technicalInput} value={directory} required onChange={e => setFolder(e.target.value)} /></label>
            <label>Leakage power (mW)<input type="number" min="0" step="any" required value={leakage} onChange={e => setLeakage(e.target.value)} /></label>
          </div>
          <label className="inline-check"><input type="checkbox" checked={obs} onChange={e => setObs(e.target.checked)} />Include OBS obstructions</label>
          <div className="ade-row"><h3>Pin roles</h3>
            <button type="button" onClick={() => setPins([...pins, { name: "", role: "analog_io", capacitance_pf: .02 }])}>+ Add pin</button>
          </div>
          <small>Unspecified pins are inferred from the LEF. Review their roles before attaching.</small>
          {pins.map((pin, i) => <div key={i} className="macro-pin">
            <label>Pin name<input {...technicalInput} required pattern=".*\S.*" value={pin.name} onChange={e => edit(i, { name: e.target.value })} /></label>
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

export function DigitalMacroDialog({ client, project, locked, update, close, runId }: PackageProps & {
  close: () => void; runId?: string;
}) {
  const { remember } = useContext(LastDigitalPackage);
  const projectPath = useContext(ProjectPath);
  const [name, rename] = useState(project.top_module);
  const [folder, setFolder] = useState<string>();
  const directory = folder ?? macroDirectory(projectPath, name);
  const [liberty, setLiberty] = useState(true);
  const [stub, setStub] = useState(true);
  const [busy, wait] = useState(false);
  const [error, fail] = useState("");
  const [result, display] = useState<PackageDigitalMacroResponse>();
  const [copied, setCopied] = useState(false);
  const duplicate = result && project.macros.some(m => m.name === result.macro_reference.name);
  const self = result?.macro_reference.name === project.top_module;

  async function submit() {
    fail("");
    wait(true);
    try {
      const output_dir = client.mode === "tauri" && folder === undefined ? directory : workspacePath(directory.trim());
      const data = await client.packageDigitalMacro({ project, macro_name: name, output_dir, run_id: runId,
        generate_liberty: liberty, include_blackbox_stub: stub });
      display(data);
      let sourceDir: string | undefined;
      if (absolute(output_dir)) sourceDir = output_dir;
      else if (absolute(projectPath)) {
        const { dir } = projectScope(projectPath, await client.listWorkspaceTree());
        const parent = parentDir(projectPath.replaceAll("\\", "/"));
        const root = dir ? parent.slice(0, -dir.length - 1) : parent;
        sourceDir = root + "/" + parentDir(data.lef_path);
      }
      remember({ result: data, pdk: project.pdk, projectPath, sourceDir });
    } catch (e) { fail(friendlyError(e)); }
    finally { wait(false); }
  }

  return <Modal title="Package Digital Macro" busy={busy} close={close}>
    <div className="ade macro-dialog">
      {error && <div role="alert" className="ade-warning">{error}</div>}
      {result ? <>
        <div className="ade-row"><b className="green">{result.macro_name}</b>
          <code>{result.width_um} × {result.height_um} µm</code><small>{result.pin_count} pins · {result.duration_ms} ms</small>
        </div>
        {result.warnings?.map((warning, i) => <div key={i} className="ade-warning">{warning}</div>)}
        <OutputFiles pdk={project.pdk} result={result} client={client} />
        <small>Open a top-level {project.pdk} project in this window to attach this package from Floorplan Editor → Library.</small>
        {duplicate && <small className="amber">This macro name is already in the library.</small>}
        <div className="actions">
          <button onClick={() => { display(undefined); setCopied(false); fail(""); }}>Edit package</button>
          <button onClick={async () => {
            try { await navigator.clipboard.writeText(JSON.stringify(result, null, 2)); setCopied(true); }
            catch { fail("Clipboard unavailable. Select the artifact paths to copy them."); }
          }}>{copied ? "Summary copied" : "Copy summary"}</button>
          {!self && <button className="primary" disabled={locked || duplicate} onClick={() => {
            update(attachMacro(project, result, stub)); close();
          }}>Attach to Project Macros</button>}
        </div>
      </> : <form onSubmit={e => { e.preventDefault(); void submit(); }}>
        <small>{project.top_module} · {project.pdk} · {runId ?? "Workspace GDSII"}</small>
        <fieldset disabled={busy || locked}>
          <label>Macro name<input {...technicalInput} value={name} required pattern="[a-zA-Z_][a-zA-Z0-9_]*" onChange={e => rename(e.target.value)} /></label>
          <label>Output folder<input {...technicalInput} value={directory} required onChange={e => setFolder(e.target.value)} /></label>
          <label className="inline-check"><input type="checkbox" checked={liberty} onChange={e => setLiberty(e.target.checked)} />Generate Liberty (.lib)</label>
          <label className="inline-check"><input type="checkbox" checked={stub} onChange={e => setStub(e.target.checked)} />Include blackbox stub (.bb.v)</label>
          <div className="actions">
            <button type="button" onClick={close}>Cancel</button>
            <button className="primary">{busy ? "Packaging…" : "Package Digital Macro"}</button>
          </div>
        </fieldset>
      </form>}
    </div>
  </Modal>;
}
