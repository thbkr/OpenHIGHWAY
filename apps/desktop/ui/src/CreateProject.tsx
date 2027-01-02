import { technicalInput } from "./desktopInput";
import { friendlyError } from "./friendlyError";
import { useLayoutEffect, useState } from "react";
import { FilePlus2, FolderOpen, FolderPlus } from "lucide-react";
import type { BackendInfo, CreateProjectRequest, DesignDomain, ExecutionTargetConfig } from "./contracts/protocol";
import { layoutFolder, layoutSummary, useLayoutImports, type LayoutImports } from "./layoutImports";
import { effectiveDestination, projectFilePath, projectFolderPreview } from "./projectFile";
import type { OpenHighwayClient } from "./transport/client";
import { workspacePath } from "./transport/workspace";

export function defaultTarget(): ExecutionTargetConfig {
  return /Win/i.test(navigator.platform || navigator.userAgent)
    ? { kind: "docker", image: "", mounts: [] } : { kind: "local" };
}

export function CreateProject({ client, backends, busy, close, create, changed }: {
  client: OpenHighwayClient;
  backends: BackendInfo[];
  busy: boolean;
  close: () => void;
  create: (req: CreateProjectRequest) => void;
  changed: (edited: boolean) => void;
}) {
  const [name, setName] = useState("");
  const [dir, setDir] = useState("");
  const [subdirectory, setSubdirectory] = useState(true);
  const [paths, setPaths] = useState("");
  const [copy, setCopy] = useState(true);
  const [domain, setDomain] = useState<DesignDomain>("digital");
  const [id, setId] = useState("orfs");
  const [pdk, setPdk] = useState("");
  const [kind, setKind] = useState(defaultTarget().kind);
  const [error, fail] = useState("");
  const [picking, setPicking] = useState(false);
  const [ssh, setSsh] = useState(false);
  const edited = !!(name.trim() || dir.trim() || paths.trim()) || ssh;
  // Before the next key press, so that Esc right after typing still asks.
  useLayoutEffect(() => { changed(edited); }, [changed, edited]);
  useLayoutEffect(() => () => changed(false), [changed]);
  const choices = backends.filter(b => b.supported_domains.includes(domain));
  const backend = choices.find(b => b.id === id) ?? choices[0];
  const selected = backend?.supported_pdks.includes(pdk) ? pdk : backend?.supported_pdks[0];
  const location = (path: string) => client.mode === "tauri" ? path : workspacePath(path);

  const imports = useLayoutImports(client, paths);
  const directoryLabel = subdirectory ? "Project location" : "Destination directory";
  let destination = "";
  let pathError = "";
  try {
    const path = dir.trim() || "<destination>";
    const parent = client.mode === "tauri" ? path : workspacePath(path, true) || ".";
    destination = location(effectiveDestination(parent, name, subdirectory));
  } catch (e) { pathError = friendlyError(e); }

  async function browse(what: "destination" | "files" | "folder") {
    setPicking(true);
    fail("");
    try {
      if (what === "destination") {
        const path = await client.pickDirectory!(dir || undefined);
        if (path) setDir(path);
      } else {
        const files = await client.pickImportPaths!(what === "folder");
        setPaths(previous => [previous, ...files].filter(Boolean).join("\n"));
      }
    } catch (e) { fail(friendlyError(e)); }
    finally { setPicking(false); }
  }

  function submit(form: HTMLFormElement) {
    const data = new FormData(form);
    const field = (key: string) => String(data.get(key) ?? "").trim();
    const target: ExecutionTargetConfig = kind === "ssh_remote"
      ? { kind, host: field("host"), user: field("user"), port: Number(field("port")), remote_workdir: field("workdir") }
      : kind === "docker" ? { kind, image: "", mounts: [] } : { kind };
    try {
      fail("");
      if (!name.trim() || pathError || !dir.trim()) return;
      const files = paths.split(/\r?\n/).map(p => p.trim()).filter(Boolean).map(location);
      create({ name: name.trim(), destination_dir: destination, domain, backend_id: backend.id,
        pdk: selected, target, import_paths: [...new Set(files)], copy_sources: copy });
    } catch (e) { fail(friendlyError(e)); }
  }

  return <form className="create-project" onSubmit={e => { e.preventDefault(); submit(e.currentTarget); }}>
    {name && !name.trim() && <small className="red">Enter a project name.</small>}
    <label>Project name<input {...technicalInput} required pattern=".*\S.*" placeholder="My design" value={name} onChange={e => setName(e.target.value)} /></label>
    <label>{directoryLabel}
      <span className="input-row">
        <input {...technicalInput} required aria-label={directoryLabel} value={dir} onChange={e => setDir(e.target.value)}
          placeholder={subdirectory ? "designs" : "designs/my_design"} />
        {client.pickDirectory && <button type="button" className="browse" disabled={picking || busy}
          onClick={() => browse("destination")}>Browse…</button>}
      </span>
    </label>
    <label className="inline-check"><input type="checkbox" checked={subdirectory}
      onChange={e => setSubdirectory(e.target.checked)} />Create project subdirectory</label>
    <div className="folder-preview">
      {pathError ? <small className="amber">{pathError}</small> : <code>{projectFilePath(destination, name)}</code>}
      <small>{projectFolderPreview(domain).join("   ")}</small>
    </div>
    {!choices.length && <small className="amber">No installed backend supports this domain.</small>}
    <div className="project-options">
      <label>Domain<select value={domain} onChange={e => { setDomain(e.target.value as DesignDomain); setPdk(""); }}>
        <option value="digital">Digital</option><option value="analog">Analog</option>
        <option value="mixed_signal">Mixed-Signal</option>
      </select></label>
      <label>Backend<select value={backend?.id ?? ""} onChange={e => { setId(e.target.value); setPdk(""); }}>
        {choices.map(b => <option key={b.id} value={b.id}>{b.id === "librelane" ? "LibreLane" : b.id.toUpperCase()}</option>)}
      </select></label>
      <label>PDK<select value={selected} onChange={e => setPdk(e.target.value)}>
        {backend?.supported_pdks.map(p => <option key={p}>{p}</option>)}
      </select></label>
      <label>Execution target<select value={kind} onChange={e => setKind(e.target.value as typeof kind)}>
        <option value="local">Local</option><option value="docker">Docker</option><option value="ssh_remote">Lab SSH Server</option>
      </select></label>
      {kind === "ssh_remote" && <>
        <label>Host<input {...technicalInput} name="host" required pattern="[^\s\-]\S*" onChange={() => setSsh(true)} /></label>
        <label>User<input {...technicalInput} name="user" pattern="[^\s\-]\S*" placeholder="Optional — uses ~/.ssh/config" onChange={() => setSsh(true)} /></label>
        <label>Port<input {...technicalInput} name="port" type="number" min="1" max="65535" required defaultValue="22" /></label>
        <label>Remote directory<input {...technicalInput} name="workdir" required defaultValue="~/openhighway" /></label>
      </>}
    </div>
    <label>Initial files and folders (optional)
      <textarea {...technicalInput} rows={3} placeholder="One file or folder per line" value={paths} onChange={e => setPaths(e.target.value)} />
    </label>
    {domain === "digital" && paths.trim() && <small className="amber" role="status">
      Digital projects skip SPICE sources (.spice, .sp) in imported folders. Choose Mixed-Signal to include them.
    </small>}
    {imports && <ImportedLayouts {...{ imports, domain, copy }} />}
    <small>When copying, Add Folder preserves subdirectories under sources/. Add Files groups files by role
      in sources/rtl, sources/include, sources/analog, sim, constraints, or macros. Layouts (.gds, .oas, .oasis, .mag) go
      to {layoutFolder(domain)}.</small>
    {client.pickImportPaths ? <div className="input-row">
      <button type="button" className="browse" disabled={busy || picking} onClick={() => browse("files")}><FilePlus2 />Add Files</button>
      <button type="button" className="browse" disabled={busy || picking} onClick={() => browse("folder")}><FolderPlus />Add Folder</button>
    </div> : <small>Use workspace-relative paths for the destination and imports.</small>}
    <label className="inline-check"><input type="checkbox" checked={copy} onChange={e => setCopy(e.target.checked)} />Copy sources into project</label>
    {error && <div className="error" role="alert">{error}</div>}
    <div className="actions">
      <button className="cancel" type="button" disabled={busy} onClick={close}>Cancel</button>
      <button className="primary" disabled={busy || picking || !name.trim() || !dir.trim() || !!pathError || !selected}>
        <FolderOpen />{busy ? "Creating…" : "Create & Open"}
      </button>
    </div>
  </form>;
}

/** The layouts that come along, and where the project keeps them. */
function ImportedLayouts({ imports, domain, copy }: { imports: LayoutImports; domain: DesignDomain; copy: boolean }) {
  const { files, notes } = layoutSummary(imports, domain, copy);
  const shown = files.slice(0, 6);
  if (!files.length && !imports.unread.length) return null;
  return <div className="folder-preview" role="status" aria-label="Imported layouts">
    {files.length > 0 && <>
      <strong>{files.length} layout{files.length > 1 && "s"} {copy ? "will be imported" : "will be used"}</strong>
      {shown.map(({ path, name, folder }) => <code key={path} title={path}>{copy ? name + " → " + folder : path}</code>)}
      {files.length > shown.length && <small>+{files.length - shown.length} more</small>}
      <small>{notes.join(" ")}</small>
    </>}
    {imports.unread.length > 0 && <small>
      Layouts (.gds, .oas, .oasis, .mag) inside {imports.unread.join(", ")} are imported to {layoutFolder(domain)} as well.
    </small>}
  </div>;
}
