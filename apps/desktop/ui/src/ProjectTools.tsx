import { shortcut, technicalInput } from "./desktopInput";
import { confirmAction } from "./confirmAction";
import { friendlyError } from "./friendlyError";
import { useEffect, useEffectEvent, useRef, useState } from "react";
import { Brush, ClipboardCheck, ChevronDown, Copy, Download, FilePlus2, FolderOpen, History, Save, SaveAll, Stethoscope, Upload } from "lucide-react";
import type {
  DoctorReport, ProjectTemplateInfo, ExecutionTargetConfig, OpenedProject, ProjectManifest, BackendInfo, RecentProjectEntry,
} from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { CreateProject, defaultTarget } from "./CreateProject";
import { Modal, saveShortcut } from "./Modal";
import { exportProject, fileName, saveDestination, suggestedSavePath } from "./projectFile";

type Panel = "Open Example Project" | "Create New Project" | "Open Project" | "Recent Projects" | "Save Project As" | "Environment Doctor" | "Clean Build";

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
  switchLocked?: boolean;
  setBusy: (busy: boolean) => void;
  confirmSwitch: () => Promise<boolean>;
  opened: (value: OpenedProject, created?: boolean) => void;
  reportError: (message: string) => void;
} & ({ project?: undefined } | {
  project: ProjectManifest;
  path: string;
  dirty: boolean;
  cleaned: (keepHistory: boolean) => void;
  resetLayout: () => void;
  toManager: () => void;
  sweepActive: boolean;
  preflight: () => void;
  /** Save the open source and the project. False means the project needs Save As. */
  save: () => Promise<boolean>;
  saveAs: (path: string) => Promise<void>;
  importFile: (file: File) => void;
  exported: (path: string | null) => void;
});

export function ProjectTools(props: Props) {
  const { client, backends, project, locked, switchLocked = locked, setBusy, confirmSwitch, opened, reportError } = props;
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
  const [keepHistory, keep] = useState(true);
  const [examples, setExamples] = useState<ProjectTemplateInfo[]>([]);
  const [example, choose] = useState<ProjectTemplateInfo>();
  const [directory, setDirectory] = useState("");
  const [removed, setRemoved] = useState<number>();
  const [retry, setRetry] = useState(0);
  // Unsaved input in the Create New Project form.
  const [draft, setDraft] = useState(false);

  async function dismiss() {
    if (panel === "Create New Project" && draft && !await confirmAction("Discard the new project details?")) return;
    close();
  }

  function close() {
    setRemoved(undefined);
    keep(true);
    setDirectory("");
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
      } else if (panel === "Open Example Project") {
        const data = await client.listTemplates();
        if (active) { setExamples(data); choose(data[0]); }
      } else if (panel === "Environment Doctor") {
        const data = await client.runDoctor(doctorTarget, doctorBackend);
        if (active) setDoctor(data);
      }
    }
    setLoading(true);
    setError("");
    setDoctor(undefined);
    if (project) setRecent(undefined);
    load().catch((e) => { if (active) setError(friendlyError(e)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [client, panel, project?.target, project?.backend_id, inspectTarget, inspectBackend, retry]);

  async function perform(action: () => Promise<void>) {
    if (switchLocked || saving) return;
    setBusy(true);
    setSaving(true);
    setError("");
    try {
      await action();
      close();
    } catch (e) {
      if (panel) setError(friendlyError(e));
      else reportError(friendlyError(e));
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
      const result = await client.cleanProjectWork(project.id, keepHistory);
      if (!result.cleaned) throw new Error("Build artifacts were not cleaned.");
      setRemoved(result.removed_bytes);
      props.cleaned(keepHistory);
    } catch (e) {
      setError(friendlyError(e));
    } finally {
      setBusy(false);
      setSaving(false);
    }
  }

  async function save(as: boolean) {
    if (!project) return;
    if (!as && await props.save()) return;
    if (locked) return;
    if (client.pickSaveProjectPath) {
      void perform(async () => {
        const picked = await client.pickSaveProjectPath!(suggestedSavePath(path, project));
        if (picked) await props.saveAs(/\.(ohw|json)$/i.test(picked) ? picked : picked + ".ohw");
      });
    } else {
      setPanel("Save Project As");
    }
  }

  async function openWithPicker() {
    if (switchLocked) return;
    if (client.pickProjectFile) {
      if (!await confirmSwitch()) return;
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
      void save(e.shiftKey);
    }
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  });

  async function open(file: string) {
    if (await confirmSwitch()) void perform(async () => opened(await client.openProject(file)));
  }

  const [launch, setLaunch] = useState(0);
  const [pendingOpen, offerOpen] = useState("");
  const handleLaunch = useEffectEvent((file: string, deferred: boolean) => {
    if (deferred || switchLocked || panel || saving) offerOpen(file);
    else void open(file);
  });
  useEffect(() => {
    if (!client.onLaunchProject) return;
    let active = true;
    const notify = () => { if (active) setLaunch((n) => n + 1); };
    const subscription = client.onLaunchProject(notify);
    subscription.then(notify, (e) => { if (active) reportError(friendlyError(e)); });
    return () => {
      active = false;
      void subscription.then((stop) => stop(), () => {});
    };
  }, [client, reportError]);

  useEffect(() => {
    if (!launch || !client.takeLaunchProject) return;
    const deferred = !!(switchLocked || panel || saving);
    setLaunch(0);
    void client.takeLaunchProject().then(file => {
      if (file) handleLaunch(file, deferred);
    }, e => reportError(friendlyError(e)));
  }, [launch, client]);

  function submit(form: HTMLFormElement) {
    const data = new FormData(form);
    const field = (key: string) => String(data.get(key) ?? "").trim();
    if (panel === "Open Project") return open(field("path"));
    if (project && !locked && panel === "Save Project As") {
      void perform(async () => {
        const dest = saveDestination(field("path"), client.mode === "tauri");
        if (dest === path) throw new Error("Choose a new path or use Save.");
        await props.saveAs(dest);
      });
    }
  }

  const recentList = <div className="recents">
    {recent && !recent.length && <p>No recent projects. Create a project or open an .ohw file to get started.</p>}
    {recent?.map(entry => (
      <button key={entry.path} disabled={switchLocked} onClick={() => open(entry.path)}>
        <FolderOpen /><span>{entry.name}<small>{entry.path}</small></span>
        <span>{entry.backend_id} · {entry.pdk}<small>{new Date(entry.opened_at).toLocaleString()}</small></span>
      </button>
    ))}
  </div>;

  return (
    <>
      {pendingOpen && <div className="save-notice launch-notice" role="status">
        {switchLocked ? "Open after the current job finishes" : "Project requested"} ·
        <button disabled={switchLocked || saving || !!panel} title={pendingOpen}
          onClick={() => { offerOpen(""); void open(pendingOpen); }}>Open {fileName(pendingOpen)}</button>
        <button aria-label="Dismiss open request" onClick={() => offerOpen("")}>Dismiss</button>
      </div>}
      {!project ? <section className="manager">
        <Brand />
        <h1>Project Manager</h1>
        <div className="manager-grid">
          <fieldset className="actions" disabled={locked}>
            <button className="primary" onClick={() => setPanel("Create New Project")}><FilePlus2 />Create New Project</button>
            <button className="cancel" onClick={openWithPicker}><FolderOpen />Open Project (.ohw)</button>
            <button className="example-link" onClick={() => setPanel("Open Example Project")}><FolderOpen />Open Example Project…</button>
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
          <fieldset disabled={switchLocked}>
            <button onClick={() => setPanel("Create New Project")}><FilePlus2 />Create New Project</button>
            <button onClick={() => setPanel("Open Example Project")}><FolderOpen />Open Example Project…</button>
            <button onClick={openWithPicker}><FolderOpen />Open…</button>
            <button onClick={() => setPanel("Recent Projects")}><History />Recent Projects</button>
            <button onClick={async () => { if (await confirmSwitch()) props.toManager(); }}>Project Manager</button>
          </fieldset>
          <fieldset disabled={locked}>
            <hr />
            <button onClick={() => void save(false)}><Save />Save<small className="push">{shortcut("S")}</small></button>
            <button onClick={() => void save(true)}><SaveAll />Save As…<small className="push">{shortcut("S", true)}</small></button>
            <hr />
            <button onClick={props.preflight}><ClipboardCheck />Preflight</button>
            <button disabled={props.sweepActive} onClick={() => setPanel("Clean Build")}><Brush />Clean Build</button>
            <hr />
            <button onClick={() => upload.current?.click()}><Upload />Import project.json</button>
            <button disabled={saving} onClick={async () => {
              setSaving(true);
              props.exported(null);
              try {
                const path = await exportProject(project, props.path);
                if (path !== null) props.exported(path);
              } catch (e) {
                reportError(friendlyError(e));
              } finally {
                setSaving(false);
              }
            }}><Download />Export project.json</button>
          </fieldset>
        </div>
        <input hidden type="file" accept=".json,application/json" ref={upload} onChange={async (e) => {
          const file = e.target.files?.[0];
          e.target.value = "";
          if (file && await confirmSwitch()) props.importFile(file);
        }} />
        <button className="doctor-button" title="Environment Doctor" aria-label="Doctor" onClick={() => setPanel("Environment Doctor")}>
          <Stethoscope /><span>Doctor</span>
        </button>
      </>}
      {panel && (
        <Modal title={panel} close={dismiss} busy={saving}>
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
              <p>Remove build artifacts for <strong>{project.name}</strong> from <code>.openhighway-work/{project.id}/</code>?</p>
              <p>Clean Build also removes unreferenced imported macro view folders (<code>macros/*/views-&lt;uuid&gt;</code>).
                Sources and active macro files are preserved.</p>
              <label><input type="checkbox" checked={keepHistory} disabled={saving} onChange={e => keep(e.target.checked)} />Keep run history</label>
              <p className="amber">Clearing history also removes run snapshots and saved Auto-Tune trial directories.</p>
              <div className="actions">
                <button disabled={saving} className="cancel" onClick={close}>Cancel</button>
                <button className="danger" disabled={locked || props.sweepActive || saving} onClick={clean}>Clean Build</button>
              </div>
            </> : <p role="status">Cleaned {removed.toLocaleString()} bytes. History {keepHistory ? "retained" : "removed"}.</p>}
          </>}
          {doctor && <Doctor report={doctor} />}
          {panel === "Recent Projects" && recentList}
          {panel === "Open Example Project" && !loading && (example ?
            <form className="create-project" onSubmit={async e => {
              e.preventDefault();
              if (directory.trim() && await confirmSwitch()) void perform(async () =>
                opened(await client.createFromTemplate(example.id, directory.trim(), example.name)));
            }}>
              <label>Example<select value={example.id} onChange={e => choose(examples.find(t => t.id === e.target.value))}>
                {examples.map(t => <option key={t.id} value={t.id}>{t.name} · {t.pdk}</option>)}
              </select></label>
              <p>{example.description}</p>
              <label>Destination directory<input {...technicalInput} required value={directory} onChange={e => setDirectory(e.target.value)} /></label>
              {client.pickDirectory && <button type="button" onClick={async () => {
                try { const path = await client.pickDirectory?.(); if (path) setDirectory(path); }
                catch (e) { setError(friendlyError(e)); }
              }}>Browse…</button>}
              <small>Choose an empty directory for the example and its source files.</small>
              <button className="primary" disabled={switchLocked || saving || !directory.trim()}>Open Example Project</button>
            </form> : !error && <p>No examples available.</p>)}
          {panel === "Create New Project" && <CreateProject {...{ client, backends }} close={dismiss} changed={setDraft} busy={switchLocked || saving}
            create={async req => {
              if (await confirmSwitch()) void perform(async () => opened(await client.createProject(req), true));
            }} />}
          {!loading && (panel === "Open Project" || panel === "Save Project As") && (
            <form onSubmit={(e) => { e.preventDefault(); submit(e.currentTarget); }}>
              <label>
                {panel === "Open Project" ? "Project path (.ohw or .json)" : "New project path (.ohw)"}
                <div className="input-row">
                  <input {...technicalInput} name="path" required
                    placeholder="designs/counter.ohw"
                    defaultValue={panel === "Save Project As" ? suggestedSavePath(path, project) : ""} />
                </div>
              </label>
              <small>{client.mode === "tauri" ? "Choose a folder or enter an absolute or workspace-relative path." : "Paths are relative to the workspace."}</small>
              <div className="actions">
                <button type="button" className="cancel" onClick={close} disabled={saving}>Cancel</button>
                <button className="primary" disabled={panel === "Open Project" ? switchLocked : locked}>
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
