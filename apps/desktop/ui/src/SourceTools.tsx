import { technicalInput } from "./desktopInput";
import { confirmAction } from "./confirmAction";
import { DeepScan, SdcButton, type GenerateSdc } from "./RtlActions";
import { detectionPaths, mergeSources, needsSdc } from "./rtlTools";
import type { Verification } from "./Verification";
import { isFilelist } from "./newFile";
import { useImperativeHandle, useState, type Ref } from "react";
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

function changes(scan: RtlScanReport, project: ProjectManifest) {
  const merged = mergeSources(project, scan.rtl_files, [...scan.testbench_files, ...scan.sim_helper_files], scan);
  return merged.design.length + merged.simulation.length + +(merged.project.top_module !== project.top_module);
}

function ScanChoices({ scan, project }: { scan: RtlScanReport; project: ProjectManifest }) {
  const { design, simulation, project: next } = mergeSources(project, scan.rtl_files,
    [...scan.testbench_files, ...scan.sim_helper_files], scan);
  return <dl className="scan-choices">
    <dt>Merge</dt>
    <dd>{changes(scan, project)
      ? <>Adds {design.length} design and {simulation.length} simulation files. Keeps {project.source_files.length} existing sources
        and top <code>{next.top_module || "—"}</code>.</>
      : "Every detected file is already in the project."}</dd>
    <dt>Replace</dt>
    <dd>Removes {project.source_files.length} existing sources, uses {scan.rtl_files.length} detected files, and sets top <code>
      {scan.suggested_top_module || project.top_module || "—"}</code>{scan.suggested_clock_port && <> and clock <code>{scan.suggested_clock_port}</code></>}.</dd>
  </dl>;
}

export function SourceTools({ ref, lint, sourceDir, client, disabled, reading, selected, project, projectPath, apply, applyFilelist, generate, clocks, refresh }: Pick<Verification, "lint"> & {
  ref: Ref<(path: string) => void>;
  generate: GenerateSdc;
  clocks: string[];
  sourceDir: string;
  client: OpenHighwayClient;
  disabled: boolean;
  /** Revealing a file changes nothing, so it only waits for other reads. */
  reading: boolean;
  selected?: string;
  project: ProjectManifest;
  projectPath: string;
  apply: (next: ProjectManifest, report?: RtlScanReport) => void;
  applyFilelist: (next: ProjectManifest, missing: string[], definesKey?: string) => void;
  refresh: () => void;
}) {
  const [panel, show] = useState<Panel>();
  const [busy, setBusy] = useState(false);
  const [error, fail] = useState("");
  const [input, edit] = useState("");
  const [imported, setImported] = useState<ImportFilesResponse>();
  const [added, report] = useState("");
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

  async function detectProject() {
    show("Auto-Detect RTL");
    setScan(undefined);
    const paths = await detectionPaths(client, project, projectPath, imported?.imported_paths);
    if (!paths) throw new Error("This project has no RTL files yet. Import or create them first. Files of other projects are not scanned.");
    await detect(paths);
  }

  async function copy(source_paths: string[]) {
    const result = await client.importFilesToWorkspace({ source_paths, target_dir: sourceDir });
    report("");
    setImported(result);
    refresh();
  }

  async function add(files: string[]) {
    let sources: string[] = [], simulation: string[] = [];
    let found: RtlScanReport | undefined;
    const rtl = files.filter(path => /\.s?vh?$/i.test(path));
    if (digital && rtl.length) {
      found = await client.scanRtlProject({ paths: rtl });
      sources = found.rtl_files;
      simulation = [...found.testbench_files, ...found.sim_helper_files];
    }
    if (project.domain !== "digital")
      sources = [...sources, ...files.filter(path => /\.(spice|sp|spi|cir|ckt|cdl|sch)$/i.test(path))];
    const merged = mergeSources(project, sources, simulation, found);
    const known = new Set([...sources, ...simulation]);
    const other = files.filter(path => !known.has(path)).length;
    if (merged.design.length || merged.simulation.length) apply(merged.project);
    report([
      merged.design.length || merged.simulation.length
        ? `Added ${merged.design.length} design and ${merged.simulation.length} simulation files. Existing sources kept.`
        : "No new design or simulation files to add.",
      other ? `${other} other ${other === 1 ? "file stays" : "files stay"} in the workspace only.` : "",
    ].filter(Boolean).join(" "));
  }

  useImperativeHandle(ref, () => path => start("Import .f Filelist", path));

  function start(next: Panel, path = "") {
    show(next);
    edit(path);
    setImported(undefined);
    report("");
    setList(undefined);
    setUseDefines(false);
    setRevealed("");
    if (next === "Import .f Filelist" && path) {
      setFilelists([path]);
      return readList(path);
    }
    void perform(async () => {
      if (next === "Auto-Detect RTL") return detectProject();
      if (next === "Import .f Filelist") {
        setFilelists([]);
        const files = await client.listWorkspaceTree();
        setFilelists(files.filter(e => !e.is_dir && isFilelist(e.path)).map(e => e.path));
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

  function mergeScan(result: RtlScanReport) {
    apply(mergeSources(project, result.rtl_files, [...result.testbench_files, ...result.sim_helper_files], result).project, result);
    show(undefined);
  }

  async function applyScan(result: RtlScanReport) {
    if (project.source_files.length && !await confirmAction("Replace all " + project.source_files.length +
      " design sources with the detected RTL? The top module and clock may also change.")) return;
    const config = { ...project.config };
    if (result.suggested_clock_port) config[libre ? "CLOCK_PORT" : "clock_port"] = result.suggested_clock_port;
    apply({ ...project, config, source_files: result.rtl_files,
      sim_files: [...new Set([...(project.sim_files ?? []), ...result.testbench_files, ...result.sim_helper_files])],
      top_module: result.suggested_top_module || project.top_module }, result);
    show(undefined);
  }

  function applyList(result: ImportFilelistResponse) {
    const config = { ...project.config };
    const key = defines ? (libre ? "VERILOG_DEFINES" : "verilog_defines") : undefined;
    if (key) config[key] = result.defines.join(" ");
    const missing = result.source_files.filter(path => result.warnings.some(text =>
      text.includes(path) && /does not exist|missing|not found/i.test(text)));
    applyFilelist({ ...project, config, source_files: result.source_files }, missing, key);
    show(undefined);
  }

  function readList(path: string) {
    setList(undefined);
    setUseDefines(false);
    void perform(async () => setList(await client.importFilelist({ path: path.trim() })));
  }

  const analogFiles = project.domain === "digital" && imported?.imported_paths.filter(path => /\.(spice|sp|spi|cir|ckt|cdl|sch)$/i.test(path));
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
      <button className="push" disabled={reading} title={selected || "Workspace root"}
        onClick={() => start("Reveal")}><FolderOpen />{reveal}</button>
    </div>
    {panel && <Modal title={panel === "Reveal" ? reveal : panel} busy={busy} close={() => show(undefined)}>
      {busy && <p role="status">Working…</p>}
      {error && <div className="error" role="alert">{error}</div>}
      {revealed && <code>Simulated reveal · {revealed}</code>}
      {!busy && (panel === "Import Files" || panel === "Import Folder") && (
        imported ? <>
          <Paths title={"Copied into " + sourceDir + "/"} paths={imported.imported_paths} />
          {analogFiles && analogFiles.length > 0 && <p className="amber" role="status">
            Skipped for digital compilation · {analogFiles.join(", ")}. Use a Mixed-Signal project to include these files.
          </p>}
          {!!imported.skipped.length && <Paths title="Skipped" paths={imported.skipped} />}
          {added ? <p role="status" className="green">{added}</p>
            : <small>Adding files keeps your existing sources and top module.</small>}
          <div className="actions">
            {digital && !added && <button className="cancel" disabled={!imported.imported_paths.length}
              onClick={() => void perform(() => detect(imported.imported_paths))}>Auto-Detect RTL</button>}
            <button className={added ? "primary" : "cancel"} onClick={() => show(undefined)}>Done</button>
            {!added && <button className="primary" disabled={disabled || !imported.imported_paths.length}
              onClick={() => void perform(() => add(imported.imported_paths))}>Add imported files to project</button>}
          </div>
        </> : <form onSubmit={e => { e.preventDefault(); void perform(() => copy(paths)); }}>
          <label>{client.mode === "tauri" ? "Host" : "Workspace-relative"} paths · one per line
            <textarea {...technicalInput} rows={4} value={input} onChange={e => edit(e.target.value)}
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
            <div className="input-row"><input {...technicalInput} disabled={busy} value={input} placeholder="rtl/design.f"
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
        <ScanChoices {...{ scan, project }} />
        <div className="actions">
          {imported && <button className="cancel" onClick={() => void perform(detectProject)}>Scan project folder</button>}
          <button className="danger" disabled={disabled || !scan.rtl_files.length} onClick={() => applyScan(scan)}>Replace all sources</button>
          <button className="primary" disabled={disabled || !changes(scan, project)} onClick={() => mergeScan(scan)}>Merge into existing sources</button>
        </div>
      </>}
    </Modal>}
  </>;
}
