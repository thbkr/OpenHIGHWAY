import { useEffect, useRef, useState } from "react";
import { Brush, ClipboardCheck, ChevronDown, Copy, Download, FilePlus2, FolderOpen, History, Save, SaveAll, Stethoscope, Upload } from "lucide-react";
import type {
  DoctorReport, ExecutionTargetConfig, OpenedProject, ProjectManifest, BackendInfo, RecentProjectEntry, SaveProjectResponse,
} from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { workspacePath } from "./transport/workspace";
import { CreateProject, defaultTarget } from "./CreateProject";
import { Modal, saveShortcut } from "./Modal";
import { exportProject } from "./projectFile";

type Panel = "Create New Project" | "Open Project" | "Recent Projects" | "Save Project As" | "Environment Doctor" | "Clean Build";

function Doctor({ report }: { report: DoctorReport }) {
  const [copied, setCopied] = useState("");
  return (
    <div className="doctor">
      <h3>{report.target_kind} <span className={report.ready ? "green" : "amber"}>{report.ready ? "Ready" : "Needs attention"}</span></h3>
      {report.checks.map((check) => (
        <section key={check.id}>
          <h3>
            <span className={check.status === "ok" ? "green" : check.status === "warning" ? "amber" : "red"}>
              {check.status}
            </span>
            {check.label}
          </h3>
          <p>{check.detail}</p>
          {check.hint && <p>{check.hint}</p>}
          {check.command_hint && (
            <div>
              <code>{check.command_hint}</code>
              <button type="button" onClick={async () => {
                try {
                  await navigator.clipboard.writeText(check.command_hint!);
                  setCopied(check.id);
                } catch {
                  setCopied("unavailable");
                }
              }}><Copy />{copied === check.id ? "Copied" : "Copy"}</button>
            </div>
          )}
        </section>
      ))}
      {copied === "unavailable" && <small>Clipboard unavailable. Select the command to copy it.</small>}
    </div>
  );
}

export function Brand() {
  return <div className="brand">
    <svg width="32" height="32" viewBox="0 0 32 32" fill="none" aria-hidden="true">
      <path fill="currentColor" d="M9 3h6L5 29H0zM26 3h6L22 29h-6zM13 13h9l-2 6h-9z" />
    </svg>
    Open<span>HIGHWAY</span>
  </div>;
}

type Props = {
  client: OpenHighwayClient;
  backends: BackendInfo[];
  locked: boolean;
  setBusy: (busy: boolean) => void;
  confirmSwitch: () => boolean;
  opened: (value: OpenedProject) => void;
  reportError: (message: string) => void;
} & ({ project?: undefined } | {
  project: ProjectManifest;
  path: string;
  dirty: boolean;
  cleaned: () => void;
  resetLayout: () => void;
  toManager: () => void;
  sweepActive: boolean;
  preflight: () => void;
  saved: (value: SaveProjectResponse) => void;
  importFile: (file: File) => void;
});

export function ProjectTools(props: Props) {
  const { client, backends, project, locked, setBusy, confirmSwitch, opened, reportError } = props;
  const path = project ? props.path : "";
  const menu = useRef<HTMLDivElement>(null);
  const upload = useRef<HTMLInputElement>(null);
  const [panel, setPanel] = useState<Panel>();
  const [error, setError] = useState("");
  const [recent, setRecent] = useState<RecentProjectEntry[]>();
  const [inspectTarget, setInspectTarget] = useState<ExecutionTargetConfig>();
  const [inspectBackend, setInspectBackend] = useState<string>();
  const doctorTarget = inspectTarget ?? project?.target ?? defaultTarget();
  const doctorBackend = inspectBackend ?? project?.backend_id ?? backends.find(b => b.id === "orfs")?.id ?? backends[0]?.id;
  const [doctor, setDoctor] = useState<DoctorReport>();
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [removed, setRemoved] = useState<number>();
  const [retry, setRetry] = useState(0);

  function close() {
    setRemoved(undefined);
    setInspectTarget(undefined);
    setInspectBackend(undefined);
    setPanel(undefined);
    setError("");
  }

  useEffect(() => {
    if (!panel && project) return;
    let active = true;
    async function load() {
      if (!panel || panel === "Recent Projects") {
        const data = await client.listRecentProjects();
        if (active) setRecent(data);
      } else if (panel === "Environment Doctor") {
        const data = await client.runDoctor(doctorTarget, doctorBackend);
        if (active) setDoctor(data);
      }
    }
    setLoading(true);
    setError("");
    setDoctor(undefined);
    if (project) setRecent(undefined);
    load().catch((e) => { if (active) setError(String(e)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [client, panel, project?.target, project?.backend_id, inspectTarget, inspectBackend, retry]);

  async function perform(action: () => Promise<void>) {
    if (locked) return;
    setBusy(true);
    setSaving(true);
    setError("");
    try {
      await action();
      close();
    } catch (e) {
      if (panel) setError(String(e));
      else reportError(String(e));
    } finally {
      setBusy(false);
      setSaving(false);
    }
  }

  async function clean() {
    if (!project || locked || props.sweepActive || saving) return;
    setBusy(true);
    setSaving(true);
    setError("");
    try {
      const result = await client.cleanProjectWork(project.id, true);
      if (!result.cleaned) throw new Error("Build artifacts were not cleaned.");
      setRemoved(result.removed_bytes);
      props.cleaned();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
      setSaving(false);
    }
  }



  function suggestedSavePath() {
    return (
      (path || project?.top_module || "project").replace(/\.(ohw|json)$/i, "") +
      (path.endsWith(".ohw") ? "-copy" : "") +
      ".ohw"
    );
  }

  function save(as: boolean) {
    if (!project || locked) return;
    if (!as && /\.ohw$/i.test(path)) {
      void perform(async () => props.saved(await client.saveProject(path, project)));
      return;
    }
    if (client.pickSaveProjectPath) {
      void perform(async () => {
        const picked = await client.pickSaveProjectPath!(suggestedSavePath());
        if (!picked) return;
        const dest = /\.(ohw|json)$/i.test(picked) ? picked : picked + ".ohw";
        props.saved(await client.saveProjectAs(dest, project));
      });
    } else {
      setPanel("Save Project As");
    }
  }

  function openWithPicker() {
    if (locked) return;
    if (client.pickProjectFile) {
      if (!confirmSwitch()) return;
      void perform(async () => {
        const picked = await client.pickProjectFile!();
        if (picked) opened(await client.openProject(picked));
      });
    } else {
      setPanel("Open Project");
    }
  }

  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (!project || !saveShortcut(e)) return;
      e.preventDefault();
      if (e.repeat || document.querySelector("dialog[open]")) return;
      menu.current?.hidePopover();
      save(e.shiftKey);
    }
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  });

  function open(file: string) {
    if (confirmSwitch()) void perform(async () => opened(await client.openProject(file)));
  }

  const [launch, setLaunch] = useState(0);
  useEffect(() => {
    if (!client.onLaunchProject) return;
    let active = true;
    const notify = () => { if (active) setLaunch((n) => n + 1); };
    const subscription = client.onLaunchProject(notify);
    subscription.then(notify, (e) => { if (active) reportError(String(e)); });
    return () => {
      active = false;
      void subscription.then((stop) => stop(), () => {});
    };
  }, [client, reportError]);

  useEffect(() => {
    if (!launch || locked || panel || !client.takeLaunchProject) return;
    setLaunch(0);
    void perform(async () => {
      const file = await client.takeLaunchProject!();
      if (file && confirmSwitch()) opened(await client.openProject(file));
    });
  }, [launch, locked, panel]);

  function projectLocation(input: string) {
    return client.mode === "tauri" ? input : workspacePath(input);
  }

  function submit(form: HTMLFormElement) {
    const data = new FormData(form);
    const field = (key: string) => String(data.get(key) ?? "").trim();
    if (panel === "Open Project") return open(field("path"));
    if (project && panel === "Save Project As") {
      void perform(async () => {
        const input = field("path");
        if (!input) throw new Error("Enter a project file name.");
        const dest = projectLocation(/\.ohw$/i.test(input) ? input : input + ".ohw");
        if (dest === path) throw new Error("Choose a new path or use Save.");
        props.saved(await client.saveProjectAs(dest, project));
      });
    }
  }

  const recentList = <div className="recents">
    {recent && !recent.length && <p>No recent projects. Create a project or open an .ohw file to get started.</p>}
    {recent?.map(entry => (
      <button key={entry.path} disabled={locked} onClick={() => open(entry.path)}>
        <FolderOpen /><span>{entry.name}<small>{entry.path}</small></span>
        <span>{entry.backend_id} · {entry.pdk}<small>{new Date(entry.opened_at).toLocaleString()}</small></span>
      </button>
    ))}
  </div>;

  return (
    <>
      {!project ? <section className="manager">
        <Brand />
        <h1>Project Manager</h1>
        <div className="manager-grid">
          <fieldset className="actions" disabled={locked}>
            <button className="primary" onClick={() => setPanel("Create New Project")}><FilePlus2 />Create New Project</button>
            <button className="cancel" onClick={openWithPicker}><FolderOpen />Open Project (.ohw)</button>
            <button onClick={() => setPanel("Environment Doctor")}><Stethoscope />Environment Doctor</button>
          </fieldset>
          <section className="panel">
            <h2><History />Recent Projects</h2>
            {!panel && loading && <p role="status">Loading…</p>}
            {!panel && error && <div className="error" role="alert">{error}<button onClick={() => setRetry(retry + 1)}>Retry</button></div>}
            {recentList}
          </section>
        </div>
      </section> : <>
        <button className="file-button" popoverTarget="file-menu" title={path || "Unbound project"}>
          File {props.dirty && <span aria-label="Unsaved project" className="dirty">●</span>}<ChevronDown />
        </button>
        <div id="file-menu" className="file-menu panel" popover="auto" ref={menu} onClick={() => menu.current?.hidePopover()}>
          <small>{path || "No project file linked"}</small>
          <button onClick={props.resetLayout}>Reset Layout</button>
          <fieldset disabled={locked}>
            <button onClick={() => setPanel("Create New Project")}><FilePlus2 />Create New Project</button>
            <button onClick={openWithPicker}><FolderOpen />Open…</button>
            <button onClick={() => setPanel("Recent Projects")}><History />Recent Projects</button>
            <button onClick={() => { if (confirmSwitch()) props.toManager(); }}>Project Manager</button>
            <hr />
            <button onClick={() => save(false)}><Save />Save<small className="push">Ctrl+S</small></button>
            <button onClick={() => save(true)}><SaveAll />Save As…<small className="push">Ctrl+Shift+S</small></button>
            <hr />
            <button onClick={props.preflight}><ClipboardCheck />Preflight</button>
            <button disabled={props.sweepActive} onClick={() => setPanel("Clean Build")}><Brush />Clean Build</button>
            <hr />
            <button onClick={() => upload.current?.click()}><Upload />Import project.json</button>
            <button onClick={() => exportProject(project)}><Download />Export project.json</button>
          </fieldset>
        </div>
        <input hidden type="file" accept=".json,application/json" ref={upload} onChange={(e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (file && confirmSwitch()) props.importFile(file);
        }} />
        <button className="doctor-button" title="Environment Doctor" aria-label="Doctor" onClick={() => setPanel("Environment Doctor")}>
          <Stethoscope /><span>Doctor</span>
        </button>
      </>}
      {panel && (
        <Modal title={panel} close={close} busy={saving}>
          {panel === "Environment Doctor" && <div className="doctor-controls">
            <label>Target
              <select value={doctorTarget.kind} onChange={e => {
                const kind = e.target.value;
                setInspectTarget(project?.target.kind === kind ? project.target :
                  kind === "docker" ? { kind, image: "", mounts: [] } : { kind: "local" });
              }}>
                <option value="local">Local</option>
                <option value="docker">Docker</option>
                {project?.target.kind === "ssh_remote" && <option value="ssh_remote">Project SSH target</option>}
              </select>
            </label>
            <label>Backend
              <select value={doctorBackend} onChange={e => setInspectBackend(e.target.value)}>
                {backends.map(({ id }) => <option key={id} value={id}>{id}</option>)}
              </select>
            </label>
          </div>}
          {loading && <p role="status">Loading…</p>}
          {error && <div className="error" role="alert">{error}</div>}
          {project && panel === "Clean Build" && <>
            {removed == null ? <>
              <p>Remove build artifacts for <strong>{project.name}</strong>? Sources, run history and sweep history are preserved.</p>
              <p className="amber">On backends that support trial cleanup, cleaning without Keep history also removes saved Auto-Tune trial directories.</p>
              <code>.openhighway-work/{project.id}/</code>
              <div className="actions">
                <button disabled={saving} className="cancel" onClick={close}>Cancel</button>
                <button className="danger" disabled={locked || props.sweepActive || saving} onClick={clean}>Clean Build</button>
              </div>
            </> : <p role="status">Cleaned {removed.toLocaleString()} bytes. Run and sweep history retained.</p>}
          </>}
          {doctor && <Doctor report={doctor} />}
          {panel === "Recent Projects" && recentList}
          {panel === "Create New Project" && <CreateProject {...{ client, backends, close }} busy={locked || saving}
            create={req => {
              if (confirmSwitch()) void perform(async () => opened(await client.createProject(req)));
            }} />}
          {!loading && (panel === "Open Project" || panel === "Save Project As") && (
            <form onSubmit={(e) => { e.preventDefault(); submit(e.currentTarget); }}>
              <label>
                {panel === "Open Project" ? "Project path (.ohw or .json)" : "New project path (.ohw)"}
                <div className="input-row">
                  <input name="path" required spellCheck={false} autoFocus
                    placeholder="designs/counter.ohw"
                    defaultValue={panel === "Save Project As" ? suggestedSavePath() : ""} />
                </div>
              </label>
              <small>{client.mode === "tauri" ? "Choose a folder or enter an absolute or workspace-relative path." : "Paths are relative to the workspace."}</small>
              <div className="actions">
                <button type="button" className="cancel" onClick={close} disabled={saving}>Cancel</button>
                <button className="primary" disabled={locked}>
                  {panel === "Open Project" ? "Open" : "Save As"}
                </button>
              </div>
            </form>
          )}
          {!loading && (panel === "Environment Doctor" || (error && panel === "Recent Projects" && !recent)) && (
            <div className="actions"><button className="cancel" onClick={() => setRetry(retry + 1)}>Run again</button></div>
          )}
        </Modal>
      )}
    </>
  );
}
