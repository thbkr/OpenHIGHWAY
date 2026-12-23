import { useEffect, useRef, useState } from "react";
import { Brush, ClipboardCheck, ChevronDown, Copy, Download, FilePlus2, FolderOpen, History, Save, SaveAll, Stethoscope, Upload } from "lucide-react";
import type {
  DoctorReport, OpenedProject, ProjectManifest, ProjectTemplateInfo, RecentProjectEntry, SaveProjectResponse,
} from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { workspacePath } from "./transport/workspace";
import { Modal, saveShortcut } from "./Modal";
import { exportProject } from "./projectFile";

type Panel = "New from Template" | "Open Project" | "Recent Projects" | "Save Project As" | "Environment Doctor" | "Clean Build";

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

export function ProjectTools({ cleaned, sweepActive, preflight, client, project, path, dirty, locked, setBusy, confirmSwitch, opened, saved, importFile, reportError }: {
  cleaned: () => void;
  sweepActive: boolean;
  preflight: () => void;
  client: OpenHighwayClient;
  project: ProjectManifest;
  path: string;
  dirty: boolean;
  locked: boolean;
  setBusy: (busy: boolean) => void;
  confirmSwitch: () => boolean;
  opened: (value: OpenedProject) => void;
  saved: (value: SaveProjectResponse) => void;
  importFile: (file: File) => void;
  reportError: (message: string) => void;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const upload = useRef<HTMLInputElement>(null);
  const [panel, setPanel] = useState<Panel>();
  const [error, setError] = useState("");
  const [recent, setRecent] = useState<RecentProjectEntry[]>();
  const [templates, setTemplates] = useState<ProjectTemplateInfo[]>();
  const [doctor, setDoctor] = useState<DoctorReport>();
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const [removed, setRemoved] = useState<number>();
  const [retry, setRetry] = useState(0);

  function close() {
    setRemoved(undefined);
    setPanel(undefined);
    setError("");
  }

  useEffect(() => {
    if (!panel) return;
    let active = true;
    async function load() {
      if (panel === "Recent Projects") {
        const data = await client.listRecentProjects();
        if (active) setRecent(data);
      } else if (panel === "New from Template") {
        const data = await client.listTemplates();
        if (active) setTemplates(data);
      } else if (panel === "Environment Doctor") {
        const data = await client.runDoctor(project.target, project.backend_id);
        if (active) setDoctor(data);
      }
    }
    setLoading(true);
    setError("");
    setDoctor(undefined);
    setRecent(undefined);
    setTemplates(undefined);
    load().catch((e) => { if (active) setError(String(e)); })
      .finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, [client, panel, project.target, project.backend_id, retry]);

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
    if (locked || sweepActive || saving) return;
    setBusy(true);
    setSaving(true);
    setError("");
    try {
      const result = await client.cleanProjectWork(project.id, true);
      if (!result.cleaned) throw new Error("Build artifacts were not cleaned.");
      setRemoved(result.removed_bytes);
      cleaned();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
      setSaving(false);
    }
  }

  const pathInput = useRef<HTMLInputElement>(null);
  const [picking, setPicking] = useState(false);

  function suggestedSavePath() {
    return (
      (path || project.top_module).replace(/\.(ohw|json)$/i, "") +
      (path.endsWith(".ohw") ? "-copy" : "") +
      ".ohw"
    );
  }

  function save(as: boolean) {
    if (locked) return;
    if (!as && /\.ohw$/i.test(path)) {
      void perform(async () => saved(await client.saveProject(path, project)));
      return;
    }
    if (client.pickSaveProjectPath) {
      void perform(async () => {
        const picked = await client.pickSaveProjectPath!(suggestedSavePath());
        if (!picked) return;
        const dest = /\.(ohw|json)$/i.test(picked) ? picked : picked + ".ohw";
        saved(await client.saveProjectAs(dest, project));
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

  async function browseDirectory() {
    if (!client.pickDirectory || locked || saving || picking) return;
    setPicking(true);
    setError("");
    try {
      const current = pathInput.current?.value.trim() || undefined;
      const picked = await client.pickDirectory(current);
      if (picked && pathInput.current) pathInput.current.value = picked;
    } catch (e) {
      setError(String(e));
    } finally {
      setPicking(false);
    }
  }

  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (!saveShortcut(e)) return;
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
    if (panel === "Save Project As") {
      void perform(async () => {
        const input = field("path");
        if (!input) throw new Error("Enter a project file name.");
        const dest = projectLocation(/\.ohw$/i.test(input) ? input : input + ".ohw");
        if (dest === path) throw new Error("Choose a new path or use Save.");
        saved(await client.saveProjectAs(dest, project));
      });
    } else if (confirmSwitch()) {
      void perform(async () => {
        if (!field("name")) throw new Error("Enter a project name.");
        opened(await client.createFromTemplate(field("template"), projectLocation(field("path")), field("name")));
      });
    }
  }

  return (
    <>
      <button className="file-button" popoverTarget="file-menu" title={path || "Unbound project"}>
        File {dirty && <span aria-label="Unsaved project" className="dirty">●</span>}<ChevronDown />
      </button>
      <div id="file-menu" className="file-menu panel" popover="auto" ref={menu} onClick={() => menu.current?.hidePopover()}>
        <small>{path || "No project file linked"}</small>
        <fieldset disabled={locked}>
          <button onClick={() => setPanel("New from Template")}><FilePlus2 />New from Template</button>
          <button onClick={openWithPicker}><FolderOpen />Open…</button>
          <button onClick={() => setPanel("Recent Projects")}><History />Recent Projects</button>
          <hr />
          <button onClick={() => save(false)}><Save />Save<small className="push">Ctrl+S</small></button>
          <button onClick={() => save(true)}><SaveAll />Save As…<small className="push">Ctrl+Shift+S</small></button>
          <hr />
          <button onClick={preflight}><ClipboardCheck />Preflight</button>
          <button disabled={sweepActive} onClick={() => setPanel("Clean Build")}><Brush />Clean Build</button>
          <hr />
          <button onClick={() => upload.current?.click()}><Upload />Import project.json</button>
          <button onClick={() => exportProject(project)}><Download />Export project.json</button>
        </fieldset>
      </div>
      <input hidden type="file" accept=".json,application/json" ref={upload} onChange={(e) => {
        const file = e.target.files?.[0];
        e.target.value = "";
        if (file && confirmSwitch()) importFile(file);
      }} />
      <button className="doctor-button" title="Environment Doctor" aria-label="Doctor" onClick={() => setPanel("Environment Doctor")}>
        <Stethoscope /><span>Doctor</span>
      </button>
      {panel && (
        <Modal title={panel} close={close} busy={saving}>
          {loading && <p role="status">Loading…</p>}
          {error && <div className="error" role="alert">{error}</div>}
          {panel === "Clean Build" && <>
            {removed == null ? <>
              <p>Remove build artifacts for <strong>{project.name}</strong>? Sources, run history and sweep history are preserved.</p>
              <code>.openhighway-work/{project.id}/</code>
              <div className="actions">
                <button disabled={saving} className="cancel" onClick={close}>Cancel</button>
                <button className="danger" disabled={locked || sweepActive || saving} onClick={clean}>Clean Build</button>
              </div>
            </> : <p role="status">Cleaned {removed.toLocaleString()} bytes. Run and sweep history retained.</p>}
          </>}
          {doctor && <Doctor report={doctor} />}
          {recent && (
            <div className="recents">
              {!recent.length && <p>No recent projects.</p>}
              {recent.map((entry) => (
                <button key={entry.path} disabled={locked} onClick={() => open(entry.path)}>
                  <FolderOpen /><span>{entry.name}<small>{entry.path}</small></span>
                  <small className="push">{entry.backend_id} · {entry.pdk}</small>
                </button>
              ))}
            </div>
          )}
          {!loading && (panel === "Open Project" || panel === "Save Project As" || templates) && (
            <form onSubmit={(e) => { e.preventDefault(); submit(e.currentTarget); }}>
              {templates && (
                <>
                  {templates.map((t, i) => (
                    <label key={t.id} className="template">
                      <input type="radio" name="template" value={t.id} required defaultChecked={i === 0} />
                      <span>{t.name} · {t.pdk}<small>{t.description}</small><code>{t.id}</code></span>
                    </label>
                  ))}
                  <label>Project name<input name="name" required placeholder="My design" /></label>
                </>
              )}
              <label>
                {templates ? "Destination directory" : panel === "Open Project" ? "Project path (.ohw or .json)" : "New project path (.ohw)"}
                <div className="input-row">
                  <input ref={pathInput} name="path" required spellCheck={false} autoFocus={!templates}
                    placeholder={templates ? "designs/counter" : "designs/counter.ohw"}
                    defaultValue={panel === "Save Project As" ? suggestedSavePath() : ""} />
                  {templates && client.pickDirectory && (
                    <button type="button" className="browse" disabled={locked || saving || picking} onClick={() => void browseDirectory()}>
                      Browse…
                    </button>
                  )}
                </div>
              </label>
              <small>{client.mode === "tauri" ? "Choose a folder or enter an absolute or workspace-relative path." : "Paths are relative to the workspace."}</small>
              <div className="actions">
                <button type="button" className="cancel" onClick={close} disabled={saving}>Cancel</button>
                <button className="primary" disabled={locked || templates?.length === 0}>
                  {templates ? "Create & Open" : panel === "Open Project" ? "Open" : "Save As"}
                </button>
              </div>
            </form>
          )}
          {!loading && (panel === "Environment Doctor" || (error && panel !== "Clean Build" && !templates && !recent && panel !== "Open Project" && panel !== "Save Project As")) && (
            <div className="actions"><button className="cancel" onClick={() => setRetry(retry + 1)}>Run again</button></div>
          )}
        </Modal>
      )}
    </>
  );
}
