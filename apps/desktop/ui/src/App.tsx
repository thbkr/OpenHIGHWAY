import { lazy, Suspense, useEffect, useMemo, useState } from "react";
import {
  Activity,
  ChartNoAxesCombined,
  ChevronDown,
  CircuitBoard,
  Cpu,
  FolderClosed,
  Layers3,
  Monitor,
  Play,
  Settings,
  SlidersHorizontal,
  Square,
  Workflow,
  AudioLines,
  ChartScatter,
  type LucideIcon,
} from "lucide-react";
import type {
  ConfigSchema,
  FlowGraph,
  GeneratedConfigBundle,
  ProjectManifest,
  QuickFixAction,
  OpenedProject,
  StageCheckpoint,
  SimProfile,
} from "./contracts/protocol";
import { createClient } from "./transport/client";
import { topModuleError } from "./hdl";
import { Config } from "./Config";
import { Diagnostics, useDiagnostics } from "./Diagnostics";
import type { SourceLocation } from "./Sources";
import { hasFinalGds, useVerification } from "./Verification";
import { Waveforms } from "./Waveforms";
import { Sweep } from "./Sweep";
import { Dashboard } from "./Dashboard";
import { Dock, Navigator } from "./FlowPanels";
import { Layout, layoutDocument } from "./Layout";
import { TargetSettings, type ConfigurableTarget } from "./TargetSettings";
import { Preflight } from "./Preflight";
import { Brand, ProjectTools } from "./ProjectTools";
import { parseProject } from "./projectFile";
import { useFlow } from "./useFlow";
import "./style.css";

const Sources = lazy(() => import("./Sources"));
const tabs = [
  ["Sources", FolderClosed],
  ["Flow Config", SlidersHorizontal],
  ["PPA & Timing", ChartNoAxesCombined],
  ["Layout", Layers3],
  ["Waveforms", AudioLines],
  ["Sweep", ChartScatter],
] as const;
const hardware = { discrete_gpu: "dGPU", integrated_gpu: "iGPU", cpu_fallback: "CPU Fallback" };
const defaultTargets: Record<string, ConfigurableTarget> = {
  docker: { kind: "docker", image: "", mounts: [] },
  ssh_remote: {
    kind: "ssh_remote",
    host: "",
    user: "",
    remote_workdir: "~/openhighway",
    port: 22,
  },
};
const backendNames: Record<string, string> = { orfs: "ORFS", librelane: "LibreLane", spice: "SPICE" };

function Picker({
  label,
  detail,
  icon: Icon,
  value,
  choices,
  change,
}: {
  label: string;
  detail?: string;
  icon: LucideIcon;
  value: string;
  choices: string[][];
  change: (id: string) => void;
}) {
  return (
    <label className="picker">
      <Icon />
      <span title={detail}>{label}{detail && " · " + detail}</span>
      <select
        aria-label={label}
        title={choices.find(([id]) => id === value)?.[1]}
        value={value}
        onChange={(e) => change(e.target.value)}
      >
        {choices.map(([id, name]) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </select>
      <ChevronDown />
    </label>
  );
}

async function loadServices() {
  const client = await createClient();
  const [hw, backends] = await Promise.all([client.probeHardware(), client.listBackends()]);
  const demo = client.mode === "mock" ? await import("./transport/mockClient") : undefined;
  return { client, hw, backends, demo };
}

export function App() {
  const [initial, setInitial] = useState<OpenedProject>();
  const [busy, setBusy] = useState(false);
  const [services, connect] = useState<Awaited<ReturnType<typeof loadServices>>>();
  const [error, fail] = useState("");
  useEffect(() => {
    let active = true;
    loadServices()
      .then((value) => {
        if (active) connect(value);
      })
      .catch((e) => {
        if (active) fail(String(e));
      });
    return () => {
      active = false;
    };
  }, []);
  if (!services) return <div className="loading">{error || "Connecting to OpenHIGHWAY…"}</div>;
  if (services.demo)
    return <Workbench {...services} initial={{ project: services.demo.projects[0], path: "", runs: services.demo.runs }} />;
  if (!initial) return <>
    <ProjectTools client={services.client} backends={services.backends} locked={busy} setBusy={setBusy}
      reportError={fail} confirmSwitch={() => true} opened={value => {
        if (!services.backends.some(b => b.id === value.project.backend_id)) throw new Error("Unsupported project backend.");
        setInitial(value);
      }} />
    {error && <div role="alert" className="error">{error}<button onClick={() => fail("")}>Dismiss</button></div>}
  </>;
  return <Workbench {...services} initial={initial} />;
}

function Workbench({ client, hw, backends, demo, initial }: Awaited<ReturnType<typeof loadServices>> & { initial: OpenedProject }) {
  const first = initial.project;
  const [projectPath, bind] = useState(initial.path);
  const [snapshot, setSnapshot] = useState(first);
  const [sourceDirty, setSourceDirty] = useState(false);
  const [opened, setOpened] = useState(0);
  const [location, goTo] = useState<SourceLocation>();
  const [modules, setModules] = useState<string[]>([]);
  const [preflight, check] = useState<{ target?: string; auto: boolean }>();
  const [cleanRevision, bumpCleanRevision] = useState(0);
  const [rerun, queueRun] = useState<{ manifest: ProjectManifest; node: string }>();
  const [showSources, setShowSources] = useState(false);
  const [checkpoints, setCheckpoints] = useState<StageCheckpoint[]>([]);
  const [checkpointError, setCheckpointError] = useState("");
  const [artifact, setArtifact] = useState<string>();
  const [layoutRevision, setLayoutRevision] = useState(0);
  const [checkpointRevision, reloadCheckpoints] = useState(0);
  const [catalog, setCatalog] = useState(() => demo
    ? demo.projects.map(project => ({ project, path: "" })) : [{ project: first, path: projectPath }]);
  const [sourceBusy, setSourceBusy] = useState(false);
  const [projectBusy, setProjectBusy] = useState(false);
  const [projectError, setProjectError] = useState("");
  const [project, setProject] = useState(first);
  const [targets, setTargets] = useState<Record<string, ProjectManifest["target"] | undefined>>({});
  const [editing, edit] = useState<ConfigurableTarget>();
  const [schema, setSchema] = useState<ConfigSchema>();
  const [plan, setPlan] = useState<{
    graph: FlowGraph;
    bundle: GeneratedConfigBundle;
    project: ProjectManifest;
  }>();
  const [tab, setTab] = useState("PPA & Timing");
  const [stage, setStage] = useState<string>();
  const [collapsed, collapse] = useState(false);
  const [error, fail] = useState("");
  const [retry, refresh] = useState(0);
  // Profile changes must not invalidate a flow plan or reconnect its event stream.
  const [profileUpdate, setProfileUpdate] = useState<Pick<ProjectManifest, "sim_profiles" | "updated_at">>();
  const [simBusy, setSimBusy] = useState(false);
  const [showWaves, setShowWaves] = useState(false);
  const manifest = useMemo(() => profileUpdate ? { ...project, ...profileUpdate } : project, [project, profileUpdate]);
  const dirty = JSON.stringify(snapshot) !== JSON.stringify(manifest);
  const backend = backends.find((b) => b.id === project.backend_id)!;
  const topError = topModuleError(project.top_module);
  const current = plan?.project === project;
  const flow = useFlow(client, project, current ? plan.graph : undefined, initial.runs,
    demo?.projects[0] === project ? demo.sampleSession : undefined);
  const sample = !!demo && demo.projects.some(p => p.id === project.id);
  const diagnostics = useDiagnostics(client, project, flow.logs, flow.metrics,
    flow.nodes.find(n => n.status === "failed")?.id, flow.running,
    sample && !flow.runId);
  function jump(location: SourceLocation) {
    goTo({ ...location });
    setTab("Sources");
  }
  const verification = useVerification(client, manifest, opened + ":" + cleanRevision,
    flow.runs.at(-1)?.run_id, flow.recordLvs, jump, () => setTab("Sources"));
  const locked = flow.running || projectBusy || sourceBusy || simBusy || verification.busy;
  const disabled = locked || !current || !flow.connected || !plan?.graph.nodes.length || !!error;
  const documentId = layoutDocument(flow.metrics, sample);
  const target = project.target;
  const destination = target.kind === "ssh_remote" ? target.host : target.kind === "docker" ? target.image || "Auto" : "";
  const selected = flow.nodes.find((n) => n.id === stage);

  useEffect(() => {
    if (tab === "Waveforms") setShowWaves(true);
    if (tab === "Sources") setShowSources(true);
  }, [tab]);

  useEffect(() => {
    if (tab !== "Flow Config" || project.domain === "analog") return;
    let active = true;
    client.scanRtlProject({ paths: project.source_files }).then(
      result => { if (active) setModules(result.detected_modules); },
      () => { /* Top Module remains editable when scan is unavailable. */ },
    );
    return () => { active = false; };
  }, [client, tab, project.source_files, project.domain]);

  useEffect(() => {
    if (!dirty && !sourceDirty) return;
    const warn = (e: BeforeUnloadEvent) => { e.preventDefault(); e.returnValue = true; };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [dirty, sourceDirty]);

  useEffect(() => {
    let active = true;
    setCheckpoints([]);
    setCheckpointError("");
    client.listCheckpoints(project.id).then(
      (data) => { if (active) setCheckpoints(data); },
      (e) => { if (active) setCheckpointError(String(e)); },
    );
    return () => { active = false; };
  }, [client, project.id, project.backend_id, opened, flow.running, checkpointRevision]);

  function viewArtifact(path?: string) {
    setArtifact(path);
    setLayoutRevision((n) => n + 1);
    setTab("Layout");
  }

  function confirmSwitch() {
    return (!dirty && !sourceDirty) || window.confirm("Discard unsaved project and source changes?");
  }

  function remember(project: ProjectManifest, path: string) {
    bind(path);
    setCatalog((prev) => [...prev.filter((item) => item.project.id !== project.id), { project, path }]);
  }

  async function saveProfiles(sim_profiles: SimProfile[]) {
    setProfileUpdate({ sim_profiles, updated_at: manifest.updated_at });
    if (!/\.ohw$/i.test(projectPath) || JSON.stringify(snapshot.sim_profiles) === JSON.stringify(sim_profiles)) return;
    // Autosave just this profile change, leaving unsaved project edits in memory.
    const saved = { ...snapshot, sim_profiles };
    const { updated_at } = await client.saveProject(projectPath, saved);
    setProfileUpdate({ sim_profiles, updated_at });
    setSnapshot({ ...saved, updated_at });
    remember({ ...saved, updated_at }, projectPath);
  }

  function loadProject({ project: next, path, runs }: OpenedProject) {
    if (!backends.some((b) => b.id === next.backend_id)) throw new Error("Unsupported project backend.");
    setTargets({});
    remember(next, path);
    setSnapshot(next);
    goTo(undefined);
    setShowSources(false);
    setShowWaves(false);
    setProfileUpdate(undefined);
    setTab("PPA & Timing");
    collapse(false);
    setSourceDirty(false);
    setProjectError("");
    setOpened((n) => n + 1);
    setArtifact(undefined);
    flow.restoreRuns(next.id, runs);
    change(next);
  }

  useEffect(() => {
    let active = true;
    client
      .getConfigSchema(project.backend_id)
      .then((result) => {
        if (active) setSchema(result);
      })
      .catch((e) => {
        if (active) fail(String(e));
      });
    return () => {
      active = false;
    };
  }, [client, project.backend_id, retry]);

  useEffect(() => {
    if (topError || !schema || schema.backend_id !== project.backend_id) return;
    let active = true;
    const timer = setTimeout(async () => {
      try {
        // Rust applies schema defaults to omitted keys, just as it does for the CLI.
        const [graph, bundle] = await Promise.all([
          client.planFlow(project),
          client.previewConfig(project),
        ]);
        if (new Set(graph.nodes.map((n) => n.id)).size !== graph.nodes.length)
          throw new Error("Duplicate flow stages. Check corner names.");
        if (active) {
          setPlan({ graph, bundle, project });
          fail("");
        }
      } catch (e) {
        if (active) fail(String(e));
      }
    }, 120);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [client, project, schema, retry, topError]);

  function change(next: ProjectManifest) {
    fail("");
    setStage(undefined);
    check(undefined);
    if (project.source_files !== next.source_files) setModules([]);
    setProject(next);
  }

  async function importProject(file: File) {
    setProjectBusy(true);
    setProjectError("");
    try {
      const next = parseProject(await file.text(), backends);
      // Check backend-specific settings before replacing the current project.
      await client.previewConfig(next);
      loadProject({ project: next, path: "", runs: await client.listRuns(next.id).catch(() => []) });
    } catch (e) {
      setProjectError("Could not import project.json. " + String(e));
    } finally {
      setProjectBusy(false);
    }
  }

  function switchBackend(id: string) {
    const next = backends.find((b) => b.id === id)!;
    const sameDomain = (id === "spice") === (project.backend_id === "spice");
    const example = demo?.projects.find((p) => p.backend_id === id);
    if (!sameDomain && example) {
      void selectProject({ project: { ...example, target: project.target }, path: "" });
      return;
    }
    setArtifact(undefined);
    change({
      ...project,
      backend_id: id,
      config: {},
      pdk: next.supported_pdks[0],
    });
  }

  async function selectProject({ project: next, path }: (typeof catalog)[number]) {
    if (!confirmSwitch()) return;
    setProjectBusy(true);
    try {
      if (path) loadProject(await client.openProject(path));
      else loadProject({ project: next, path, runs: await client.listRuns(next.id) });
    } catch (e) {
      setProjectError(String(e));
    } finally {
      setProjectBusy(false);
    }
  }

  function select(id?: string) {
    setStage(id);
    if (id) collapse(false);
  }
  function run(id?: string) {
    check({ target: id, auto: true });
  }
  function launch(id?: string) {
    check(undefined);
    select(id);
    collapse(false);
    setArtifact(undefined);
    if (current) flow.start(project, id);
  }
  function fix(action: QuickFixAction, rerun = false) {
    if (action.kind === "open_file") {
      goTo({ path: action.path, line: action.line });
      setTab("Sources");
    } else if (action.kind === "switch_target") {
      setTargets({ ...targets, [target.kind]: target });
      change({ ...project, target: action.target });
    } else if (action.kind === "set_config") {
      const manifest = { ...project, config: { ...project.config, [action.key]: action.value } };
      change(manifest);
      if (rerun && action.rerun_from_node) queueRun({ manifest, node: action.rerun_from_node });
      else setTab("Flow Config");
    }
  }

  // Applying config invalidates the graph. Wait for the replacement subscription
  // so that even synchronous run_started events are attributed to the new plan.
  useEffect(() => {
    if (!rerun) return;
    if (rerun.manifest !== project || error || flow.error) queueRun(undefined);
    else if (!disabled) {
      queueRun(undefined);
      run(rerun.node);
    }
  }, [rerun, project, error, flow.error, disabled]);

  function status() {
    if (topError) return "Invalid Top Module";
    if (error) return "Plan error";
    if (!current) return "Planning…";
    if (!flow.connected) return "Connecting to events…";
    if (flow.cancelling) return "Cancelling…";
    if (flow.running) return client.mode === "mock" ? "Simulating" : "Running";
    return "Ready";
  }
  const selection = { nodes: flow.nodes, selected, select };
  return (
    <div className={"workbench" + (collapsed ? " collapsed" : "")}>
      <header>
        <Brand />
        <ProjectTools backends={backends}
          client={client} project={manifest} path={projectPath} dirty={dirty} locked={locked}
          preflight={() => check({ auto: false })}
          sweepActive={flow.sweeps.some(s => !s.completed && !s.cancelled)}
          cleaned={() => {
            setArtifact(undefined);
            bumpCleanRevision(n => n + 1);
            reloadCheckpoints(n => n + 1);
            setLayoutRevision(n => n + 1);
          }}
          setBusy={setProjectBusy} confirmSwitch={confirmSwitch} opened={loadProject}
          saved={({ path, updated_at }) => {
            const next = { ...manifest, updated_at };
            setProfileUpdate(undefined);
            remember(next, path);
            setSnapshot(next);
            setProject(next);
            setProjectError("");
          }}
          importFile={importProject} reportError={setProjectError}
        />
        <fieldset disabled={locked}>
          <Picker
            label="Project"
            detail={project.top_module || "—"}
            icon={FolderClosed}
            value={project.id}
            choices={catalog.map(({ project: p }) => [p.id, p.id === project.id ? project.name : p.name])}
            change={(id) => void selectProject(catalog.find((item) => item.project.id === id)!)}
          />
          <Picker
            label="PDK"
            icon={CircuitBoard}
            value={project.pdk}
            choices={[...new Set([...backend.supported_pdks, project.pdk])].map((p) => [p, p])}
            change={(pdk) => change({ ...project, pdk })}
          />
          <Picker
            label="Backend"
            icon={Workflow}
            value={project.backend_id}
            choices={backends.filter(b => client.mode === "mock" || b.supported_domains.includes(project.domain)).map((b) => [b.id, backendNames[b.id] ?? b.display_name])}
            change={switchBackend}
          />
          <Picker
            label="Target"
            icon={Monitor}
            value={target.kind}
            choices={[
              ["local", "Local"],
              ["docker", "Docker"],
              ["ssh_remote", "Lab SSH Server"],
            ]}
            change={(id) => {
              const saved = targets[id];
              setTargets({ ...targets, [target.kind]: target });
              if (saved) change({ ...project, target: saved });
              else if (id === "local") change({ ...project, target: { kind: "local" } });
              else edit(defaultTargets[id]);
            }}
          />
          {target.kind !== "local" && (
            <button
              className="edit-target"
              aria-label="Edit execution target"
              title="Edit execution target"
              onClick={() => edit(target)}
            >
              <Settings />
            </button>
          )}
        </fieldset>
        <div className="actions">
          <button
            className="primary"
            title={client.mode === "mock" ? "Simulate locally" : "Run using workspace source files"}
            disabled={disabled}
            onClick={() => run()}
          >
            <Play fill="currentColor" />
            {project.backend_id === "spice" ? "Run PVT" : "Run to GDSII"}
          </button>
          <button className="cancel" disabled={!flow.active || flow.cancelling} onClick={flow.cancel}>
            <Square />
            {flow.cancelling ? "Cancelling…" : "Cancel"}
          </button>
        </div>
        <div className="hardware" title={hw.adapter_name + " · " + hw.graphics_backend}>
          <Cpu />
          {hardware[hw.device_class]}
        </div>
      </header>
      {preflight && <Preflight client={client} project={project} {...preflight} disabled={disabled}
        close={() => check(undefined)} run={() => launch(preflight.target)} apply={fix} />}
      {editing && !flow.running && (
        <TargetSettings
          target={editing}
          close={() => edit(undefined)}
          apply={(target) => {
            change({ ...project, target });
            edit(undefined);
          }}
        />
      )}
      <Navigator lint={verification.lint} locked={locked} {...selection} start={run} disabled={disabled} checkpoints={checkpoints} open={viewArtifact} />
      <main>
        <nav>
          {tabs.map(([name, Icon]) => (
            <button key={name} aria-pressed={tab === name} onClick={() => setTab(name)}>
              <Icon />
              {name === "PPA & Timing" && project.backend_id === "spice" ? "PVT Corners" : name}
            </button>
          ))}
        </nav>
        {topError && tab !== "Flow Config" && (
          <div className="error" role="alert">
            {topError} <button onClick={() => setTab("Flow Config")}>Edit Top Module</button>
          </div>
        )}
        {projectError && (
          <div className="error" role="alert">
            {projectError}
            <button onClick={() => setProjectError("")}>Dismiss</button>
          </div>
        )}
        {error && (
          <div className="error" role="alert">
            {error}
            <button
              onClick={() => {
                fail("");
                refresh(retry + 1);
              }}
            >
              Retry
            </button>
          </div>
        )}
        {flow.error && (
          <div className="error" role="alert">
            {flow.error}
            <button onClick={flow.dismiss}>Dismiss</button>
          </div>
        )}
        <div className="workspace">
          {tab === "PPA & Timing" && (
            <Dashboard
              lvs={verification.lvs}
              lvsEnabled={!locked && hasFinalGds(checkpoints, documentId)}
              key={opened + project.id + project.backend_id}
              documentId={documentId}
              projectName={project.name}
              projectId={project.id}
              reportRevision={cleanRevision}
              runs={flow.runs}
              metrics={flow.metrics}
              selected={flow.selected}
              selectRun={id => {
                setArtifact(undefined);
                select(undefined);
                collapse(false);
                flow.selectRun(id);
              }}
              live={!!flow.active}
              client={client}
              open={viewArtifact}
              analog={project.backend_id === "spice"}
            />
          )}
          {(tab === "Waveforms" || showWaves) && (
            <div className="source-host" hidden={tab !== "Waveforms"}>
              <Waveforms sample={sample} key={opened + ":" + cleanRevision} active={tab === "Waveforms"}
                project={manifest} client={client} locked={locked} stream={flow.simStream}
                jump={jump} save={saveProfiles} busyChanged={setSimBusy} />
            </div>
          )}
          {tab === "Sweep" && schema?.backend_id === project.backend_id && (
            <Sweep key={opened + project.backend_id + project.pdk} {...{ client, schema, project }}
              records={flow.sweeps} listError={flow.sweepError} nodes={flow.nodes} locked={disabled}
              apply={overrides => {
                change({ ...project, config: { ...project.config, ...overrides } });
                setTab("Flow Config");
              }} />
          )}
          {tab === "Layout" && (
            <Layout
              key={`${project.id}:${project.backend_id}:${flow.selected?.run_id ?? flow.runId}:${documentId}:${layoutRevision}`}
              client={client}
              documentId={documentId}
              artifact={artifact}
              checkpoints={checkpoints}
              checkpointError={checkpointError}
              refresh={() => reloadCheckpoints((n) => n + 1)}
              project={project}
              metrics={flow.metrics}
            />
          )}
          {(tab === "Sources" || showSources) && (
            <div className="source-host" hidden={tab !== "Sources"}>
              <Suspense fallback="Loading editor…">
                <Sources
                  key={opened} location={location} client={client} active={tab === "Sources"} project={project}
                  cleanRevision={cleanRevision}
                  apply={(next, names) => {
                    change(next);
                    if (names) setModules(names);
                  }}
                  lint={verification.lint} projectPath={projectPath}
                  locked={flow.running || projectBusy || simBusy || verification.busy}
                  dirtyChanged={setSourceDirty} busyChanged={setSourceBusy}
                  update={(source_files) => change({ ...project, source_files })}
                  relocate={(path) => remember(snapshot, path)}
                  openProject={async (path) => {
                    if (confirmSwitch()) loadProject(await client.openProject(path));
                  }}
                />
              </Suspense>
            </div>
          )}
          {tab === "Flow Config" && schema?.backend_id === project.backend_id && (
            <Config
              key={project.id + backend.id}
              schema={schema}
              project={project}
              modules={modules}
              rename={name => change({ ...project, name })}
              topError={topError}
              updateTop={(top_module) => change({ ...project, top_module })}
              pending={!current && !error && !topError}
              bundle={
                !error && !topError && plan?.project.backend_id === project.backend_id &&
                plan.project.id === project.id && plan.project.top_module === project.top_module
                  ? plan.bundle
                  : null
              }
              update={(config) => change({ ...project, config })}
              disabled={locked}
            />
          )}
        </div>
      </main>
      <Dock key={opened + ":" + flow.logRevision}
        {...selection}
        diagnostics={<Diagnostics key={opened} {...diagnostics} locked={locked} apply={fix} />}
        count={diagnostics.items.length}
        archivedId={flow.archivedId}
        loading={flow.loadingLogs}
        logs={flow.logs}
        clear={flow.clear}
        collapsed={collapsed}
        toggle={() => collapse(!collapsed)}
      />
      <footer>
        <span>
          <i className={client.mode === "mock" || error || !flow.connected ? "amber" : "green"} />
          {client.mode === "mock"
            ? "Mock transport"
            : client.mode === "http"
              ? "Server · HTTP / WS"
              : "Tauri IPC"}
        </span>
        <span>
          <Activity />
          {status()}
        </span>
        {projectPath && <code title={projectPath}>{projectPath}</code>}
        {sourceDirty && <span className="amber">● Unsaved source</span>}
        <span className="push">
          <code title={project.top_module}>{project.top_module || "—"}</code> · {project.pdk}
        </span>
        <span>
          Execution · {client.mode === "mock" ? "Simulation" : target.kind}
          {client.mode !== "mock" && destination && <code title={destination}>{destination}</code>}
        </span>
      </footer>
    </div>
  );
}
