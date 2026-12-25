import { DeepScan, SdcButton, type GenerateSdc } from "./RtlActions";
import { needsSdc } from "./rtlTools";
import type { Verification } from "./Verification";
import { useState } from "react";
import { FileInput, Files, FolderInput, FolderOpen, ScanSearch } from "lucide-react";
import type { ImportFilelistResponse, ImportFilesResponse, ProjectManifest, RtlScanReport } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { Modal } from "./Modal";

type Panel = "Import Files" | "Import Folder" | "Import .f Filelist" | "Auto-Detect RTL" | "Reveal";

export function revealLabel(platform: string) {
  return "Reveal in " + (/^Win/i.test(platform) ? "Explorer" : /^Mac/i.test(platform) ? "Finder" : "File Manager");
}

function Paths({ title, paths }: { title: string; paths: string[] }) {
  return <section className="import-paths">
    <h3>{title} <small>{paths.length}</small></h3>
    {paths.length > 0 && <ol>{paths.map((path, i) => <li key={i}><code>{path}</code></li>)}</ol>}
  </section>;
}

export function SourceTools({ lint, sourceDir, client, disabled, selected, project, apply, generate, clocks, refresh }: Pick<Verification, "lint"> & {
  generate: GenerateSdc;
  clocks: string[];
  sourceDir: string;
  client: OpenHighwayClient;
  disabled: boolean;
  selected?: string;
  project: ProjectManifest;
  apply: (next: ProjectManifest, report?: RtlScanReport) => void;
  refresh: () => void;
}) {
  const [panel, show] = useState<Panel>();
  const [busy, setBusy] = useState(false);
  const [error, fail] = useState("");
  const [input, edit] = useState("");
  const [imported, setImported] = useState<ImportFilesResponse>();
  const [filelists, setFilelists] = useState<string[]>([]);
  const [list, setList] = useState<ImportFilelistResponse>();
  const [defines, setUseDefines] = useState(false);
  const [scan, setScan] = useState<RtlScanReport>();
  const [revealed, setRevealed] = useState("");
  const digital = project.domain !== "analog";
  const reveal = revealLabel(navigator.platform);
  const libre = project.backend_id === "librelane";
  const paths = input.split(/\r?\n/).map(s => s.trim()).filter(Boolean);

  async function perform(fn: () => Promise<void>) {
    setBusy(true);
    fail("");
    try { await fn(); }
    catch (e) { fail(String(e)); }
    finally { setBusy(false); }
  }

  async function detect(paths: string[]) {
    show("Auto-Detect RTL");
    setScan(undefined);
    setScan(await client.scanRtlProject({ paths }));
  }

  async function copy(source_paths: string[]) {
    const result = await client.importFilesToWorkspace({ source_paths, target_dir: sourceDir });
    setImported(result);
    refresh();
  }

  function start(next: Panel) {
    show(next);
    edit("");
    setImported(undefined);
    setList(undefined);
    setUseDefines(false);
    setRevealed("");
    void perform(async () => {
      if (next === "Auto-Detect RTL") return detect([]);
      if (next === "Import .f Filelist") {
        setFilelists([]);
        const files = await client.listWorkspaceTree();
        setFilelists(files.filter(e => !e.is_dir && /\.f$/i.test(e.path)).map(e => e.path));
      } else if (next === "Reveal") {
        const result = await client.revealInFileManager(selected ?? "");
        if (!result.revealed) throw new Error("Could not reveal the selected path.");
        if (client.mode === "mock") setRevealed(result.path || "Workspace root");
        else show(undefined);
      } else if (client.pickImportPaths) {
        const picked = await client.pickImportPaths(next === "Import Folder");
        if (!picked.length) return show(undefined);
        edit(picked.join("\n"));
        await copy(picked);
      }
    });
  }

  function applyScan(result: RtlScanReport) {
    const config = { ...project.config };
    if (result.suggested_clock_port) config[libre ? "CLOCK_PORT" : "clock_port"] = result.suggested_clock_port;
    apply({ ...project, config, source_files: result.rtl_files,
      sim_files: [...new Set([...(project.sim_files ?? []), ...result.testbench_files, ...result.sim_helper_files])],
      top_module: result.suggested_top_module || project.top_module }, result);
    show(undefined);
  }

  function applyList(result: ImportFilelistResponse) {
    const config = { ...project.config };
    if (defines) config[libre ? "VERILOG_DEFINES" : "verilog_defines"] = result.defines.join(" ");
    apply({ ...project, config, source_files: result.source_files });
    show(undefined);
  }

  function readList(path: string) {
    setList(undefined);
    setUseDefines(false);
    void perform(async () => setList(await client.importFilelist({ path: path.trim() })));
  }

  return <>
    <div className="strip source-tools">
      {lint && <button disabled={disabled} onClick={lint.run}>{lint.busy ? "Linting…" : "Lint RTL"}</button>}
      <button disabled={disabled} onClick={() => start("Import Files")}><Files />Import Files…</button>
      <button disabled={disabled} onClick={() => start("Import Folder")}><FolderInput />Import Folder…</button>
      {digital && <>
        <button disabled={disabled} onClick={() => start("Import .f Filelist")}><FileInput />Import .f Filelist</button>
        <button className="purple" disabled={disabled} onClick={() => start("Auto-Detect RTL")}><ScanSearch />Auto-Detect RTL</button>
        <DeepScan {...{ client, project, apply, disabled, generate }} />
        {needsSdc(project, clocks) && <SdcButton {...{ generate, disabled }} />}
      </>}
      <button className="push" disabled={disabled} title={selected || "Workspace root"}
        onClick={() => start("Reveal")}><FolderOpen />{reveal}</button>
    </div>
    {panel && <Modal title={panel === "Reveal" ? reveal : panel} busy={busy} close={() => show(undefined)}>
      {busy && <p role="status">Working…</p>}
      {error && <div className="error" role="alert">{error}</div>}
      {revealed && <code>Simulated reveal · {revealed}</code>}
      {!busy && (panel === "Import Files" || panel === "Import Folder") && (
        imported ? <>
          <Paths title={"Copied into " + sourceDir + "/"} paths={imported.imported_paths} />
          {!!imported.skipped.length && <Paths title="Skipped" paths={imported.skipped} />}
          <div className="actions">
            <button className="cancel" onClick={() => show(undefined)}>Done</button>
            {digital && <button className="primary" disabled={!imported.imported_paths.length}
              onClick={() => void perform(() => detect(imported.imported_paths))}>Auto-Detect RTL</button>}
          </div>
        </> : <form onSubmit={e => { e.preventDefault(); void perform(() => copy(paths)); }}>
          <label>{client.mode === "tauri" ? "Host" : "Workspace-relative"} paths · one per line
            <textarea rows={4} value={input} onChange={e => edit(e.target.value)}
              placeholder={panel === "Import Folder" ? "apps/desktop/ui/examples/rtl" : "apps/desktop/ui/examples/rtl/counter.v"} />
          </label>
          <small>Copy into {sourceDir}/ and review the files before updating the project.</small>
          <div className="actions"><button className="primary" disabled={!paths.length}>Copy to {sourceDir}/</button></div>
        </form>
      )}
      {panel === "Import .f Filelist" && <>
        <form onSubmit={e => { e.preventDefault(); readList(input); }}>
          <label>Workspace filelist
            <select disabled={busy} value={filelists.includes(input) ? input : ""} onChange={e => {
              edit(e.target.value);
              if (e.target.value) readList(e.target.value);
              else setList(undefined);
            }}>
              <option value="">Choose a .f file…</option>
              {filelists.map(path => <option key={path}>{path}</option>)}
            </select>
          </label>
          <label>Filelist path
            <div className="input-row"><input disabled={busy} value={input} placeholder="rtl/design.f"
              onChange={e => { edit(e.target.value); setList(undefined); }} />
              <button className="browse" disabled={busy || !input.trim()}>Read</button>
            </div>
          </label>
        </form>
        {list && <>
          <Paths title="Compile order" paths={list.source_files} />
          <Paths title="Include directories" paths={list.include_dirs} />
          <Paths title="Defines" paths={list.defines} />
          {list.defines.length > 0 && <label className="inline-check">
            <input type="checkbox" checked={defines} onChange={e => setUseDefines(e.target.checked)} />
            Replace {libre ? "VERILOG_DEFINES" : "verilog_defines"} with these defines
          </label>}
          {!!list.warnings.length && <Paths title="Warnings" paths={list.warnings} />}
          <small>Replaces project sources in filelist order. Include directories are shown for reference.</small>
          <div className="actions"><button className="primary" disabled={disabled || !list.source_files.length}
            onClick={() => applyList(list)}>Apply Filelist</button></div>
        </>}
      </>}
      {panel === "Auto-Detect RTL" && scan && <>
        <div className="scan-summary">
          <div><small>Top Module</small><code>{scan.suggested_top_module || "—"}</code></div>
          <div><small>Clock Port</small><code>{scan.suggested_clock_port || "—"}</code></div>
          <div><small>Estimated IO pins</small><code>{scan.estimated_io_pins ?? "—"}</code></div>
        </div>
        {needsSdc(project, scan.detected_clocks) && <div className="sdc-warning">
          <small className="amber">Detected clocks · {scan.detected_clocks?.join(", ")}</small>
          {scan.suggested_top_module === project.top_module
            ? <SdcButton {...{ disabled, generate }} done={() => show(undefined)} />
            : <small>Apply the detected top before generating its SDC.</small>}
        </div>}
        {!!scan.top_parameters.length && <code>{scan.top_parameters.map(p => p.name + "=" + p.default_value).join(" · ")}</code>}
        <Paths title="RTL compile order · packages first" paths={scan.rtl_files} />
        <Paths title="Testbenches · excluded" paths={scan.testbench_files} />
        <Paths title="Assertions & simulation helpers · excluded" paths={scan.sim_helper_files} />
        <small>Apply replaces project sources and updates the top and clock when detected.</small>
        <div className="actions">
          {imported && <button className="cancel" onClick={() => void perform(() => detect([]))}>Scan workspace</button>}
          <button className="primary" disabled={disabled || !scan.rtl_files.length} onClick={() => applyScan(scan)}>Apply RTL</button>
        </div>
      </>}
    </Modal>}
  </>;
}
