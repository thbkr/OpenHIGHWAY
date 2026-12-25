import { trialNumber } from "./autoTuneModel";
import { createBackendSwitcher } from "./backendSwitch";
import { needsSdc, sdcKey } from "./rtlTools";
import { DeepScan, SdcButton } from "./RtlActions";
import { lazy, Suspense, useEffect, useMemo, useState } from "react";
import {
  Activity, ExternalLink, PanelLeftOpen, Columns2,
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
  ConfigSchema, DetachedPanelKind, LecTargetStage,
  FlowGraph,
  GeneratedConfigBundle,
  ProjectManifest, RtlScanReport, SignoffOverlayMarker,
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
import { Dashboard } from "./Dashboard";
import { Dock, Navigator } from "./FlowPanels";
import { Layout, layoutDocument } from "./Layout";
import { Slurm } from "./Slurm";
import { TargetSettings, type ConfigurableTarget } from "./TargetSettings";
import { Preflight } from "./Preflight";
import { Brand, ProjectTools } from "./ProjectTools";
import { parseProject } from "./projectFile";
import { useLec } from "./useLec";
import { useSignoff } from "./useSignoff";
import { useFlow } from "./useFlow";
import { PanelBar } from "./PanelBar";
import { Splitter, resetLayout } from "./Splitter";
import { artifactTarget, checkpointPaths, checkpointsFor, hydrateStages, pathPdk, sameTarget } from "./flowHistory";
import { channelName, usePanelLink, type Context, type Action } from "./panelSync";
import { panelNames, readWindow, splitTabs, windowTitle } from "./windows";
import "./style.css";
import "./docking.css";
import "./analog.css";
import "./lab.css";
import "./physical.css";
import "./digital.css";

const Sweep = lazy(async () => ({ default: (await import("./Sweep")).Sweep }));
const Waveforms = lazy(async () => ({ default: (await import("./Waveforms")).Waveforms }));
const MonteCarlo = lazy(async () => ({ default: (await import("./MonteCarlo")).MonteCarlo }));
const AnalogSignoff = lazy(() => import("./AnalogSignoff"));

const route = readWindow(window.location.search);
const detached = route?.panel;
const panelFor = (name: string) => (Object.keys(panelNames) as DetachedPanelKind[]).find(k => panelNames[k] === name)!;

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

function rememberSession(mode: string, path: string, manager = false) {
  const key = "openhighway.project." + mode;
  try {
    if (path) sessionStorage.setItem(key, path);
    else sessionStorage.removeItem(key);
    if (mode === "mock") {
      if (manager) sessionStorage.setItem("openhighway.mock.manager", "1");
      else sessionStorage.removeItem("openhighway.mock.manager");
    }
  } catch { /* Storage can be disabled in the webview. */ }
}

async function loadServices() {
  const client = await createClient();
  const [hw, backends] = await Promise.all([client.probeHardware(), client.listBackends()]);
  const demo = client.mode === "mock" ? await import("./transport/mockClient") : undefined;
  return { client, hw, backends, demo };
}

type Services = Awaited<ReturnType<typeof loadServices>>;

async function restoreSession({ client, backends, demo }: Services): Promise<OpenedProject | undefined> {
  if (detached) return;
  let path: string | null = null;
  try {
    if (demo && sessionStorage.getItem("openhighway.mock.manager")) return;
    path = sessionStorage.getItem("openhighway.project." + client.mode);
  } catch { /* Use the normal start screen if storage is unavailable. */ }
  if (!path) return demo ? { project: demo.projects[0], path: "", runs: demo.runs } : undefined;
  try {
    if (demo && client instanceof demo.MockTransport) client.restoreForReload(path);
    const opened = await client.openProject(path);
    if (backends.some(b => b.id === opened.project.backend_id)) return opened;
  } catch { /* The project may have moved since the last page load. */ }
  rememberSession(client.mode, "", true);
}

export function App() {
  const [initial, setInitial] = useState<OpenedProject>();
  const [busy, setBusy] = useState(false);
  const [services, connect] = useState<Services>();
  const [error, fail] = useState("");
  useEffect(() => {
    let active = true;
    loadServices()
      .then(async value => {
        if (!active) return;
        const opened = await restoreSession(value);
        if (active) {
          setInitial(opened);
          connect(value);
        }
      })
      .catch((e) => {
        if (active) fail(String(e));
      });
    return () => {
      active = false;
    };
  }, []);
  useEffect(() => {
    if (!services || !route || initial) return;
    let active = true;
    const link = typeof BroadcastChannel === "undefined" ? undefined : new BroadcastChannel(channelName);
    function requestContext() {
      if (!active) return;
      const project = services?.demo?.projects.find(p => p.id === route?.projectId) ??
        (!route?.projectId ? services?.demo?.projects[0] : undefined);
      if (project) setInitial({ project, path: "", runs: services!.demo!.runs });
      else if (link) link.postMessage({ type: "hello", id: route?.projectId });
      else fail("Open a saved project to detach this panel.");
    }
    if (link) link.onmessage = ({ data }) => {
      if (data.type === "context" && (!route.projectId || data.id === route.projectId)) setInitial(data.value);
    };
    if (route.path) services.client.openProject(route.path).then(value => {
      if (active) setInitial(value);
    }, e => { if (active) { fail(String(e)); requestContext(); } });
    else requestContext();
    return () => { active = false; link?.close(); };
  }, [services, initial]);
  if (!services) return <div className="loading">{error || "Connecting to OpenHIGHWAY…"}</div>;
  if (detached) return initial ? <Workbench {...services} initial={initial} /> :
    <div className="detached">
      <PanelBar panel={detached} name={route?.projectId ?? "No project"} path={route?.path ?? ""} connected={false}
        close={() => void services.client.closeDetachedWindow("panel-" + detached)} />
      <p className="empty">{error || "Waiting for the main window to share its project…"}</p>
    </div>;
  if (!initial) return <>
    <ProjectTools client={services.client} backends={services.backends} locked={busy} setBusy={setBusy}
      reportError={fail} confirmSwitch={() => true} opened={value => {
        if (!services.backends.some(b => b.id === value.project.backend_id)) throw new Error("Unsupported project backend.");
        setInitial(value);
      }} />
    {error && <div role="alert" className="error">{error}<button onClick={() => fail("")}>Dismiss</button></div>}
  </>;
  return <Workbench {...services} initial={initial} toManager={() => {
    rememberSession(services.client.mode, "", true);
    setInitial(undefined);
    void services.client.setWindowTitle("OpenHIGHWAY").catch(() => {});
  }} />;
}

function Workbench({ client, hw, backends, demo, initial, toManager }: Services & {
  initial: OpenedProject; toManager?: () => void;
}) {
  const first = initial.project;
  const [projectPath, bind] = useState(initial.path);
  useEffect(() => {
    if (!detached) rememberSession(client.mode, projectPath);
  }, [client.mode, projectPath]);
  const [snapshot, setSnapshot] = useState(first);
  useEffect(() => {
    if (detached || !projectPath || !demo || !(client instanceof demo.MockTransport)) return;
    const preserve = () => client.preserveForReload(projectPath, snapshot);
    window.addEventListener("pagehide", preserve);
    return () => window.removeEventListener("pagehide", preserve);
  }, [client, demo, projectPath, snapshot]);
  const [sourceDirty, setSourceDirty] = useState(false);
  const [opened, setOpened] = useState(0);
  const [location, goTo] = useState<SourceLocation | undefined>(
    detached === "sources" && route?.doc ? { path: route.doc } : undefined);
  const [sourceDoc, setSourceDoc] = useState<string>();
  const [scan, setScan] = useState<RtlScanReport>();
  const [preflight, check] = useState<{ target?: string; auto: boolean }>();
  const [cleanRevision, bumpCleanRevision] = useState(0);
  const [rerun, queueRun] = useState<{ manifest: ProjectManifest; node: string }>();
  const [showSources, setShowSources] = useState(false);
  const [openedTarget, setOpenedTarget] = useState(first);
  const [allCheckpoints, setCheckpoints] = useState<StageCheckpoint[]>([]);
  const [checkpointError, setCheckpointError] = useState("");
  const [{ artifact: manual, fallback, focus }, setLayoutTarget] = useState<{
    artifact?: string; fallback?: string; focus?: SignoffOverlayMarker;
  }>({
    artifact: detached === "layout" ? route?.doc : undefined,
  });
  const [waveform, setWaveform] = useState(detached === "waveforms" ? route?.doc : undefined);
  const [remote, setRemote] = useState<Context>();
  const [synced, setSynced] = useState(false);
  const [compareSync, setCompareSync] = useState(false);
  const [layoutRevision, setLayoutRevision] = useState(0);
  const [checkpointRevision, reloadCheckpoints] = useState(0);
  const [catalog, setCatalog] = useState(() => [
    { project: first, path: projectPath },
    ...(demo?.projects ?? []).filter(p => p.id !== first.id).map(project => ({ project, path: "" })),
  ]);
  const [sourceBusy, setSourceBusy] = useState(false);
  const [projectBusy, setProjectBusy] = useState(false);
  const [projectError, setProjectError] = useState("");
  const [project, setProject] = useState(first);
  const clocks = scan?.suggested_top_module === project.top_module ? scan.detected_clocks ?? [] : [];
  const [targets, setTargets] = useState<Record<string, ProjectManifest["target"] | undefined>>({});
  const [editing, edit] = useState<ConfigurableTarget>();
  const [schema, setSchema] = useState<ConfigSchema>();
  const [plan, setPlan] = useState<{
    graph: FlowGraph;
    bundle: GeneratedConfigBundle;
    project: ProjectManifest;
  }>();
  const [tab, primary] = useState<string>(detached ? panelNames[detached] : "PPA & Timing");
  const [right, secondary] = useState<string>();
  const [navHidden, hideNav] = useState(false);
  const [maximized, maximize] = useState(false);
  const visible = (name: string) => tab === name || right === name;
  const pane = (name: string) => ({ className: "workspace", hidden: !visible(name),
    "data-pane": name, style: { gridColumn: tab === name ? 1 : 3 } });
  function setTab(name: string) {
    if (detached) {
      if (name !== tab) link.send({ type: "show", name });
      return;
    }
    const next = splitTabs(tab, right, name);
    primary(next.primary);
    secondary(next.secondary);
  }
  function reset() {
    resetLayout();
    secondary(undefined);
    hideNav(false);
    maximize(false);
    collapse(false);
  }
  const [stage, setStage] = useState<string>();
  const [collapsed, collapse] = useState(false);
  const [error, fail] = useState("");
  const [retry, refresh] = useState(0);
  // Simulation edits must not invalidate a flow plan or reconnect its event stream.
  const [simEdits, setSimEdits] = useState<Pick<ProjectManifest, "sim_profiles" | "cosim_setup" | "updated_at">>();
  const [simBusy, setSimBusy] = useState(false);
  const [showWaves, setShowWaves] = useState(false);
  const manifest = useMemo(() => simEdits ? { ...project, ...simEdits } : project, [project, simEdits]);
  const dirty = JSON.stringify(snapshot) !== JSON.stringify(manifest);
  const backend = backends.find((b) => b.id === project.backend_id)!;
  const topError = topModuleError(project.top_module);
  const current = plan?.project === project;
  const lec = useLec(client, manifest, opened + ":" + cleanRevision);
  const lecState = remote?.lec ?? lec.state;
  const physical = useSignoff(client, project, opened + ":" + cleanRevision, change);
  const signoff = remote?.physical ?? physical.state;
  const sameDesign = plan?.project.id === project.id && plan.project.backend_id === project.backend_id && plan.project.pdk === project.pdk;
  const sampleSession = demo?.projects[0].id === project.id && !projectPath &&
    project.backend_id === demo.projects[0].backend_id && project.pdk === demo.projects[0].pdk ? demo.sampleSession : undefined;
  const flow = useFlow(client, project, sameDesign ? plan.graph : undefined, initial.runs, sampleSession, physical.onLog);
  const sample = !!demo && demo.projects.some(p => p.id === project.id);
  const diagnostics = useDiagnostics(client, project, flow.logs, flow.metrics,
    flow.nodes.find(n => n.status === "failed")?.id, flow.running,
    sample && !flow.runId);
  function jump(location: SourceLocation) {
    if (detached && detached !== "sources") return link.send({ type: "show", name: "Sources", location });
    goTo({ ...location });
    setTab("Sources");
  }
  function beginVerification() {
    select(undefined);
    collapse(false);
    flow.setVerificationLogs([]);
  }
  function runLec(stage: LecTargetStage | "cancel") {
    if (stage !== "cancel") {
      if (locked) return;
      beginVerification();
    }
    void lec.command(stage);
  }
  const verification = useVerification(client, manifest, opened + ":" + cleanRevision,
    flow.latest?.run_id, flow.recordLvs, jump, () => setTab("Sources"), beginVerification);
  const locked = !!lecState.active || !!signoff.active || remote?.active || remote?.lvsBusy || flow.running || projectBusy || sourceBusy || simBusy || verification.busy;
  const disabled = locked || !current || !flow.connected || !plan?.graph.nodes.length || !!error;
  const metrics = remote?.active ? remote.metrics : flow.metrics;
  const checkpoints = useMemo(() => checkpointsFor(allCheckpoints, flow.projectRuns, project, openedTarget),
    [allCheckpoints, flow.projectRuns, openedTarget, project.backend_id, project.pdk]);
  const documentId = layoutDocument(metrics, sample && !!sampleSession);
  // Keep the dashboard preview tied to its run. The full viewer may also show
  // an earlier layout when the latest run ended before producing one.
  const layouts = useMemo(() => flow.runs.flatMap(run => {
    const path = layoutDocument(run.metrics);
    return path ? [{ path, run }] : [];
  }).reverse(), [flow.runs]);
  const existing = layouts.find(({ run }) => sameTarget(run, project));
  const checkpoint = checkpoints.filter(cp => cp.gds_path || cp.def_path).at(-1);
  const checkpointFile = checkpoint?.gds_path || checkpoint?.def_path || "";
  // Legacy unscoped checkpoints remain opt-in on initial open.
  const layoutResult = documentId || existing?.path || (fallback !== undefined || pathPdk(checkpointFile) ? checkpointFile : "");
  const artifact = manual ?? (layoutResult ? undefined : fallback || layouts[0]?.path);
  const target = project.target;
  const destination = target.kind === "ssh_remote" ? target.host : target.kind === "docker" ? target.image || "Auto" : "";
  const navigatorRun = flow.navigatorRun;
  const outcome = navigatorRun && flow.outcomes.get(navigatorRun.run_id);
  const nodes = useMemo(() => {
    if (remote?.active) return remote.nodes;
    if (sameDesign && !flow.reviewing && (flow.running || flow.runId || sampleSession)) return flow.nodes;
    const planned = plan?.project.id === project.id && plan.project.backend_id === project.backend_id ? plan.graph.nodes : [];
    if (navigatorRun) return hydrateStages(planned, checkpoints, navigatorRun, flow.latest === navigatorRun, outcome);
    return planned.map(node => node.status === "pending" ? node : {
      ...node, status: "pending" as const, started_at: null, finished_at: null, produced_artifacts: [],
    });
  }, [remote, project.id, project.backend_id, sameDesign, plan, flow.nodes, checkpoints, navigatorRun, flow.latest,
    flow.running, flow.reviewing, flow.runId, sampleSession, outcome]);
  const selected = nodes.find(n => n.id === stage);
  const lvsBusy = !!verification.lvs?.busy;
  const verificationMode = !!flow.verificationLogs;
  const dockLogs = flow.dockLogs;
  const context = useMemo<Context>(() => ({
    project: manifest, path: projectPath, saved: snapshot, runs: flow.runs, review: flow.review, stage,
    artifact, waveform, active: flow.running, nodes, metrics: flow.metrics, lvsBusy,
    lec: lec.state, physical: physical.state, lvs: verification.lvs?.result,
    lvsNotice: verification.lvs?.notice, lvsCancelling: verification.lvs?.cancelling,
  }), [manifest, projectPath, snapshot, flow.runs, flow.review, stage, artifact, waveform, flow.running,
    nodes, flow.metrics, lec.state, physical.state, lvsBusy, verification.lvs?.result, verification.lvs?.notice, verification.lvs?.cancelling]);
  const link = usePanelLink(!!detached, context, dockLogs, verificationMode, receive, dispatch);
  const displayLogs = link.remote?.lines ?? dockLogs;
  const liveVerification = link.remote?.verification ?? verificationMode;
  const lvs = remote && verification.lvs ? {
    ...verification.lvs, busy: remote.lvsBusy, result: remote.lvs, notice: remote.lvsNotice ?? {},
    cancelling: !!remote.lvsCancelling,
    run: async () => link.send({ type: "runLvs" }), cancel: async () => link.send({ type: "cancelLvs" }),
  } : verification.lvs;
  useEffect(() => {
    if (liveVerification) { setStage(undefined); collapse(false); }
  }, [liveVerification]);

  function receive(value: Context) {
    if (value.project.id !== project.id) {
      if (sourceDirty && !confirmSwitch()) return;
      loadProject(value);
    } else {
      if (value.path !== projectPath) bind(value.path);
      if (JSON.stringify(value.project) !== JSON.stringify(manifest)) {
        setProject(value.project);
        setSimEdits(undefined);
      }
      if (JSON.stringify(value.runs) !== JSON.stringify(flow.runs)) flow.setHistory(value.runs);
    }
    setSnapshot(value.saved);
    setRemote(value);
    if (flow.review !== value.review || (value.project.id !== project.id && value.review)) flow.selectRun(value.review);
    setStage(value.stage);
    const switched = value.project.id !== project.id || !sameTarget(value.project, project);
    if (switched || (value.artifact !== artifact && !synced && remote?.artifact !== value.artifact)) {
      setLayoutTarget({ artifact: value.artifact });
      setLayoutRevision(n => n + 1);
    }
    if (remote?.waveform !== value.waveform) setWaveform(value.waveform);
  }
  function dispatch(action: Action) {
    switch (action.type) {
      case "dock":
        if (action.panel === "logs") collapse(false);
        else setTab(panelNames[action.panel]);
        window.focus();
        break;
      case "show":
        if (action.location) goTo(action.location);
        setTab(action.name);
        break;
      case "probe": probe(action.marker); break;
      case "layout": viewArtifact(action.doc, false); break;
      case "waveforms": setWaveform(action.doc); break;
      case "edit":
        if (!locked) {
          setSimEdits(undefined);
          change(action.project);
          if (action.saved) setSnapshot(action.saved);
        }
        break;
      case "review": selectRun(action.id); break;
      case "lec": runLec(action.stage); break;
      case "physical": if (!locked || action.command.kind === "cancel") void physical.run(action.command); break;
      case "runLvs": if (!locked) void verification.lvs?.run(); break;
      case "cancelLvs": void verification.lvs?.cancel(); break;
      case "clear": clearLogs(); break;
      case "unfilter": select(undefined); break;
    }
  }
  function clearLogs() {
    if (link.remote) link.send({ type: "clear" });
    else {
      flow.setVerificationLogs(undefined);
      flow.clear();
    }
  }
  function selectRun(id?: string) {
    if (detached) link.send({ type: "review", id });
    setLayoutTarget({});
    select(undefined);
    collapse(false);
    flow.selectRun(id);
  }
  function pop(panel: DetachedPanelKind) {
    void client.openDetachedWindow({
      panel, title: windowTitle(manifest.name, false, panel), project_id: project.id, project_path: projectPath || undefined,
      document_id: panel === "layout" ? artifact ?? layoutResult :
        panel === "waveforms" ? waveform : panel === "sources" ? sourceDoc : undefined,
    }).catch(e => setProjectError(String(e)));
  }
  function dockBack() {
    if (!detached) return;
    link.send({ type: "dock", panel: detached });
    const close = () => void client.closeDetachedWindow("panel-" + detached).catch(e => setProjectError(String(e)));
    // Let the browser dispatch the dock action and finish the click before destroying the popup.
    if (client.mode === "tauri") close();
    else window.setTimeout(close, 50);
  }
  const title = windowTitle(project.name, dirty || sourceDirty, detached);
  useEffect(() => { void client.setWindowTitle(title).catch(e => setProjectError(String(e))); }, [client, title]);

  useEffect(() => {
    if (visible("Waveforms")) setShowWaves(true);
    if (visible("Sources")) setShowSources(true);
  }, [tab, right]);

  useEffect(() => {
    if (!visible("Flow Config") || project.domain === "analog") return;
    let active = true;
    client.scanRtlProject({ paths: project.source_files }).then(
      result => { if (active) setScan(result); },
      () => { /* Top Module remains editable when scan is unavailable. */ },
    );
    return () => { active = false; };
  }, [client, tab, right, project.source_files, project.domain]);

  useEffect(() => {
    if ((!dirty || (detached && remote)) && !sourceDirty) return;
    const warn = (e: BeforeUnloadEvent) => { e.preventDefault(); e.returnValue = true; };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [dirty, sourceDirty, !!remote]);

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

  function probe(marker: SignoffOverlayMarker) {
    if (detached) return link.send({ type: "probe", marker });
    const latest = layoutDocument(flow.latest?.metrics);
    const path = latest || checkpoint?.def_path || checkpoint?.gds_path || documentId || artifact;
    if (!path) return setProjectError("No physical layout is available for this marker.");
    viewArtifact(path, true, marker);
  }

  function viewArtifact(path?: string, show = true, marker?: SignoffOverlayMarker) {
    if (detached) link.send({ type: "layout", doc: path ?? documentId });
    setLayoutTarget({ artifact: path, focus: marker });
    setLayoutRevision((n) => n + 1);
    if (show) setTab("Layout");
  }

  function confirmSwitch() {
    return (!dirty && !sourceDirty) || window.confirm("Discard unsaved project and source changes?");
  }

  function remember(project: ProjectManifest, path: string) {
    bind(path);
    setCatalog((prev) => [...prev.filter((item) => item.project.id !== project.id), { project, path }]);
  }

  async function saveProfiles(sim_profiles: SimProfile[]) {
    setSimEdits(prev => ({ ...prev, sim_profiles, updated_at: manifest.updated_at }));
    if (detached && remote) link.send({ type: "edit", project: { ...manifest, sim_profiles } });
    if (!/\.ohw$/i.test(projectPath) || JSON.stringify(snapshot.sim_profiles) === JSON.stringify(sim_profiles)) return;
    // Autosave just this profile change, leaving unsaved project edits in memory.
    const saved = { ...snapshot, sim_profiles };
    const { updated_at } = await client.saveProject(projectPath, saved);
    setSimEdits(prev => ({ ...prev, sim_profiles, updated_at }));
    setSnapshot({ ...saved, updated_at });
    if (detached && remote) link.send({ type: "edit", project: { ...manifest, sim_profiles, updated_at }, saved: { ...saved, updated_at } });
    remember({ ...saved, updated_at }, projectPath);
  }

  function loadProject({ project: next, path, runs }: OpenedProject) {
    if (!backends.some((b) => b.id === next.backend_id)) throw new Error("Unsupported project backend.");
    setTargets({});
    setSynced(false);
    setCompareSync(false);
    remember(next, path);
    setOpenedTarget(next);
    setSnapshot(next);
    goTo(undefined);
    setSourceDoc(undefined);
    setShowSources(false);
    setShowWaves(false);
    setSimEdits(undefined);
    if (!detached) setTab("PPA & Timing");
    setWaveform(undefined);
    flow.setVerificationLogs(undefined);
    collapse(false);
    setSourceDirty(false);
    setProjectError("");
    setOpened((n) => n + 1);
    setLayoutTarget({});
    flow.restoreRuns(next.id, runs);
    change(next, false);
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

  function change(next: ProjectManifest, publish = true) {
    fail("");
    setStage(undefined);
    check(undefined);
    if (publish && project.id === next.id && project.backend_id === next.backend_id && project.pdk !== next.pdk) {
      setLayoutTarget({ fallback: artifact || layoutResult });
    }
    if (project.source_files !== next.source_files) setScan(undefined);
    setProject(next);
    if (publish && detached && remote && project.id === next.id) link.send({ type: "edit", project: { ...next, ...simEdits } });
  }

  async function generate() {
    if (sourceDirty) throw new Error("Save your source edits before generating constraints.");
    setProjectBusy(true);
    try {
      const { path } = await client.generateStarterSdc({ project });
      change({ ...project, config: { ...project.config, [sdcKey(project)]: path } });
      jump({ path, generated: true });
    } finally {
      setProjectBusy(false);
    }
  }

  function applyRtl(next: ProjectManifest, report?: RtlScanReport) {
    change(next);
    if (report) setScan(report);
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

  const [switchSettings] = useState(createBackendSwitcher);
  function switchBackend(id: string) {
    const next = backends.find((b) => b.id === id)!;
    const sameDomain = (id === "spice") === (project.backend_id === "spice");
    const example = demo?.projects.find((p) => p.backend_id === id);
    if (!sameDomain && project.domain !== "mixed_signal" && example) {
      void selectProject({ project: { ...example, target: project.target }, path: "" });
      return;
    }
    const switched = switchSettings(project, next, message => window.confirm(message));
    if (!switched) return;
    setLayoutTarget({});
    change(switched);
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
    if (detached && !id) link.send({ type: "unfilter" });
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
    setLayoutTarget({});
    if (current) flow.start(project, id);
  }
  function fix(action: QuickFixAction, rerun = false) {
    if (action.kind === "open_file") {
      jump({ path: action.path, line: action.line });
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
    const tune = flow.tunes.find(run => !run.completed && !run.cancelled);
    if (tune) return "Auto-Tuning · Trial " + trialNumber(tune) + " / " + tune.max_trials;
    return "Ready";
  }
  const selection = { nodes, selected, select };
  const comparing = tab === "Layout" && right === "Layout";
  const overlayPdk = useMemo(() => artifactTarget(allCheckpoints.flatMap(checkpointPaths), flow.projectRuns)?.pdk,
    [allCheckpoints, flow.projectRuns]);
  const layoutProps = {
    client, project, update: change, locked, documentId: layoutResult, checkpoints: allCheckpoints, checkpointError,
    metrics: layoutResult === documentId ? metrics : existing?.run.metrics,
    refresh: () => reloadCheckpoints(n => n + 1),
    runs: flow.runs,
  };
  return (
    <div className={detached ? "detached" : "workbench"} data-nav-hidden={navHidden} data-dock={collapsed ? "collapsed" : maximized ? "maximized" : "normal"}>
      {detached ? <PanelBar panel={detached} name={project.name} path={projectPath}
        connected={flow.connected} close={dockBack} /> : <>
      <header>
        <Brand />
        <ProjectTools resetLayout={reset} toManager={toManager!} backends={backends}
          client={client} project={manifest} path={projectPath} dirty={dirty} locked={locked}
          preflight={() => check({ auto: false })}
          sweepActive={[...flow.sweeps, ...flow.mcRuns, ...flow.tunes, ...flow.regressions].some(s => !s.completed && !s.cancelled)}
          cleaned={() => {
            setLayoutTarget({});
            flow.resetJobs();
            bumpCleanRevision(n => n + 1);
            reloadCheckpoints(n => n + 1);
            setLayoutRevision(n => n + 1);
          }}
          setBusy={setProjectBusy} confirmSwitch={confirmSwitch} opened={loadProject}
          saved={({ path, updated_at }) => {
            const next = { ...manifest, updated_at };
            setSimEdits(undefined);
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
        {target.kind !== "docker" && <Slurm key={JSON.stringify(target)} {...{ client, target }} />}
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
      {preflight && <Preflight generate={generate} clocks={clocks} client={client} project={project} {...preflight} disabled={disabled}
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
      {navHidden ?
        <button className="restore-nav" title="Expand Flow Navigator" onClick={() => hideNav(false)}><PanelLeftOpen /></button>
        : <>
          <Navigator run={navigatorRun} pdk={project.pdk} live={flow.running}
            action={project.backend_id === "spice" ? "Run PVT" : "Run to GDSII"} cancelled={outcome?.stopped}
            collapse={() => hideNav(true)} lint={verification.lint} locked={locked}
            {...selection} start={run} disabled={disabled} checkpoints={checkpoints} open={viewArtifact} />
          <Splitter pane="navigator" />
        </>}
      {!collapsed && !maximized && <Splitter pane="dock" />}
      </>}
      {detached !== "logs" && <main>
        {!detached && <nav>
          {tabs.map(([name, Icon]) => (
            <div className="tab-pair" key={name}>
              <button aria-pressed={tab === name} onClick={() => setTab(name)}>
                <Icon />{name === "PPA & Timing" && project.backend_id === "spice" ? "PVT Corners" : name}
              </button>
              <button className="pop" title={"Pop out " + name} onClick={() => pop(panelFor(name))}><ExternalLink /></button>
            </div>
          ))}
          <button className="push split-toggle" title="Split Right" aria-label="Split View" aria-pressed={!!right}
            onClick={() => secondary(right ? undefined : tab === "Waveforms" ? "Sources" : "Waveforms")}>
            <Columns2 />Split View
          </button>
          {right && <select value={right} aria-label="Right tab" onChange={e => secondary(e.target.value)}>
            {tabs.map(([name]) => <option key={name} disabled={name === tab && name !== "Layout"}>{name}</option>)}
          </select>}
        </nav>}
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
        <div className="panes" data-split={!!right}>
          {right && <Splitter pane="split" />}
          {visible("PPA & Timing") && <div {...pane("PPA & Timing")}>
            <Dashboard
              project={manifest} locked={locked} lec={lecState}
              command={stage => detached && remote ? link.send({ type: "lec", stage }) : runLec(stage)}
              progress={liveVerification ? displayLogs.at(-1)?.text : undefined}
              probe={probe} jump={jump} generate={generate}
              openReport={path => jump({ path, generated: true })}
              physical={project.backend_id === "spice" && <Suspense fallback="Loading signoff…">
                <AnalogSignoff client={client} project={project} update={change} locked={locked}
                  runs={remote?.runs ?? flow.runs} state={signoff} open={path => jump({ path, generated: true })}
                  run={command => detached && remote ? link.send({ type: "physical", command }) : void physical.run(command)} />
              </Suspense>}
              lvs={lvs} lvsProgress={liveVerification ? displayLogs.at(-1)?.text : undefined}
              lvsEnabled={!locked && hasFinalGds(checkpoints, layoutDocument(flow.latest?.metrics))}
              key={opened + project.id + project.backend_id + project.pdk}
              documentId={documentId}
              reportRevision={cleanRevision}
              runs={flow.runs} outcomes={flow.outcomes} activeRun={flow.latest}
              metrics={metrics}
              selected={remote?.active && !remote.review ? undefined : flow.selected}
              selectRun={selectRun}
              live={remote?.active ?? !!flow.active}
              client={client}
              open={viewArtifact}
              analog={project.backend_id === "spice"}
            />
          </div>}
          {(visible("Waveforms") || showWaves) && (
            <div {...pane("Waveforms")}>
              <Suspense fallback="Opening waveforms…">
                <Waveforms cosimLogs={flow.cosimLogs} clearCosim={flow.clearCosim} regressions={flow.regressions} merge={flow.mergeRegressionRuns} connected={flow.connected}
                  sample={sample} key={opened + ":" + cleanRevision} active={visible("Waveforms")}
                  doc={waveform} onDocument={doc => {
                    setWaveform(doc);
                    if (detached) link.send({ type: "waveforms", doc });
                  }}
                  project={manifest} client={client} locked={locked} stream={flow.simStream}
                  updateCosim={cosim_setup => {
                    setSimEdits(prev => ({ ...prev, cosim_setup, updated_at: manifest.updated_at }));
                    if (detached && remote) link.send({ type: "edit", project: { ...manifest, cosim_setup } });
                  }}
                  jump={jump} save={saveProfiles} busyChanged={setSimBusy} />
              </Suspense>
            </div>
          )}
          {visible("Sweep") && schema?.backend_id === project.backend_id && <div {...pane("Sweep")}>
            <Suspense fallback="Loading sweep…"><Sweep key={opened + project.backend_id + project.pdk} {...{ client, schema, project }}
              tune={{ tunes: flow.tunes, mergeTunes: flow.mergeAutoTunes, connected: flow.connected }}
              monteCarlo={project.backend_id === "spice" && <Suspense fallback="Loading Monte Carlo…">
                <MonteCarlo {...{ client, schema, project }}
                  locked={disabled} records={flow.mcRuns} listError={flow.mcError} merge={flow.mergeRuns} />
              </Suspense>}
              records={flow.sweeps} listError={flow.sweepError} nodes={flow.nodes} locked={disabled}
              apply={overrides => {
                change({ ...project, config: { ...project.config, ...overrides } });
                setTab("Flow Config");
              }} /></Suspense>
          </div>}
          {visible("Layout") && <div {...pane("Layout")}>
            <Layout {...layoutProps}
              view={{ projectId: project.id, overlayPdk, focus, synced, setSynced }}
              onDocument={doc => {
                setLayoutTarget({ artifact: doc });
                if (detached && !synced) link.send({ type: "layout", doc });
              }}
              key={`${project.id}:${project.backend_id}:${project.pdk}:${flow.selected?.run_id ?? flow.runId}:${layoutResult}:${layoutRevision}`}
              artifact={artifact}
            />
          </div>}
          {comparing && <div className="workspace" data-pane="Layout comparison" style={{ gridColumn: 3 }}>
            <Layout {...layoutProps} key={opened + ":" + cleanRevision + ":" + project.pdk}
              view={{ projectId: project.id, overlayPdk, synced: compareSync, setSynced: setCompareSync }}
              artifact={artifact} onDocument={() => {}} />
          </div>}
          {(visible("Sources") || showSources) && (
            <div {...pane("Sources")}>
              <Suspense fallback="Loading editor…">
                <Sources
                  key={opened} onDocument={setSourceDoc} location={location} client={client} active={visible("Sources")} project={project}
                  cleanRevision={cleanRevision}
                  apply={applyRtl} generate={generate} clocks={clocks}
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
          {visible("Flow Config") && schema?.backend_id === project.backend_id && <div {...pane("Flow Config")}>
            <Config
              key={project.id + backend.id}
              schema={schema}
              project={project}
              modules={scan?.detected_modules ?? []}
              scanTools={project.domain !== "analog" && <div className="strip rtl-actions">
                <DeepScan {...{ client, project, generate }} disabled={locked} apply={applyRtl} />
                {needsSdc(project, clocks) && <>
                  <small className="amber">Clocks · {clocks.join(", ")}</small>
                  <SdcButton generate={generate} disabled={locked} />
                </>}
              </div>}
              rename={name => change({ ...project, name })}
              topError={topError}
              updateTop={(top_module) => change({ ...project, top_module })}
              updateSetup={analog_setup => change({ ...project, analog_setup })}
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
          </div>}
        </div>
      </main>}
      {(!detached || detached === "logs") && <Dock key={opened + ":" + flow.logRevision + ":" + liveVerification + ":" + !!lvs?.busy + ":" + !!lecState.active}
        pop={detached ? undefined : () => pop("logs")}
        maximized={maximized} maximize={() => { collapse(false); maximize(!maximized); }}
        {...selection}
        diagnostics={<Diagnostics key={opened} {...diagnostics} locked={locked} apply={fix} />}
        count={diagnostics.items.length}
        fresh={!liveVerification && !remote?.active && flow.fresh}
        openHistory={flow.latest ? () => selectRun(flow.latest?.run_id) : undefined}
        archivedId={liveVerification ? undefined : flow.archivedId}
        loading={!liveVerification && !link.remote && flow.loadingLogs}
        logs={displayLogs}
        clear={clearLogs}
        collapsed={collapsed}
        toggle={() => { maximize(false); collapse(!collapsed); }}
      />}
      {!detached && <footer>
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
      </footer>}
    </div>
  );
}
