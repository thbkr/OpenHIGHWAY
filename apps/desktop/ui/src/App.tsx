import { listenForHistory } from "./desktopInput";
import { confirmAction } from "./confirmAction";
import { streamLayout, viewerLayout } from "./layoutFormats";
import { brokenProjectFile, fileKey, gone, matchesPath, useWorkspaceChanges } from "./workspaceChanges";
import { useAudits } from "./Audits";
import { useDynamicPower } from "./useDynamicPower";
import { type ExtraDraft, type NumberDrafts, numberError } from "./configMap";
import { cleanSetup, reportSource, signature, stalePower, staleProof, useOutdated } from "./runSnapshots";
import { friendlyError } from "./friendlyError";
import { createBackendSwitcher } from "./backendSwitch";
import { LastDigitalPackage, Packager, ProjectPath, type DigitalPackage } from "./PackageMacro";
import { filelistSnapshot, needsSdc, restoreFilelist, sdcKey } from "./rtlTools";
import { configFix, isAreaFix, type PlanChange, undoPlan, snapshotSettings, updateConfig } from "./floorplan";
import { useCornerWaveform } from "./cornerWaveform";
import { DeepScan, SdcButton } from "./RtlActions";
import { closeNativePanel, createDockBack, guardDesktop, leaveWarning } from "./windowSafety";
import { flushSync } from "react-dom";
import { Activity as PanelActivity, lazy, Suspense, useCallback, useEffect, useEffectEvent, useLayoutEffect, useMemo, useReducer, useRef, useState } from "react";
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
  FlowGraph, FlowResumeOptions,
  GeneratedConfigBundle,
  ProjectManifest, RtlScanReport, SignoffOverlayMarker,
  QuickFixAction,
  OpenedProject,
  MixedSignalCosimResult,
  StageCheckpoint,
  SimProfile,
} from "./contracts/protocol";
import { createClient, projectConflict, saveFailure } from "./transport/client";
import { topModuleError } from "./hdl";
import { Config } from "./Config";
import { Diagnostics, useDiagnostics } from "./Diagnostics";
import type { SourceLocation, SourcesHandle } from "./Sources";
import { hasFinalGds, useVerification } from "./Verification";
import { Dashboard } from "./Dashboard";
import { Dock, Navigator, RunBanner } from "./FlowPanels";
import { Pane } from "./Pane";
import { projectReferences, remapProject } from "./projectRefs";
import { RunGuard, SaveGuard, type Guard, type Unsaved } from "./SaveGuard";
import { saveShortcut } from "./Modal";
import { Layout, layoutDocument } from "./Layout";
import type { PlacedCell } from "./SchematicCanvas";
import type { PathTarget, SchematicView } from "./schematicModel";
import { Slurm } from "./Slurm";
import { TargetSettings, type ConfigurableTarget } from "./TargetSettings";
import { Preflight } from "./Preflight";
import { Brand, ProjectTools } from "./ProjectTools";
import {
  changedOnDisk, diskBaseline, isProjectFile, copyName, newProjectId, parseProject, manifestEdited, normalizeConfig, sameProject, saveDestination, suggestedSavePath, type DiskBaseline,
  fileName, projectDirectory,
} from "./projectFile";
import { ProjectConflict, ProjectNotice, SettingsUndo, type DiskChoice } from "./ProjectConflict";
import { useLec, type LecOptions } from "./useLec";
import { useSignoff, type ExtractedView } from "./useSignoff";
import { useFlow } from "./useFlow";
import { PanelBar } from "./PanelBar";
import { Splitter, resetLayout } from "./Splitter";
import { artifactTarget, checkpointPaths, checkpointsFor, clockWarning, hydrateStages, liveLayoutFile, stageTimes, markUnclocked, pathPdk, runOutcome, runTarget, sameTarget } from "./flowHistory";
import { circuitSetting, runFailure } from "./runFailure";
import { useCosimResult } from "./cosimResult";
import { useRtlPorts } from "./rtlPorts";
import { channelName, claimOwner, openingOwner, usePanelLink, type Context, type Action } from "./panelSync";
import { panelDestination, panelNames, readWindow, splitTabs, windowTitle } from "./windows";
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
if (!detached) claimOwner();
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
  disabled,
  change,
}: {
  label: string;
  detail?: string;
  icon: LucideIcon;
  value: string;
  choices: string[][];
  disabled?: boolean;
  change: (id: string) => void;
}) {
  return (
    <label className="picker">
      <Icon />
      <span title={detail}>{label}{detail && " · " + detail}</span>
      <select
        aria-label={label}
        disabled={disabled}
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
  const [lastPackage, remember] = useState<DigitalPackage>();
  return <LastDigitalPackage value={{ lastPackage, remember }}><Shell /></LastDigitalPackage>;
}

function Shell() {
  const [docking, setDocking] = useState(false);
  const [dock] = useState(createDockBack);
  const [initial, setInitial] = useState<OpenedProject & { created?: boolean }>();
  const [busy, setBusy] = useState(false);
  const [services, connect] = useState<Services>();
  const [warning, setWarning] = useState<string | null>(null);
  useEffect(() => {
    if (services?.client.mode !== "tauri") return;
    if (!detached) void services.client.getStartupWarning?.().then(setWarning);
    return listenForHistory();
  }, [services]);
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
        if (active) fail(friendlyError(e));
      });
    return () => {
      active = false;
    };
  }, []);
  useEffect(() => {
    if (!services || !route || initial) return;
    let active = true;
    // Another main window can show this project with other unsaved settings.
    const owner = openingOwner();
    const link = typeof BroadcastChannel === "undefined" ? undefined : new BroadcastChannel(channelName);
    function requestContext() {
      if (!active) return;
      const project = services?.demo?.projects.find(p => p.id === route?.projectId) ??
        (!route?.projectId ? services?.demo?.projects[0] : undefined);
      if (project) setInitial({ project, path: "", runs: services!.demo!.runs });
      else if (link) link.postMessage({ type: "hello", id: route?.projectId, owner });
      else fail("Open a saved project to detach this panel.");
    }
    if (link) link.onmessage = ({ data }) => {
      if (data.type !== "context") return;
      if (owner ? data.owner === owner : !route.projectId || data.id === route.projectId) setInitial(data.value);
    };
    if (route.path) services.client.openProject(route.path).then(value => {
      if (active) setInitial(value);
    }, e => { if (active) { fail(friendlyError(e)); requestContext(); } });
    else requestContext();
    return () => { active = false; link?.close(); };
  }, [services, initial]);
  // The project manager also receives app-level quit requests.
  useEffect(() => {
    if (detached || initial || services?.client.mode !== "tauri") return;
    return guardDesktop(() => "", e => fail(friendlyError(e)));
  }, [services, initial]);
  if (!services) return <div className="loading">{error || "Connecting to OpenHIGHWAY…"}</div>;
  if (detached) {
    const closePanel = (send: () => void) => dock(send, hidden => flushSync(() => setDocking(hidden)), async () => {
      const label = "panel-" + detached;
      if (services.client.mode !== "tauri") return services.client.closeDetachedWindow(label);
      const { getCurrentWindow } = await import("@tauri-apps/api/window");
      const win = getCurrentWindow();
      if (win.label !== label) throw new Error("Could not close panel.");
      await closeNativePanel(win);
    });
    return <PanelActivity mode={docking ? "hidden" : "visible"}>
      {initial ? <Workbench {...services} initial={initial} closePanel={closePanel} /> :
        <div className="detached">
          <PanelBar panel={detached} name={route?.projectId ?? "No project"} path={route?.path ?? ""} connected={false}
            close={() => void closePanel(() => {}).catch(e => fail(friendlyError(e)))} />
          <p className="empty">{error || "Waiting for the main window to share its project…"}</p>
        </div>}
    </PanelActivity>;
  }
  const startupNotice = warning && <div className="run-banner startup-warning" role="status">
    <span>{warning}</span>
    <button onClick={() => setWarning(null)}>Dismiss</button>
  </div>;
  if (!initial) return <>
    {startupNotice}
    <ProjectTools client={services.client} backends={services.backends} locked={busy} setBusy={setBusy}
      reportError={fail} confirmSwitch={async () => true} opened={(value, created) => {
        if (!services.backends.some(b => b.id === value.project.backend_id)) throw new Error("Unsupported project backend.");
        setInitial({ ...value, created });
      }} />
    {error && <div role="alert" className="error">{error}<button onClick={() => fail("")}>Dismiss</button></div>}
  </>;
  return <Workbench {...services} initial={initial} startupNotice={startupNotice} toManager={() => {
    rememberSession(services.client.mode, "", true);
    setInitial(undefined);
    void services.client.setWindowTitle("OpenHIGHWAY").catch(() => {});
  }} />;
}

function Workbench({ client, hw, backends, demo, initial, toManager, closePanel, startupNotice }: Services & {
  startupNotice?: React.ReactNode;
  initial: OpenedProject & { created?: boolean }; toManager?: () => void;
  closePanel?: (send: () => void) => Promise<void>;
}) {
  const first = initial.project;
  const [floorplanRequested, requestFloorplan] = useState(false);
  const [netlistRequested, requestNetlist] = useState(false);
  // Stays when a look at the layout opens another viewer.
  const [schematic, showSchematic] = useState<SchematicView>({ tab: "summary" });
  const [signoffRequest, requestSignoff] = useState(0);
  const [packaging, showPackager] = useState(false);
  const [projectPath, bind] = useState(initial.path);
  useLayoutEffect(() => {
    if (client.mode !== "tauri") return;
    client.dialogDirectory = projectDirectory(projectPath) || undefined;
    return () => { client.dialogDirectory = undefined; };
  }, [client, projectPath]);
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
  // Unsaved means the user already chose to run without saving.
  const [preflight, check] = useState<{ target?: string; resume?: FlowResumeOptions; auto: boolean; unsaved?: boolean; applied?: string }>();
  const [waiting, ask] = useState<{ label: string; run: (unsaved: boolean) => void; scope: "all" | "sources" }>();
  const [notice, notify] = useState<{ text: string }>();
  const [dismissed, dismissRun] = useState<string>();
  const [dockTab, openDockTab] = useState<number>();
  const sources = useRef<SourcesHandle>(null);
  const [cleanRevision, bumpCleanRevision] = useState(0);
  const [cleanedRuns, setCleanedRuns] = useState(new Set<string>());
  const [rerun, queueRun] = useState<{ manifest: ProjectManifest; target?: string }>();
  const [openedTarget, setOpenedTarget] = useState(first);
  const [allCheckpoints, setCheckpoints] = useState<StageCheckpoint[]>([]);
  const [checkpointError, setCheckpointError] = useState("");
  const [{ artifact: manual, fallback, focus, cell, peer }, setLayoutTarget] = useState<{
    artifact?: string; fallback?: string; focus?: SignoffOverlayMarker; cell?: PlacedCell; peer?: boolean;
  }>({
    artifact: detached === "layout" ? route?.doc : undefined,
  });
  const [cosimShown, showCosim] = useState(false);
  const [plotRequest, requestPlot] = useState<{ name: string; corner?: string }>();
  const [sourceSaves, countSave] = useReducer((n: number) => n + 1, 0);
  const [cornerWave, showCorner] = useState<{ path: string }>();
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
  const [tab, primary] = useState<string>(detached ? panelNames[detached] : initial.created && !first.source_files.length ? "Sources" : "PPA & Timing");
  const [right, secondary] = useState<string>();
  const [navHidden, hideNav] = useState(false);
  const [maximized, maximize] = useState(false);
  const visible = (name: string) => tab === name || right === name;
  // Tabs stay mounted after the first visit.
  const visited = useRef(new Set<string>());
  [tab, right].forEach(name => { if (name) visited.current.add(name); });
  const pane = (name: string) => ({ name, visible: visible(name), column: tab === name ? 1 as const : 3 as const });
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
  const [mcDraft, setMcDraft] = useState<import("./MonteCarlo").MonteCarloDraft>();
  const [simBusy, setSimBusy] = useState(false);
  const manifest = useMemo(() => simEdits ? { ...project, ...simEdits } : project, [project, simEdits]);
  const [numbers, setNumbers] = useState<NumberDrafts>({});
  const invalidNumber = numberError(numbers);
  const [extraDraft, setExtraDraft] = useState<ExtraDraft>();
  const [broken, setBroken] = useState<{ path: string; dismissed?: boolean }>();
  const brokenProject = remote?.brokenProject ?? broken?.path;
  const edited = useMemo(() => manifestEdited(snapshot, manifest, schema), [snapshot, manifest, schema]);
  const dirty = !!invalidNumber || !!extraDraft || edited;
  // The project file as this window last read or wrote it, to notice changes made elsewhere.
  // Servers without file hashes leave the comparison to this window, which needs the text for it.
  const disk = useRef<{ path: string; hash?: string | null; baseline?: Promise<DiskBaseline> } | undefined>(undefined);
  const [fileHash, shareHash] = useState(initial.file_hash);
  const saves = useRef<Promise<unknown>>(Promise.resolve());
  const [diskConflict, askDisk] = useState<{ path: string; settle: (choice: DiskChoice) => void }>();
  const [missingProject, setMissingProject] = useState<{ path: string; dismissed?: boolean }>();
  const [externalSave, setExternalSave] = useState<{ source?: "window" | "disk"; path: string; project: ProjectManifest; fileHash?: string | null }>();
  const [imported, markImported] = useState(false);
  const [copyOf, setCopyOf] = useState<string>();
  // Settings from before Restore Settings, Apply Config or a Preflight fix, for one step back.
  const [replaced, undoSettings] = useState<{
    source: string; before: Pick<ProjectManifest, "id" | "backend_id" | "pdk" | "config">; after: string;
    resize?: PlanChange;
    filelist?: ReturnType<typeof filelistSnapshot>;
  }>();
  // Saves can follow one another before the next render. Always start from the latest state.
  const live = useRef({ project, manifest, snapshot, projectPath });
  useLayoutEffect(() => { live.current = { project, manifest, snapshot, projectPath }; }, [project, manifest, snapshot, projectPath]);
  const backend = backends.find((b) => b.id === project.backend_id)!;
  const [focusField, setFocusField] = useState<{ key: string }>();
  function editConfig(key: string) {
    if (detached && tab !== "Flow Config") return link.send({ type: "show", name: "Flow Config", configKey: key });
    maximize(false);
    setTab("Flow Config");
    setFocusField({ key });
  }
  const invalidMeasurement = project.backend_id === "spice" && project.analog_setup?.measurements?.some(
    m => !m.name.trim() || !m.expression.trim());
  const missingDcSource = project.backend_id === "spice" && project.analog_setup?.analyses?.some(
    a => a.kind === "dc" && !a.source.trim());
  const topError = topModuleError(project.top_module, project);
  const current = plan?.project === project;
  const lec = useLec(client, manifest, opened + ":" + cleanRevision);
  const lecState = remote?.lec ?? lec.state;
  const power = useDynamicPower(client, manifest, opened + ":" + cleanRevision, !!(detached && remote));
  const powerState = remote?.power ?? power.state;
  const [dynamicFocus, focusDynamic] = useState<{ projectId: string; path?: string }>();
  const dynamicMap = powerState.result && (powerState.result.heatmap ?? null);
  function showDynamic() {
    if (detached && remote) return link.send({ type: "dynamicMap" });
    const path = powerState.layout;
    if (path && (artifact ?? layoutResult) !== path) viewArtifact(path, false);
    focusDynamic({ projectId: project.id, path });
    setTab("Layout");
  }
  useEffect(() => focusDynamic(undefined), [project.backend_id, project.pdk, cleanRevision]);
  const physical = useSignoff(client, project, opened + ":" + cleanRevision, view => void saveView(view));
  const cosim = useCosimResult(client, project, opened + ":" + cleanRevision);
  const rtl = useRtlPorts(client, manifest, {
    enabled: (!detached || detached === "waveforms") && (project.domain === "mixed_signal" ||
      (project.domain === "analog" && visible("Waveforms"))),
    viewed: cosimShown && visible("Waveforms"),
    revision: opened + ":" + sourceSaves,
  });
  const signoff = remote?.physical ?? physical.state;
  const sameDesign = plan?.project.id === project.id && plan.project.backend_id === project.backend_id && plan.project.pdk === project.pdk;
  const sampleSession = demo?.projects[0].id === project.id && !projectPath &&
    project.backend_id === demo.projects[0].backend_id && project.pdk === demo.projects[0].pdk ? demo.sampleSession : undefined;
  const flow = useFlow(client, project, sameDesign ? plan.graph : undefined, initial.runs, sampleSession, physical.onLog);
  const sample = !!demo && demo.projects.some(p => p.id === project.id);
  const reviewed = flow.selected;
  const reviewedOutcome = reviewed && (flow.outcomes.get(reviewed.run_id) ?? runOutcome(reviewed));
  const stopped = !!reviewedOutcome?.stopped;
  const failedNode = flow.archivedId ? reviewedOutcome?.failed.values().next().value
    : flow.nodes.find(n => n.status === "failed")?.id;
  const diagnostics = useDiagnostics(client, project, flow.logs, flow.metrics, failedNode,
    flow.running, sample && !flow.runId && reviewed?.succeeded !== false, flow.loadingLogs);
  const macroNames = useMemo(() => project.macros.map(m => m.name), [project.macros]);
  const failure = useMemo(() => runFailure(reviewed, stopped, flow.metrics, flow.logs), [reviewed, stopped, flow.metrics, flow.logs]);
  function jump(location: SourceLocation) {
    if (detached && detached !== "sources") return link.send({ type: "show", name: "Sources", location });
    goTo({ ...location });
    setTab("Sources");
  }
  function beginVerification() {
    select(undefined);
    flow.setVerificationLogs([]);
  }
  function runLec(stage: LecTargetStage | "cancel", options?: LecOptions) {
    if (stage !== "cancel") {
      if (locked) return;
      beginVerification();
    }
    void lec.command(stage, options);
  }
  const verification = useVerification(client, manifest, opened + ":" + cleanRevision,
    flow.latest, flow.recordLvs, jump, () => setTab("Sources"), beginVerification);
  const switchLocked = !!signoff.active || remote?.active || remote?.lvsBusy || flow.running || projectBusy || sourceBusy || simBusy || verification.busy;
  const locked = switchLocked || !!powerState.active || !!lecState.active;
  const disabled = locked || !current || !flow.planReady || !plan?.graph.nodes.length || !!error;
  // Sweeps, tuning and regressions share the tools and licenses of a flow run.
  const jobsActive = flow.jobs.length > 0;
  const runDisabled = !!invalidNumber || disabled || jobsActive || !!invalidMeasurement || !project.name.trim();
  const metrics = remote?.active ? remote.metrics : flow.metrics;
  // Refresh the navigator even if Layout is hidden. Logs and metrics alone do not change the stage list.
  const liveNodes = (remote?.active ?? flow.running) ? remote?.nodes ?? flow.nodes : undefined;
  const completedStages = useMemo(() => liveNodes?.filter(node =>
    node.status === "succeeded" || node.status === "succeeded_with_warnings").map(node => node.id), [liveNodes]);
  const checkpointProgress = JSON.stringify(completedStages);
  const liveLayout = !!liveNodes && visible("Layout");
  const checkpoints = useMemo(() => checkpointsFor(allCheckpoints, flow.projectRuns, project, openedTarget, completedStages),
    [allCheckpoints, flow.projectRuns, openedTarget, project.backend_id, project.pdk, completedStages]);
  const audits = useAudits(client, manifest, JSON.stringify([opened, cleanRevision, project.id]));
  const freshness = useOutdated(client, manifest, opened, {
    lvs: (remote ? remote.lvs : verification.lvs?.result)?.sources_fingerprint,
    cdc: audits.cdc.result?.sources_fingerprint, sdc: audits.sdc.result?.sources_fingerprint,
    run: flow.latest, verify: signoff.verify, pex: signoff.pex, cosim: cosim.result, lec: lecState.result, power: powerState.result,
  });
  const refreshAudits = useEffectEvent(() => {
    for (const audit of [audits.cdc, audits.sdc]) if (audit.result) void audit.refresh();
  });
  const sourcesFingerprint = freshness.fingerprints?.sources_fingerprint;
  useEffect(() => {
    if (sourcesFingerprint) refreshAudits();
  }, [sourcesFingerprint]);
  useWorkspaceChanges(client, paths => {
    freshness.filesChanged();
    // Connected panels share the main window's settings, lock and conflict decisions.
    if (!(detached && remote) && matchesPath(paths, live.current.projectPath)) void recheckProject();
    if (project.source_files.some(path => paths.has(fileKey(path)))) countSave();
  });
  useCornerWaveform(client, project, flow.result?.run, waveform, path => {
    setWaveform(path);
    showCorner({ path });
    // A Co-Simulation page that is in view stays in front.
    if (!visible("Waveforms")) showCosim(false);
  });
  const historical = flow.reviewing && flow.selected !== flow.latest ? flow.selected : undefined;
  // A failed or partial run cannot claim the current workspace's later stages.
  const limited = historical && (!historical.succeeded || runTarget(historical)) ? historical : undefined;
  const documentId = ((!remote?.active || remote.review) && flow.selected?.layout_snapshot_path) ||
    (limited ? "" : layoutDocument(metrics, sample && !!sampleSession));
  // Keep the dashboard preview tied to its run. The full viewer may also show
  // an earlier layout when the latest run ended before producing one.
  const layouts = useMemo(() => flow.runs.flatMap(run => {
    const path = run.layout_snapshot_path || layoutDocument(run.metrics);
    return path ? [{ path, run }] : [];
  }).reverse(), [flow.runs]);
  const existing = layouts.find(({ run }) => sameTarget(run, project));
  const powerLayout = flow.latest?.layout_snapshot_path || layoutDocument(flow.latest?.metrics) || undefined;
  const checkpoint = checkpoints.filter(cp => cp.gds_path || cp.def_path).at(-1);
  const checkpointFile = checkpoint?.gds_path || checkpoint?.def_path || "";
  // Legacy unscoped checkpoints remain opt-in on initial open.
  const layoutResult = historical ? documentId :
    liveLayoutFile(documentId, checkpoints, completedStages) || existing?.path ||
    (project.domain === "analog" && project.analog_setup?.layout_path?.trim()) || (fallback !== undefined || pathPdk(checkpointFile) ? checkpointFile : "");
  const artifact = manual ?? (historical || layoutResult ? undefined : fallback || layouts[0]?.path);
  const target = project.target;
  const destination = target.kind === "ssh_remote" ? target.host : target.kind === "docker" ? target.image || "Auto" : "";
  // Cleaning can leave history and snapshots without the working files needed by signoff.
  const built = !!flow.latest && !cleanedRuns.has(flow.latest.run_id);
  const gdsReady = checkpoints.some(c => !!c.gds_path) ||
    (built && streamLayout.test(layoutDocument(flow.latest?.metrics)));
  const synthReady = checkpoints.length > 0 || (built && !!flow.latest?.succeeded && project.backend_id !== "spice");
  const cleaned = cleanRevision > 0 && !flow.running && !flow.reviewing && !built;
  const navigatorRun = cleaned ? undefined : flow.navigatorRun;
  const outcome = navigatorRun && flow.outcomes.get(navigatorRun.run_id);
  const unclocked = project.backend_id === "spice" ? undefined
    : clockWarning(metrics, diagnostics.demo ? [] : diagnostics.items, String(project.config.clock_port ?? project.config.CLOCK_PORT ?? "clk"));
  // The run in the navigator is another one while a run of a different PDK is in review.
  const navigatorUnclocked = navigatorRun && navigatorRun !== flow.selected ? clockWarning(navigatorRun.metrics) : unclocked;
  const stages = useMemo(() => {
    if (remote?.active) return remote.nodes;
    if (!cleaned && sameDesign && !flow.reviewing && (flow.running || flow.runId || sampleSession)) return flow.nodes;
    const planned = plan?.project.id === project.id && plan.project.backend_id === project.backend_id ? plan.graph.nodes : [];
    if (navigatorRun) {
      const nodes = hydrateStages(planned, checkpoints, navigatorRun, flow.latest === navigatorRun, outcome);
      return stageTimes(nodes, navigatorRun, navigatorRun.run_id === flow.archivedId ? flow.logs : []);
    }
    return planned.map(node => node.status === "pending" && !cleaned ? node : {
      ...node, status: "pending" as const, started_at: null, finished_at: null, produced_artifacts: [],
    });
  }, [remote, project.id, project.backend_id, sameDesign, plan, flow.nodes, checkpoints, navigatorRun, flow.latest,
    cleaned, flow.running, flow.reviewing, flow.runId, sampleSession, outcome, flow.archivedId, flow.logs]);
  const nodes = useMemo(() => navigatorUnclocked ? markUnclocked(stages) : stages, [stages, navigatorUnclocked]);
  const selected = nodes.find(n => n.id === stage);
  const lastStage = flow.latest?.target_node_id;
  // A run to the last stage is complete.
  const partial = lastStage && nodes.at(-1)?.id !== lastStage ? lastStage : undefined;
  const lvsBusy = !!verification.lvs?.busy;
  const verificationMode = !!flow.verificationLogs;
  const dockLogs = flow.dockLogs;
  const context = useMemo<Context>(() => ({
    project: manifest, path: projectPath, saved: snapshot, file_hash: isProjectFile(projectPath) ? fileHash : undefined,
    copyOf, imported, runs: flow.runs, review: flow.review, stage,
    artifact: artifact ?? (flow.running ? layoutResult || undefined : undefined),
    waveform, active: flow.running, nodes, metrics: flow.metrics, lvsBusy,
    power: power.state, numbers, extraDraft, brokenProject,
    lec: lec.state, physical: physical.state, lvs: verification.lvs?.result,
    lvsNotice: verification.lvs?.notice, lvsCancelling: verification.lvs?.cancelling, cosim: cosim.result,
  }), [manifest, projectPath, snapshot, fileHash, copyOf, imported, flow.runs, flow.review, stage, artifact, layoutResult, waveform, flow.running,
    nodes, flow.metrics, power.state, numbers, extraDraft, brokenProject, lec.state, physical.state, lvsBusy, verification.lvs?.result, verification.lvs?.notice, verification.lvs?.cancelling, cosim.result]);
  const link = usePanelLink(!!detached, context, dockLogs, verificationMode, flow.logsCleared, receive, dispatch,
    sourceDirty ? sourceDoc ?? "a source file" : undefined, {
      fileSaved(path, content) {
        freshness.refresh();
        countSave();
        client.mirrorWorkspaceFile?.(path, content);
        sources.current?.fileSaved(path, content);
      },
      projectSaved(path, saved, fileHash) {
        client.mirrorWorkspaceFile?.(path, JSON.stringify({ format_version: 1, project: saved }, null, 2) + "\n");
        const { manifest, snapshot, projectPath } = live.current;
        if (path !== projectPath) return;
        // The main window sends its detached windows the new state itself, together with its hash.
        if (detached && remote) {
          if (!fileHash) trackDisk(path, saved.updated_at);
          return;
        }
        // Keep the project object when the content is the same, as after a save in one of the detached windows.
        if (sameProject(saved, manifest)) commit({ ...manifest, updated_at: saved.updated_at }, path, fileHash);
        else if (saved.id === manifest.id && sameProject(snapshot, manifest) && !invalidNumber && !extraDraft && !locked) {
          follow(saved, fileHash);
          notify({ text: "Reloaded " + fileName(path) + ", which was saved in another window." });
        } else setExternalSave({ path, project: saved, fileHash });
      },
      saveDraft: () => new Promise((resolve, reject) => {
        const conflict = () => reject(new Error((sourceDoc ?? "A file") + " changed on disk. Resolve it in its window, then run again."));
        if (!sources.current) resolve();
        else sources.current.save(conflict).then(saved => saved ? resolve() : conflict(), reject);
      }),
    });
  const displayLogs = link.remote?.lines ?? dockLogs;
  const liveVerification = link.remote?.verification ?? verificationMode;
  const lvs = remote && verification.lvs ? {
    ...verification.lvs, busy: remote.lvsBusy, result: remote.lvs, notice: remote.lvsNotice ?? {},
    cancelling: !!remote.lvsCancelling,
    run: async () => guard("LVS", () => link.send({ type: "runLvs" })), cancel: async () => link.send({ type: "cancelLvs" }),
  } : verification.lvs && { ...verification.lvs, run: async () => guard("LVS", () => void verification.lvs!.run()) };
  // Lint sends the project along, so only source files need to be on disk.
  const lint = verification.lint && {
    ...verification.lint, run: async () => guard("RTL lint", () => void verification.lint!.run(), "sources"),
  };

  const unsavedSource = () => sources.current?.draft();
  function unsavedWork(scope: "all" | "sources"): Unsaved[] {
    const source = unsavedSource();
    return [
      ...(dirty && scope === "all" ? [{ kind: "project" as const, name: projectPath || project.name }] : []),
      ...(source ? [{ kind: "source" as const, name: source }] : []),
      ...link.drafts.map(name => ({ kind: "source" as const, name, elsewhere: true })),
    ];
  }
  function blocked() {
    if (invalidNumber) {
      editConfig(Object.keys(numbers)[0]);
      return true;
    }
    if (extraDraft) {
      notify(undefined);
      editConfig(extraDraft.key);
      return true;
    }
    if (brokenProject === projectPath) {
      setBroken({ path: projectPath });
      return true;
    }
    return false;
  }
  const guard: Guard = (label, run, scope = "all") => {
    if (blocked()) return;
    if (!unsavedWork(scope).length) run(false);
    else ask(prev => prev ?? { label, run, scope });
  };
  // Panels deep in the tree start jobs too. Give them one stable function.
  const latestGuard = useRef(guard);
  useLayoutEffect(() => { latestGuard.current = guard; });
  const guardRun = useCallback<Guard>((label, run, scope) => latestGuard.current(label, run, scope), []);

  // The hash always belongs to the version in the snapshot. Any newer version on disk is then a conflict.
  function trackDisk(path: string, updated_at: string, hash?: string | null) {
    setMissingProject(undefined);
    setBroken(undefined);
    shareHash(hash);
    disk.current = isProjectFile(path) ? { path, hash, baseline: hash ? undefined : client.readWorkspaceFile(path)
      .then(file => diskBaseline(updated_at, file.content)).catch(() => diskBaseline(updated_at)) } : undefined;
  }
  useEffect(() => trackDisk(initial.path, first.updated_at, initial.file_hash), []);

  // Keep the project object itself. Replacing it would plan the flow again and reconnect the events.
  function commit(saved: ProjectManifest, path: string, fileHash?: string | null) {
    const copied = saved.id !== live.current.project.id;
    freshness.refresh();
    live.current = { ...live.current, snapshot: saved, projectPath: path };
    setSnapshot(saved);
    setSimEdits(prev => ({ ...prev, updated_at: saved.updated_at }));
    remember(saved, path);
    trackDisk(path, saved.updated_at, fileHash);
    setExternalSave(undefined);
    markImported(false);
    if (copied) continueAs(saved);
  }

  // Save As continues in the copy. Its history starts empty, while the source editor keeps its file and edits.
  function continueAs(saved: ProjectManifest) {
    const { project, manifest } = live.current;
    const next = { ...project, id: saved.id, name: saved.name };
    live.current = { ...live.current, project: next, manifest: { ...manifest, id: saved.id, name: saved.name } };
    // An imported project without a file is gone once it is saved. A file can still be opened again.
    setCatalog(prev => prev.filter(item => item.project.id !== project.id || item.path));
    setCopyOf(project.id);
    setProject(next);
    setOpenedTarget(saved);
    setCleanedRuns(new Set());
    setLayoutTarget({});
    setWaveform(undefined);
    requestPlot(undefined);
    setStage(undefined);
    dismissRun(undefined);
    flow.restoreRuns(saved.id, []);
    bumpCleanRevision(n => n + 1);
  }

  // Take over the project file without closing tabs or source files.
  function follow(saved: ProjectManifest, fileHash?: string | null) {
    if (!sameTarget(saved, live.current.project)) setLayoutTarget({});
    setExtraDraft(undefined);
    setNumbers({});
    adopt(saved);
    live.current = { ...live.current, project: saved, manifest: saved, snapshot: saved };
    setSnapshot(saved);
    remember(saved, live.current.projectPath);
    trackDisk(live.current.projectPath, saved.updated_at, fileHash);
    setExternalSave(undefined);
    undoSettings(undefined);
    freshness.refresh();
  }

  function followDisk({ project, path, file_hash }: OpenedProject) {
    follow(project, file_hash);
    // The main window still has the settings that this replaced, and would send them back.
    if (detached && remote) link.send({ type: "reloaded", project, path, fileHash: file_hash });
  }

  async function reloadProject() {
    const path = live.current.projectPath;
    let opened: OpenedProject;
    try { opened = await client.openProject(path); }
    catch (e) {
      if (!brokenProjectFile(e)) throw e;
      if (path === live.current.projectPath) showBroken(path);
      return;
    }
    if (path !== live.current.projectPath) return;
    if (opened.project.id === live.current.project.id && backends.some(b => b.id === opened.project.backend_id)) {
      followDisk(opened);
    } else if (await confirmSwitch("Open the other project now on disk"))
      loadProject(opened);
  }

  // Use the current lock and edits when the read finishes, even if a job started in the meantime.
  const checkOpened = useEffectEvent((opened: OpenedProject) => {
    const { manifest, snapshot, projectPath: path } = live.current;
    const { project: saved, file_hash: hash } = opened;
    setMissingProject(undefined);
    setBroken(undefined);
    if ((hash && hash === disk.current?.hash) || sameProject(saved, snapshot)) {
      if (hash && hash !== disk.current?.hash) trackDisk(path, saved.updated_at, hash);
      setExternalSave(undefined);
    } else if (sameProject(saved, manifest)) {
      commit({ ...manifest, updated_at: saved.updated_at }, path, hash);
    } else if (!dirty && !locked && saved.id === manifest.id && backends.some(b => b.id === saved.backend_id)) {
      followDisk(opened);
      notify({ text: "Reloaded " + fileName(path) + ", which changed on disk." });
    } else {
      setExternalSave({ source: "disk", path, project: saved, fileHash: hash });
    }
  });
  function showBroken(path: string) {
    setExternalSave(undefined);
    setMissingProject(undefined);
    setBroken({ path });
  }
  const projectRead = useRef(0);
  const recheckProject = useEffectEvent(async () => {
    const path = live.current.projectPath;
    if (!isProjectFile(path)) return;
    if (detached && remote) return link.send({ type: "checkProject", path });
    const request = ++projectRead.current;
    const before = disk.current;
    const current = () => request === projectRead.current && before === disk.current && path === live.current.projectPath;
    let opened: OpenedProject;
    try { opened = await client.openProject(path); }
    catch (e) {
      if (!current()) return;
      if (brokenProjectFile(e)) showBroken(path);
      else if (gone(e)) {
        setBroken(undefined);
        setExternalSave(undefined);
        setMissingProject(prev => prev?.path === path ? prev : { path });
      }
      return;
    }
    if (current()) checkOpened(opened);
  });
  useEffect(() => {
    const check = () => void recheckProject();
    window.addEventListener("focus", check);
    return () => {
      projectRead.current++;
      window.removeEventListener("focus", check);
    };
  }, [client, !!remote]);

  // Compares the project file here if the server did not send a hash that it can check during the save.
  async function changedSinceRead(path: string) {
    if (disk.current?.path !== path || !disk.current.baseline) return false;
    // A missing file is written again. The save itself reports a file that cannot be reached.
    try { return changedOnDisk(await disk.current.baseline, (await client.readWorkspaceFile(path)).content); }
    catch { return false; }
  }

  // Another window or a git pull has changed the project file since it was read.
  async function settleDisk(path: string): Promise<DiskChoice> {
    const choice = await new Promise<DiskChoice>(settle => askDisk({ path, settle }));
    askDisk(undefined);
    if (choice === "reload") await reloadProject();
    return choice;
  }

  type Recovery = "missing" | "broken";
  async function recoverProject(recovery: Recovery) {
    setProjectBusy(true);
    try {
      if (await persist({ recovery, path: projectPath }) === "saved")
        notify({ text: "Saved " + fileName(projectPath) + "." });
    } catch (e) { setProjectError(friendlyError(e)); }
    finally { setProjectBusy(false); }
  }

  type Save = { recovery?: Recovery; path?: string; value?: ProjectManifest; as?: boolean };
  // One save at a time. The next one compares the file with what this one wrote.
  function persist(options: Save = {}) {
    const result = saves.current.then(() => write(options));
    saves.current = result.catch(() => {});
    return result;
  }
  async function write({ recovery, path = live.current.projectPath, value = live.current.manifest, as = false }: Save) {
    const bound = live.current.projectPath;
    if (invalidNumber) throw new Error(invalidNumber);
    if (extraDraft) throw new Error("Invalid extra variables. " + extraDraft.error);
    if (path === bound && brokenProject === path && recovery !== "broken") throw new Error("Repair the project file on disk before saving.");
    if (path === bound) as = false;
    // The first save of a new project is not a copy, so it keeps the runs made so far.
    const copy = as && (!!bound || imported);
    if (copy) {
      const name = copyName(path, value.name);
      // Keep the original project ID prefix across a series of copies.
      value = { ...value, name, id: newProjectId(value.id.replace(/-[a-f0-9]{12}$/, "")) };
    }
    let conflict = false;
    if (recovery) {
      // A valid project may have replaced the missing or broken file since the notice appeared.
      try { await client.openProject(path); conflict = true; }
      catch (e) { if (recovery === "broken" ? !brokenProjectFile(e) : !gone(e)) throw e; }
    } else conflict = !as && await changedSinceRead(path);
    let response;
    for (;;) {
      if (conflict) {
        const choice = await settleDisk(path);
        if (choice !== "overwrite") return choice;
      }
      const expected = recovery || conflict || disk.current?.path !== path ? undefined : disk.current.hash;
      try {
        response = await (as ? client.saveProjectAs(path, value) : client.saveProject(path, value, expected));
        break;
      } catch (e) {
        if (!projectConflict(e)) throw new Error(saveFailure(e));
        conflict = true;
      }
    }
    const saved = { ...value, updated_at: response.updated_at };
    commit(saved, response.path, response.file_hash);
    if (detached && remote) link.send({ type: "saved", project: saved, path: response.path, fileHash: response.file_hash });
    link.projectSaved(response.path, saved, response.file_hash);
    return copy ? "copied" : "saved";
  }

  // Resolves to false when the user cancels a conflict or the file picker.
  async function saveForRun(path?: string) {
    if (blocked()) return false;
    if (unsavedSource() && !(await sources.current!.save())) return false;
    await link.saveDrafts();
    if (!dirty || waiting?.scope === "sources") return true;
    setProjectBusy(true);
    try {
      let result;
      if (isProjectFile(projectPath)) result = await persist();
      else {
        const picked = client.pickSaveProjectPath
          ? await client.pickSaveProjectPath(suggestedSavePath(projectPath, project)) : path ?? "";
        if (picked === null || (client.pickSaveProjectPath && !picked)) return false;
        result = await persist({ path: saveDestination(picked, client.mode === "tauri"), as: true });
      }
      if (result === "saved") return true;
      // The waiting job was prepared for the settings that this replaced.
      if (result !== "cancel") {
        ask(undefined);
        notify({ text: (result === "reload" ? "Reloaded the project from disk" : "Saved as a new project") + ". Check it and start the job again." });
      }
      return false;
    } finally {
      setProjectBusy(false);
    }
  }

  // Ctrl+S saves the open source and the project together. False asks for Save As.
  async function save() {
    if (blocked()) return true;
    if (locked) {
      notify({ text: "Saving is locked while a job is running." });
      return true;
    }
    const bound = isProjectFile(projectPath);
    const onSources = visible("Sources");
    const draft = unsavedSource();
    const source = onSources && draft;
    if (!bound && !source && (dirty || !onSources)) {
      if (!detached) return false;
      notify({ text: "Save this project from the main window first." });
      return true;
    }
    const saved: string[] = [];
    let result;
    try {
      if (source) {
        if (!(await sources.current!.save())) return true;
        saved.push(fileName(draft));
      }
      if (dirty && bound) {
        setProjectBusy(true);
        try { result = await persist(); }
        finally { setProjectBusy(false); }
        if (result === "saved") saved.push(fileName(projectPath));
      }
      setProjectError("");
      notify({ text: [
        saved.length ? "Saved " + saved.join(" and ") : result ? "" : "All changes are already saved",
        result === "reload" ? "Reloaded " + fileName(projectPath) + " from disk" : "",
        result === "cancel" ? fileName(projectPath) + " was not saved" : "",
        dirty && !bound ? "The project has no file yet. Use Save As" : "",
        draft && !source ? fileName(draft) + " still has unsaved edits" : "",
      ].filter(Boolean).join(". ") + "." });
    } catch (e) {
      setProjectError(friendlyError(e));
    }
    return true;
  }
  useEffect(() => {
    if (!notice) return;
    const timer = setTimeout(() => notify(undefined), 3500);
    return () => clearTimeout(timer);
  }, [notice]);
  // The main window handles the shortcut next to its File menu, which also offers Save As.
  const shortcut = useEffectEvent((e: KeyboardEvent) => {
    if (!saveShortcut(e) || e.shiftKey) return;
    e.preventDefault();
    if (!e.repeat && !document.querySelector("dialog[open]")) void save();
  });
  useEffect(() => {
    if (!detached) return;
    const listener = (e: KeyboardEvent) => shortcut(e);
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, []);

  // A renamed or deleted file must not leave a stale path in the saved project.
  // Write only that change, and keep other unsaved edits in memory.
  async function relink(old: string, to: string | undefined, path: string) {
    const { manifest, snapshot } = live.current;
    const next = remapProject(manifest, old, to);
    const saved = remapProject(snapshot, old, to);
    if (next !== manifest) {
      setSimEdits(undefined);
      change(next, false);
      if (detached) link.send({ type: "edit", project: next });
    }
    if (saved === snapshot || !isProjectFile(path)) return;
    const stale = (to ? "Renamed" : "Deleted") + " on disk, but the project file still lists the old path. ";
    try { if (await persist({ path, value: saved }) !== "saved") setProjectError(stale + "Check the project and save it."); }
    catch (e) { setProjectError(stale + friendlyError(e)); }
  }
  useEffect(() => {
    if (liveVerification) setStage(undefined);
  }, [liveVerification]);

  // Simulation settings and the save time do not affect the plan.
  function adopt(next: ProjectManifest) {
    const { project } = live.current;
    const unplanned = ["sim_profiles", "cosim_setup", "updated_at"];
    const planned = (value: ProjectManifest) => JSON.stringify(Object.entries(value).filter(([key]) => !unplanned.includes(key)));
    if (planned(next) === planned(project) && unplanned.every(key => key in next || !(key in project))) {
      // Keep the sender's key order. The unsaved check compares serialized projects.
      setSimEdits(Object.fromEntries(Object.entries(next).filter(([key]) => unplanned.includes(key))) as typeof simEdits);
    } else {
      setSimEdits(undefined);
      setProject(next);
    }
  }
  async function receive(value: Context) {
    // The main window sent this before it heard of a save or reload made here. Its settings are the older ones.
    const behind = !!value.file_hash && value.file_hash === remote?.file_hash && value.path === disk.current?.path &&
      value.file_hash !== disk.current.hash;
    if (value.project.id !== project.id && value.copyOf === project.id) commit(value.saved, value.path, value.file_hash);
    if (value.project.id !== live.current.project.id) {
      if ((sourceDirty || unsavedSource()) && !await confirmSwitch()) return;
      loadProject(value);
    } else {
      if (value.path !== projectPath) bind(value.path);
      if (!behind && JSON.stringify(value.project) !== JSON.stringify(manifest)) adopt(value.project);
      if (JSON.stringify(value.runs) !== JSON.stringify(flow.runs)) flow.setHistory(value.runs);
    }
    if (!behind) {
      setSnapshot(value.saved);
      if (value.file_hash && (value.file_hash !== disk.current?.hash || value.path !== disk.current.path))
        trackDisk(value.path, value.saved.updated_at, value.file_hash);
    }
    markImported(!!value.imported);
    setCopyOf(value.copyOf);
    setNumbers(value.numbers ?? {});
    setExtraDraft(value.extraDraft);
    setRemote(value);
    if (flow.review !== value.review || (value.project.id !== project.id && value.review)) flow.selectRun(value.review);
    setStage(value.stage);
    const switched = value.project.id !== project.id || !sameTarget(value.project, project);
    // The route document bootstraps a pop-out until its first context arrives.
    const follow = !synced || value.active || remote?.active;
    if (switched || flow.review !== value.review || (follow && (!remote || remote.artifact !== value.artifact))) {
      setLayoutTarget({ artifact: value.artifact });
    }
    if (remote?.waveform !== value.waveform) setWaveform(value.waveform);
    cosim.record(value.cosim);
  }
  function dispatch(action: Action) {
    switch (action.type) {
      case "dock":
        if (action.panel === "logs") collapse(false);
        else setTab(panelNames[action.panel]);
        window.focus();
        break;
      case "open_panel": openPanel(action.panel, action.field); break;
      case "show":
        if (action.configKey) return editConfig(action.configKey);
        if (action.location) goTo(action.location);
        if (action.plotNet) return plotNet(action.plotNet, action.corner);
        if (action.cosim) showCosim(true);
        setTab(action.name);
        break;
      case "cosim": cosim.record(action.result); break;
      case "probe": probe(action.marker); break;
      case "schematic": openSchematic(action.path); break;
      case "layout":
        // Update the viewer target without remounting the active editor and its undo stack.
        focusDynamic(undefined);
        setLayoutTarget({ artifact: action.doc || undefined, peer: true });
        break;
      case "waveforms": setWaveform(action.doc); break;
      case "edit":
        if (!locked) {
          setSimEdits(undefined);
          change(action.project);
        }
        break;
      case "checkProject":
        if (action.path === live.current.projectPath) void recheckProject();
        break;
      case "saved": commit(action.project, action.path, action.fileHash); break;
      case "reloaded": follow(action.project, action.fileHash); break;
      case "review": selectRun(action.id); break;
      case "numbers": setNumbers(action.drafts); break;
      case "extraDraft": setExtraDraft(action.draft); break;
      case "power": if (action.input === "cancel" || (!locked && !blocked())) void power.command(action.input, powerLayout); break;
      case "dynamicMap": showDynamic(); break;
      case "lec": runLec(action.stage, action.options); break;
      case "physical": if (!locked || action.command.kind === "cancel") void physical.run(action.command); break;
      case "runLvs": if (!locked) void verification.lvs?.run(); break;
      case "cancelLvs": void verification.lvs?.cancel(); break;
      case "clear": clearLogs(); break;
      case "unclear": restoreLogs(); break;
      case "unfilter": select(undefined); break;
    }
  }
  function clearLogs() {
    if (link.remote) link.send({ type: "clear" });
    else flow.clear();
  }
  function restoreLogs() {
    if (link.remote) link.send({ type: "unclear" });
    else flow.unclear();
  }
  function selectRun(id?: string) {
    focusDynamic(undefined);
    if (detached) link.send({ type: "review", id });
    setLayoutTarget({});
    select(undefined);
    flow.selectRun(id);
  }
  function pop(panel: DetachedPanelKind) {
    void client.openDetachedWindow({
      panel, title: windowTitle(manifest.name, false, panel), project_id: project.id, project_path: projectPath || undefined,
      document_id: panel === "layout" ? artifact ?? layoutResult :
        panel === "waveforms" ? waveform : panel === "sources" ? sourceDoc : undefined,
    }).catch(e => setProjectError(friendlyError(e)));
  }
  async function dockBack() {
    if (!detached || !closePanel) return;
    const message = leaveWarning("Dock back", dirty && !remote, sourceDirty || !!unsavedSource(), []);
    if (message && !await confirmAction(message)) return;
    try { await closePanel(() => link.send({ type: "dock", panel: detached })); }
    catch (e) { setProjectError(friendlyError(e)); }
  }
  const title = windowTitle(project.name, dirty || sourceDirty, detached, flow.result?.text);
  useEffect(() => { void client.setWindowTitle(title).catch(e => setProjectError(friendlyError(e))); }, [client, title]);

  useEffect(() => {
    if (!visible("Flow Config") || project.domain === "analog") return;
    let active = true;
    client.scanRtlProject({ paths: project.source_files }).then(
      result => { if (active) setScan(result); },
      () => { /* Top Module remains editable when scan is unavailable. */ },
    );
    return () => { active = false; };
  }, [client, tab, right, project.source_files, project.domain]);

  function warning(action: string) {
    const jobs = detached ? [] : [...flow.jobs];
    if (!detached) {
      if (flow.running) jobs.push("Flow");
      if (simBusy) jobs.push("Simulation");
      if (verification.busy) jobs.push(lvsBusy ? "LVS" : "Verification");
      if (signoff.active) jobs.push("Physical verification");
      if (lecState.active) jobs.push("LEC");
      if (powerState.active) jobs.push("Dynamic Power");
    }
    return leaveWarning(action, dirty && !(detached && remote),
      sourceDirty || !!unsavedSource() || (!detached && link.drafts.length > 0), jobs);
  }
  const closeWarning = useEffectEvent((action = "Close OpenHIGHWAY") => warning(action));
  useEffect(() => {
    if (client.mode === "tauri" && !detached) {
      return guardDesktop(closeWarning, e => setProjectError(friendlyError(e)));
    }
    const warn = (e: BeforeUnloadEvent) => {
      if (!closeWarning()) return;
      e.preventDefault();
      e.returnValue = true;
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [client]);

  useEffect(() => setCheckpoints([]), [project.id, project.backend_id, opened]);
  useEffect(() => {
    let active = true;
    setCheckpointError("");
    client.listCheckpoints(project.id).then(
      (data) => { if (active) setCheckpoints(data); },
      (e) => { if (active) setCheckpointError(friendlyError(e)); },
    );
    return () => { active = false; };
  }, [client, project.id, project.backend_id, opened, liveLayout, checkpointProgress, checkpointRevision]);

  function probeDocument() {
    const latest = layoutDocument(flow.latest?.metrics);
    return historical ? documentId : latest || checkpoint?.def_path || checkpoint?.gds_path || documentId || artifact;
  }
  function probe(marker: SignoffOverlayMarker) {
    if (detached) return link.send({ type: "probe", marker });
    const path = probeDocument();
    if (!path) return setProjectError("No physical layout is available for this marker.");
    viewArtifact(path, true, marker);
  }
  /** From the schematic, which shares its pane with the layout. */
  function locate(cell: PlacedCell) {
    const path = cell.document || probeDocument();
    if (!path) return setProjectError("No physical layout is available for this cell.");
    focusDynamic(undefined);
    setLayoutTarget({ artifact: path, cell });
    setLayoutRevision(n => n + 1);
    setTab("Layout");
  }
  function openSchematic(path: PathTarget) {
    if (detached) return link.send({ type: "schematic", path });
    showSchematic(old => ({ ...old, tab: "path", path, stage: undefined }));
    requestNetlist(true);
    setTab("Layout");
  }

  function viewArtifact(path?: string, show = true, marker?: SignoffOverlayMarker) {
    focusDynamic(undefined);
    if (detached) link.send({ type: "layout", doc: path ?? documentId });
    setLayoutTarget({ artifact: path, focus: marker });
    setLayoutRevision((n) => n + 1);
    if (show) setTab("Layout");
  }

  function openArtifact(path: string) {
    if (viewerLayout.test(path) || /\.odb$/i.test(path)) return viewArtifact(path);
    if (/\.(vcd|fst|raw|csv)$/i.test(path)) {
      if (detached) link.send({ type: "waveforms", doc: path });
      setWaveform(path);
      showCorner({ path });
      showCosim(false);
      setTab("Waveforms");
    } else jump({ path });
  }

  function plotNet(name: string, corner?: string) {
    if (detached) return link.send({ type: "show", name: "Waveforms", plotNet: name, corner });
    showCosim(false);
    requestPlot({ name, corner });
    setTab("Waveforms");
  }

  function openCosim() {
    if (detached) return link.send({ type: "show", name: "Waveforms", cosim: true });
    showCosim(true);
    setTab("Waveforms");
  }
  function recordCosim(result?: MixedSignalCosimResult) {
    cosim.record(result);
    if (detached) link.send({ type: "cosim", result });
  }

  async function confirmSwitch(action = "Switch projects") {
    const message = warning(action);
    return !message || await confirmAction(message);
  }

  function remember(project: ProjectManifest, path: string) {
    bind(path);
    setCatalog((prev) => [...prev.filter((item) => item.project.id !== project.id), { project, path }]);
  }

  // An extraction must not be repeated after a refresh. Saves just the view, like the profiles below.
  async function saveView(view: ExtractedView) {
    const { project, snapshot, projectPath } = live.current;
    change({ ...project, analog_setup: { ...project.analog_setup, ...view } });
    const saved = { ...snapshot, analog_setup: { ...snapshot.analog_setup, ...view } };
    if (!isProjectFile(projectPath) || signature(saved) === signature(snapshot)) return;
    try { await persist({ value: saved }); }
    catch (e) { setProjectError("The simulation view is not saved yet. " + friendlyError(e)); }
  }

  async function saveProfiles(sim_profiles: SimProfile[]) {
    const { manifest, snapshot, projectPath } = live.current;
    setSimEdits(prev => ({ ...prev, sim_profiles, updated_at: manifest.updated_at }));
    if (detached) link.send({ type: "edit", project: { ...manifest, sim_profiles } });
    if (!isProjectFile(projectPath) || JSON.stringify(snapshot.sim_profiles) === JSON.stringify(sim_profiles)) return;
    // Autosave just this profile change, leaving unsaved project edits in memory.
    await persist({ value: { ...snapshot, sim_profiles } });
  }

  function loadProject({ project: next, path, runs, file_hash }: OpenedProject, created = false) {
    if (!backends.some((b) => b.id === next.backend_id)) throw new Error("Unsupported project backend.");
    setTargets({});
    setMcDraft(undefined);
    setExtraDraft(undefined);
    setNumbers({});
    focusDynamic(undefined);
    setFocusField(undefined);
    requestFloorplan(false);
    requestNetlist(false);
    showSchematic({ tab: "summary" });
    requestSignoff(0);
    showPackager(false);
    setSynced(false);
    setCompareSync(false);
    live.current = { project: next, manifest: next, snapshot: next, projectPath: path };
    remember(next, path);
    trackDisk(path, next.updated_at, file_hash);
    setExternalSave(undefined);
    markImported(false);
    setCopyOf(undefined);
    undoSettings(undefined);
    setOpenedTarget(next);
    bumpCleanRevision(0);
    setCleanedRuns(new Set());
    setSnapshot(next);
    goTo(undefined);
    setSourceDoc(undefined);
    visited.current.clear();
    ask(undefined);
    dismissRun(undefined);
    setSimEdits(undefined);
    if (!detached) setTab(created && !next.source_files.length ? "Sources" : "PPA & Timing");
    setWaveform(undefined);
    requestPlot(undefined);
    showCosim(false);
    flow.setVerificationLogs(undefined);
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
        if (active) fail(friendlyError(e));
      });
    return () => {
      active = false;
    };
  }, [client, project.backend_id, retry]);

  useEffect(() => {
    if (topError || missingDcSource || !schema || schema.backend_id !== project.backend_id) return;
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
        if (active) fail(friendlyError(e));
      }
    }, 120);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [client, project, schema, retry, topError, missingDcSource]);

  function change(next: ProjectManifest, publish = true) {
    if (next.backend_id !== project.backend_id) {
      setExtraDraft(undefined);
      setNumbers({});
    }
    fail("");
    setStage(undefined);
    check(undefined);
    if (publish && project.id === next.id && project.backend_id === next.backend_id && project.pdk !== next.pdk) {
      focusDynamic(undefined);
      setLayoutTarget({ fallback: artifact || layoutResult });
    }
    if (project.source_files !== next.source_files) setScan(undefined);
    setProject(next);
    if (publish && detached && project.id === next.id) link.send({ type: "edit", project: { ...next, ...simEdits } });
  }
  // Takes over a set of settings. Unsaved edits are only replaced after a confirmation.
  async function applySettings(source: string, pdk: string, config: ProjectManifest["config"], floorplan?: ProjectManifest["floorplan"]) {
    const same = (a: unknown, b: unknown) => signature(a) === signature(b);
    const lost = [...new Set([...Object.keys(project.config), ...Object.keys(snapshot.config)])].filter(key =>
      !same(project.config[key], snapshot.config[key]) && !same(project.config[key], config[key]));
    if (project.pdk !== snapshot.pdk && project.pdk !== pdk) lost.unshift("PDK");
    if (floorplan !== undefined && !same(project.floorplan, snapshot.floorplan) && !same(project.floorplan, floorplan)) lost.push("Floorplan");
    if (lost.length && !await confirmAction(source + " overwrites unsaved settings: " + lost.join(", ") + ". Continue?")) return false;
    if (live.current.project !== project) return false;
    offerUndo(source, pdk, config, floorplan);
    change({ ...project, pdk, config, floorplan: floorplan === undefined ? project.floorplan : floorplan });
    return true;
  }
  function offerUndo(source: string, pdk: string, config: ProjectManifest["config"], resized?: ProjectManifest["floorplan"],
    list?: ReturnType<typeof filelistSnapshot>) {
    const { id, backend_id } = project;
    const resize = resized !== undefined ? { before: project.floorplan, after: resized } : undefined;
    undoSettings({ source, resize, before: { id, backend_id, pdk: project.pdk, config: project.config },
      filelist: list && filelistSnapshot(project, list.key), after: signature(list ?? [pdk, config]) });
  }
  const undoable = replaced?.before.id === project.id && replaced.before.backend_id === project.backend_id ? replaced : undefined;
  // A request that a hidden tab sent earlier can end after the project was edited elsewhere.
  function applyEdit(next: ProjectManifest) {
    if (live.current.project === project) change(next);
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
    if (live.current.project !== project) return;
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
      markImported(true);
      if (next.source_files.some(path => !/^(?:[a-z]:|[\\/])/i.test(path)))
        notify({ text: "Imported project.json. Missing relative sources? Save into the folder containing the source files." });
    } catch (e) {
      const detail = friendlyError(e);
      setProjectError("Could not import project.json. " + detail +
        (/not found|missing|no such file|does not exist/i.test(detail) ? " Save into the folder containing the source files." : ""));
    } finally {
      setProjectBusy(false);
    }
  }

  const [switchSettings] = useState(createBackendSwitcher);
  async function switchBackend(id: string) {
    const next = backends.find((b) => b.id === id)!;
    const sameDomain = (id === "spice") === (project.backend_id === "spice");
    const example = demo?.projects.find((p) => p.backend_id === id);
    if (!sameDomain && project.domain !== "mixed_signal" && example) {
      void selectProject({ project: { ...example, target: project.target }, path: "" });
      return;
    }
    const switched = await switchSettings(project, next, confirmAction);
    if (!switched || live.current.project !== project) return;
    undoSettings(undefined);
    setLayoutTarget({});
    change(switched);
  }

  async function selectProject({ project: next, path }: (typeof catalog)[number]) {
    if (!await confirmSwitch()) return;
    setProjectBusy(true);
    try {
      if (path) loadProject(await client.openProject(path));
      else loadProject({ project: next, path, runs: await client.listRuns(next.id) });
    } catch (e) {
      setProjectError(friendlyError(e));
    } finally {
      setProjectBusy(false);
    }
  }

  function select(id?: string) {
    if (detached && !id) link.send({ type: "unfilter" });
    setStage(id);
    if (id) collapse(false);
  }
  const runName = project.backend_id === "spice" ? "Run PVT" : "Run to GDSII";
  function run(id?: string, resume?: FlowResumeOptions) {
    guard(resume ? "Resume flow" : id ? "Run to " + id : runName, unsaved => check({ target: id, resume, auto: true, unsaved }));
  }
  function launch(id?: string) {
    const unsaved = preflight?.unsaved;
    check(undefined);
    function start() {
      setStage(id);
      setLayoutTarget({});
      if (current) flow.start(project, id, preflight?.resume);
    }
    if (blocked()) return;
    if (unsaved) start();
    else guard(id ? "Run to " + id : runName, start);
  }
  const currentFlow = useRef(flow);
  useLayoutEffect(() => { currentFlow.current = flow; }, [flow]);
  async function cancelFlow() {
    if (await confirmAction("Cancel the running flow? Work in the current stage is lost.") &&
        currentFlow.current.runId === flow.runId) void currentFlow.current.cancel();
  }
  // A fix that Preflight offered continues with the same check and run.
  async function continueCheck(next: ProjectManifest, applied: string, pending = preflight) {
    const clean = !unsavedWork("all").length;
    change(next);
    if (!pending) return;
    let saved = true;
    if (clean && isProjectFile(projectPath)) {
      setProjectBusy(true);
      try {
        const result = await persist({ value: { ...next, ...simEdits } });
        if (result !== "saved") return;
      } catch (e) {
        saved = false;
        setProjectError(friendlyError(e));
      } finally {
        setProjectBusy(false);
      }
    }
    // The fix was this window's own edit, so it needs no second question about unsaved changes.
    check({ ...pending, auto: pending.auto && saved, unsaved: pending.unsaved || (clean && saved), applied });
  }
  function fixPreflight(action: QuickFixAction, label: string, auto: boolean) {
    if (action.kind === "set_config") {
      const next = configured(action, label);
      if (next) void continueCheck(next.manifest, next.applied, { ...preflight, auto });
    } else if (action.kind === "switch_target") {
      setTargets({ ...targets, [target.kind]: target });
      void continueCheck({ ...project, target: action.target }, label);
    } else fix(action);
  }
  function configured({ key, value }: QuickFixAction & { kind: "set_config" }, label?: string) {
    try {
      const manifest = configFix(project, key, value);
      const area = isAreaFix(key);
      const bounds = manifest.floorplan;
      const dimensions = area && bounds ? `Die ${bounds.die_area_um?.join(" ")} · Core ${bounds.core_area_um?.join(" ")} µm` : "";
      const applied = [label, dimensions].filter(Boolean).join(" · ");
      if (applied) offerUndo(applied, manifest.pdk, manifest.config, area ? bounds : undefined);
      return { manifest, applied };
    } catch (e) {
      setProjectError(friendlyError(e));
    }
  }
  // What the user asked for in the run that these diagnostics are about. Undefined means the full flow.
  const requested = flow.selected?.target_node_id ?? undefined;
  function openPanel(panel: string, field?: string | null) {
    if (detached) return link.send({ type: "open_panel", panel, field });
    const destination = panelDestination(panel, field);
    if (!destination) return setProjectError("Unknown panel: " + panel);
    maximize(false);
    if (destination.dialog) return showPackager(true);
    if (destination.focus) return editConfig(destination.focus);
    if (destination.cosim) showCosim(true);
    if (destination.floorplan) requestFloorplan(true);
    if (destination.signoff) requestSignoff(n => n + 1);
    if (destination.tab) setTab(destination.tab);
  }
  function fix(action: QuickFixAction, rerun = false) {
    if (action.kind === "open_panel") {
      openPanel(action.panel, action.field);
    } else if (action.kind === "open_file") {
      jump({ path: action.path, line: action.line });
    } else if (action.kind === "switch_target") {
      setTargets({ ...targets, [target.kind]: target });
      change({ ...project, target: action.target });
    } else if (action.kind === "set_config") {
      const next = configured(action);
      if (!next) return false;
      const { manifest, applied } = next;
      if (rerun && isAreaFix(action.key) && !jobsActive && !unsavedWork("all").length) {
        void continueCheck(manifest, applied, { target: requested, auto: true });
        return;
      }
      change(manifest);
      if (rerun) queueRun({ manifest, target: requested });
      editConfig(action.key);
    }
  }

  // Applying config invalidates the graph. Wait for the replacement subscription
  // so that even synchronous run_started events are attributed to the new plan.
  useEffect(() => {
    if (!rerun) return;
    if (rerun.manifest !== project || error || flow.error) queueRun(undefined);
    else if (jobsActive) {
      // Never start a flow by surprise after a long job.
      queueRun(undefined);
      setProjectError("Settings applied. Run again when this job finishes: " + flow.jobs[0]);
    }
    else if (!disabled) {
      queueRun(undefined);
      run(rerun.target);
    }
  }, [rerun, project, error, flow.error, disabled, jobsActive]);

  function status() {
    if (topError) return project.source_files.length ? "Invalid Top Module" : "Add sources";
    if (missingDcSource) return "Enter DC sweep source";
    if (error) return !project.source_files.length ? "Add sources" : "Plan error";
    if (!current) return "Planning…";
    if (flow.disconnected) return "Server disconnected";
    if (!flow.planReady) return "Connecting to events…";
    if (flow.cancelling) return "Cancelling…";
    if (flow.running) return client.mode === "mock" ? "Simulating" : "Running";
    if (lvsBusy) return "LVS running";
    if (powerState.active) return "Dynamic power running";
    if (lecState.active) return "Equivalence check running";
    if (signoff.active) return signoff.active === "pex" ? "Extracting parasitics" : "Physical verification running";
    if (simBusy) return "Simulation running";
    if (jobsActive) return;
    return flow.result?.text ?? "Ready";
  }
  const activity = [status(), ...flow.jobs].filter(Boolean);
  const selection = { nodes, selected, select };
  const comparing = tab === "Layout" && right === "Layout";
  const overlayPdk = useMemo(() => artifactTarget(allCheckpoints.flatMap(checkpointPaths), flow.projectRuns)?.pdk,
    [allCheckpoints, flow.projectRuns]);
  // Live progress and completion preserve the editor. Reviewing history and explicit navigation reset it.
  const layoutKey = JSON.stringify([opened, cleanRevision, project.id, project.backend_id, project.pdk,
    historical?.run_id, layoutRevision]);
  const layoutProps = {
    client, project, update: applyEdit, locked, documentId: layoutResult, checkpoints: limited ? [] : allCheckpoints, checkpointError,
    metrics: layoutResult === documentId ? metrics : existing?.run.metrics,
    refresh: () => reloadCheckpoints(n => n + 1),
    runs: flow.runs,
    schematic: {
      source: reportSource(flow.runs, remote?.active && !remote.review ? undefined : flow.selected, remote?.active ?? !!flow.active),
      revision: flow.latest?.run_id, probes: { jump, locate },
    },
  };
  const disconnected = flow.disconnected && <div className="error disconnected" role="alert">
    Server disconnected — reconnecting…
    <small>Running jobs continue on the server. Unsaved changes stay in this window.</small>
  </div>;
  const result = flow.banner;
  const unclear = circuitSetting(project, flow.error);
  return (
    <ProjectPath value={projectPath}>
    <RunGuard value={guardRun}>
    <div className={detached ? "detached" : "workbench"} data-nav-hidden={navHidden} data-dock={collapsed ? "collapsed" : maximized ? "maximized" : "normal"}>
      {detached ? <PanelBar panel={detached} name={project.name} path={projectPath}
        connected={flow.connected} close={dockBack} /> : <>
      <header>
        <Brand />
        <ProjectTools resetLayout={reset} toManager={toManager!} backends={backends}
          client={client} project={manifest} path={projectPath} dirty={dirty} locked={locked} switchLocked={switchLocked}
          preflight={() => check({ auto: false })}
          sweepActive={[...flow.sweeps, ...flow.mcRuns, ...flow.tunes, ...flow.regressions].some(s => !s.completed && !s.cancelled)}
          cleaned={keep => {
            setCleanedRuns(new Set(flow.projectRuns.map(run => run.run_id)));
            setCheckpoints([]);
            flow.restoreRuns(project.id, keep ? flow.projectRuns : []);
            setLayoutTarget({});
            flow.resetJobs();
            requestPlot(undefined);
            bumpCleanRevision(n => n + 1);
            reloadCheckpoints(n => n + 1);
            setLayoutRevision(n => n + 1);
          }}
          setBusy={setProjectBusy} confirmSwitch={confirmSwitch} opened={loadProject}
          save={save}
          saveAs={async path => {
            const result = await persist({ path, as: true });
            setProjectError("");
            if (result === "copied") notify({ text: "Saved as a new project with its own run history." });
          }}
          importFile={importProject} reportError={setProjectError}
          exported={path => notify(path === null ? undefined : { text: "Exported project.json to " + path })}
        />
        <fieldset disabled={switchLocked}>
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
            disabled={locked}
            icon={CircuitBoard}
            value={project.pdk}
            choices={[...new Set([...backend.supported_pdks, project.pdk])].map((p) => [p, p])}
            change={(pdk) => change({ ...project, pdk })}
          />
          <Picker
            label="Backend"
            disabled={locked}
            icon={Workflow}
            value={project.backend_id}
            choices={backends.filter(b => client.mode === "mock" || b.supported_domains.includes(project.domain)).map((b) => [b.id, backendNames[b.id] ?? b.display_name])}
            change={switchBackend}
          />
          <Picker
            label="Target"
            disabled={locked}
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
              disabled={locked}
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
            title={jobsActive ? "Available when this job finishes: " + flow.jobs.join(", ")
              : client.mode === "mock" ? "Simulate locally" : "Run using workspace source files"}
            disabled={runDisabled}
            onClick={() => run()}
          >
            <Play fill="currentColor" />
            {runName}
          </button>
          <button className="cancel" disabled={!flow.active || flow.cancelling} onClick={cancelFlow}>
            <Square />
            {flow.cancelling ? "Cancelling…" : "Cancel"}
          </button>
        </div>
        <div className="hardware" title={hw.adapter_name + " · " + hw.graphics_backend}>
          <Cpu />
          {hardware[hw.device_class]}
        </div>
      </header>
      {packaging && <Suspense fallback="Opening packager…">
        <Packager {...{ client, project, locked, projectPath }} update={applyEdit} close={() => showPackager(false)} />
      </Suspense>}
      {preflight && <Preflight generate={generate} clocks={clocks} client={client} project={project} {...preflight} disabled={runDisabled}
        close={() => check(undefined)} run={() => launch(preflight.target)} apply={fixPreflight} edit={editConfig} />}
      {editing && !flow.running && (
        <TargetSettings client={client} backendId={project.backend_id}
          target={editing}
          close={() => edit(undefined)}
          apply={(target) => {
            change({ ...project, target });
            edit(undefined);
          }}
        />
      )}
      {navHidden &&
        <button className="restore-nav" title="Expand Flow Navigator" onClick={() => hideNav(false)}><PanelLeftOpen /></button>}
      <Navigator key={project.id} hidden={navHidden} latest={flow.latest} outdated={freshness.outdated}
        run={navigatorRun} pdk={project.pdk} live={flow.running} startedAt={flow.active ? flow.startedAt : undefined}
        action={runName} cancelled={outcome?.stopped}
        collapse={() => hideNav(true)} lint={lint} locked={locked}
        reviewNumber={limited && limited === navigatorRun && limited.backend_id !== "spice" ? flow.runs.indexOf(limited) + 1 : undefined}
        {...selection} start={run} disabled={runDisabled} checkpoints={limited ? [] : checkpoints} open={viewArtifact} />
      {!navHidden && <Splitter pane="navigator" />}
      {!collapsed && !maximized && <Splitter pane="dock" />}
      </>}
      {detached === "logs" && disconnected}
      {detached !== "logs" && <main>
        {disconnected}
        {startupNotice}
        {!detached && <nav>
          {tabs.map(([name, Icon]) => (
            <div className="tab-pair" key={name}
              data-side={right ? tab === name ? right === name ? "L/R" : "L" : right === name ? "R" : undefined : undefined}>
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
        <div className={visible("Flow Config") ? "config-feedback" : "flow-feedback"}>
          {invalidMeasurement && <div role="alert" className="error">Run PVT requires a name and expression for every .meas entry.</div>}
          {topError && project.source_files.length > 0 && tab !== "Flow Config" && (
            <div className="error" role="alert">
              {topError} <button onClick={() => editConfig("top_module")}>Edit Top Module</button>
            </div>
          )}
          {projectError && (
            <div className="error" role="alert">
              {projectError}
              <button onClick={() => setProjectError("")}>Dismiss</button>
            </div>
          )}
          {error && (project.source_files.length > 0 || tab === "Flow Config" || !schema) && (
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
          {invalidNumber && <div className="error notice" role="alert">
            {invalidNumber}
            <button onClick={() => editConfig(Object.keys(numbers)[0])}>Open Flow Config</button>
          </div>}
          {extraDraft && <div className="error notice extra-error" role="alert">
            Invalid extra variables. {extraDraft.error} Fix or clear the input before saving or running.
            <button onClick={() => editConfig(extraDraft.key)}>Open Flow Config</button>
          </div>}
          {!detached && result && (result.level === "error" || result.level === "warning") && dismissed !== result.run.run_id &&
            <RunBanner key={result.run.run_id} config={project.config} result={result} locked={locked} disabled={runDisabled}
              items={flow.selected?.run_id === result.run.run_id ? diagnostics.items : []}
              apply={fix} again={() => run(result.run.target_node_id ?? undefined)}
              diagnostics={() => { collapse(false); openDockTab(4); }}
              dismiss={() => dismissRun(result.run.run_id)} />}
        </div>
        {brokenProject === projectPath && !broken?.dismissed && <div className="error notice broken-project" role="alert">
          Project file on disk cannot be parsed (possible Git merge conflict). The settings shown in memory may be stale.
          <button onClick={() => jump({ path: projectPath, generated: true })}>Open .ohw in Sources</button>
          <button disabled={!!locked || !!extraDraft} onClick={() => void recoverProject("broken")}>Overwrite disk with current settings</button>
          <button onClick={() => setBroken({ path: projectPath, dismissed: true })}>Dismiss</button>
        </div>}
        {missingProject?.path === projectPath && !missingProject.dismissed && <div className="error notice" role="alert">
          {projectPath} was deleted or moved on disk.
          <button disabled={!!locked || !!extraDraft} onClick={() => void recoverProject("missing")}>Save again</button>
          <button onClick={() => setMissingProject({ path: projectPath, dismissed: true })}>Dismiss</button>
        </div>}
        {externalSave && <ProjectNotice source={externalSave.source} path={externalSave.path} dirty={dirty} locked={!!locked}
          reload={() => void reloadProject().catch(e => setProjectError(friendlyError(e)))}
          keep={() => {
            // The next save replaces this version, so it no longer counts as an unseen change.
            live.current = { ...live.current, snapshot: externalSave.project };
            setSnapshot(externalSave.project);
            trackDisk(externalSave.path, externalSave.project.updated_at, externalSave.fileHash);
            setExternalSave(undefined);
          }} />}
        {undoable && <SettingsUndo source={undoable.source} edited={signature(undoable.filelist
          ? filelistSnapshot(project, undoable.filelist.key) : [project.pdk, project.config]) !== undoable.after}
          locked={!!locked} dismiss={() => undoSettings(undefined)}
          undo={() => {
            const { pdk, config } = undoable.before;
            const floorplan = undoPlan(project, undoable.resize);
            change(undoable.filelist ? restoreFilelist(project, undoable.filelist) : { ...project, pdk, config, floorplan });
            undoSettings(undefined);
          }} />}
        {flow.error && (
          <div className="error" role="alert">
            {friendlyError(flow.error)}
            {unclear && <button onClick={() => { flow.dismiss(); editConfig(unclear.key); }}>{unclear.label}</button>}
            <button onClick={flow.dismiss}>Dismiss</button>
          </div>
        )}
        <div className="panes" data-split={!!right}>
          {right && <Splitter pane="split" />}
          {visited.current.has("PPA & Timing") && <Pane {...pane("PPA & Timing")}>
            <Dashboard audits={audits} fingerprints={freshness.fingerprints}
              signoffRequest={signoffRequest} update={applyEdit}
              project={manifest} locked={locked} lec={lecState}
              lecOutdated={staleProof(lecState.result, freshness.fingerprints)}
              powerPanel={{
                state: powerState, viewHeatmap: showDynamic,
                outdated: stalePower(powerState.result, freshness.fingerprints),
                command: input => {
                  const start = () => detached && remote ? link.send({ type: "power", input }) : void power.command(input, powerLayout);
                  if (input === "cancel") start();
                  else guard("Dynamic power", start);
                },
              }}
              outdated={freshness.outdated} partial={partial}
              sources={() => setTab("Sources")} run={() => run()} runDisabled={runDisabled}
              restore={async record => {
                if (!record.config_snapshot) return;
                const { config, floorplan, restored } = snapshotSettings(project, record.config_snapshot, record.floorplan_snapshot);
                if (await applySettings("Restore Settings · " + restored.join(", "), record.pdk, config, floorplan)) selectRun(undefined);
              }}
              synthReady={synthReady} gdsReady={gdsReady}
              command={(stage, options) => {
                const start = () => detached && remote ? link.send({ type: "lec", stage, options }) : runLec(stage, options);
                if (stage === "cancel") start();
                else guard("The equivalence check", start);
              }}
              progress={liveVerification ? displayLogs.at(-1)?.text : undefined}
              probe={probe} openSchematic={openSchematic} jump={jump} generate={generate}
              openReport={path => jump({ path, generated: true })}
              physical={(project.backend_id === "spice" || (project.domain === "mixed_signal" && signoff.pex)) && <Suspense fallback="Loading signoff…">
                <AnalogSignoff signoffRequest={signoffRequest} client={client} project={project} update={applyEdit} locked={locked}
                  saveView={saveView} runs={remote?.runs ?? flow.runs} state={signoff} outdated={freshness.verify} pexOutdated={freshness.pex} open={path => jump({ path, generated: true })}
                  run={command => {
                    const start = () => detached && remote ? link.send({ type: "physical", command }) : void physical.run(command);
                    if (command.kind === "cancel") start();
                    else guard(command.kind === "pex" ? "Parasitic extraction" : "Physical verification", start);
                  }} />
              </Suspense>}
              lvs={lvs} lvsProgress={liveVerification ? displayLogs.at(-1)?.text : undefined}
              lvsEnabled={!locked && gdsReady && hasFinalGds(checkpoints, layoutDocument(flow.latest?.metrics))}
              key={opened + project.id + project.backend_id + project.pdk}
              documentId={documentId}
              reportRevision={cleanRevision}
              cosim={cosim.result} cosimOutdated={freshness.cosim} unclocked={unclocked} openCosim={openCosim}
              runs={flow.runs} projectRuns={flow.projectRuns} outcomes={flow.outcomes} activeRun={flow.latest}
              metrics={metrics}
              selected={remote?.active && !remote.review ? undefined : flow.selected}
              selectRun={selectRun}
              live={remote?.active ?? !!flow.active}
              client={client}
              open={viewArtifact}
              analog={project.backend_id === "spice"}
            />
          </Pane>}
          {visited.current.has("Waveforms") && (
            <Pane {...pane("Waveforms")} live>
              <Suspense fallback="Opening waveforms…">
                <Waveforms plotRequest={plotRequest} cosimLogs={flow.cosimLogs} clearCosim={flow.clearCosim} regressions={flow.regressions} merge={flow.mergeRegressionRuns} connected={flow.connected}
                  cosim={cosimShown} showCosim={showCosim} savedCosim={{ result: cosim.result, record: recordCosim, outdated: freshness.cosim }} sourceSaves={sourceSaves} rtl={rtl}
                  sample={sample} key={opened + ":" + cleanRevision} active={visible("Waveforms")}
                  result={cornerWave} doc={waveform} onDocument={doc => {
                    setWaveform(doc);
                    if (detached) link.send({ type: "waveforms", doc });
                  }}
                  project={manifest} projectPath={projectPath} client={client} locked={locked} jobsActive={jobsActive} stream={flow.simStream}
                  updateCosim={cosim_setup => {
                    setSimEdits(prev => ({ ...prev, cosim_setup, updated_at: manifest.updated_at }));
                    if (detached) link.send({ type: "edit", project: { ...manifest, cosim_setup } });
                  }}
                  jump={jump} save={saveProfiles} busyChanged={setSimBusy} />
              </Suspense>
            </Pane>
          )}
          {visited.current.has("Sweep") && schema?.backend_id === project.backend_id && <Pane {...pane("Sweep")}>
            <Suspense fallback="Loading sweep…"><Sweep key={opened + project.backend_id + project.pdk} {...{ client, schema, project }}
              tune={{ tunes: flow.tunes, mergeTunes: flow.mergeAutoTunes, connected: flow.connected }}
              monteCarlo={project.backend_id === "spice" && <Suspense fallback="Loading Monte Carlo…">
                <MonteCarlo {...{ client, schema, project }} draft={mcDraft} edit={setMcDraft}
                  locked={runDisabled} records={flow.mcRuns} listError={flow.mcError} merge={flow.mergeRuns} />
              </Suspense>}
              records={flow.sweeps} listError={flow.sweepError} nodes={flow.nodes} locked={disabled} jobsActive={jobsActive}
              apply={async overrides => {
                if (await applySettings("Apply Config", project.pdk, { ...project.config, ...overrides })) setTab("Flow Config");
              }} /></Suspense>
          </Pane>}
          {visited.current.has("Layout") && <Pane {...pane("Layout")}>
            <Layout {...layoutProps} openFloorplan={floorplanRequested ? () => requestFloorplan(false) : undefined}
              openNetlist={netlistRequested ? () => requestNetlist(false) : undefined}
              schematic={{ ...layoutProps.schematic, view: schematic, change: showSchematic }}
              view={{ projectId: project.id, overlayPdk, focus, cell, synced, setSynced, dynamicFocus, dynamicMap, powerLayout: powerState.layout }}
              onDocument={doc => {
                if (dynamicFocus?.path !== doc) focusDynamic(undefined);
                setLayoutTarget({ artifact: doc });
                if (detached && !synced) link.send({ type: "layout", doc: doc ?? "" });
              }}
              key={layoutKey}
              peer={peer}
              artifact={artifact}
            />
          </Pane>}
          {comparing && <div className="workspace" data-pane="Layout comparison" style={{ gridColumn: 3 }}>
            <Layout {...layoutProps} key={opened + ":" + cleanRevision + ":" + project.pdk + ":" + historical?.run_id}
              view={{ projectId: project.id, overlayPdk, dynamicMap, powerLayout: powerState.layout, synced: compareSync, setSynced: setCompareSync }}
              artifact={artifact} onDocument={() => {}} />
          </div>}
          {visited.current.has("Sources") && (
            <Pane {...pane("Sources")} live>
              <Suspense fallback="Loading editor…">
                <Sources openLayout={viewArtifact} plotNet={plotNet} diagnostics={diagnostics.items} logs={flow.logs} ref={sources} onSaved={(path, content) => { freshness.refresh(); countSave(); link.fileSaved(path, content); }} relink={relink}
                  references={path => projectReferences(manifest, path)}
                  key={opened} onDocument={setSourceDoc} location={location} client={client} active={visible("Sources")} project={project}
                  cleanRevision={cleanRevision}
                  apply={applyRtl} generate={generate} clocks={clocks}
                  applyFilelist={(next, key) => {
                    if (live.current.project !== project) return;
                    offerUndo(".f Filelist", next.pdk, next.config, undefined, filelistSnapshot(next, key));
                    change(next);
                  }}
                  lint={lint} projectPath={projectPath}
                  locked={flow.running || projectBusy || simBusy || verification.busy}
                  dirtyChanged={setSourceDirty} busyChanged={setSourceBusy}
                  update={(source_files) => change({ ...project, source_files })}
                  relocate={(path) => {
                    disk.current = disk.current && isProjectFile(path) ? { ...disk.current, path } : undefined;
                    remember(snapshot, path);
                  }}
                  openProject={async (path) => {
                    if (await confirmSwitch()) loadProject(await client.openProject(path));
                  }}
                />
              </Suspense>
            </Pane>
          )}
          {visited.current.has("Flow Config") && schema?.backend_id === project.backend_id && <Pane {...pane("Flow Config")}>
            <Config client={client} focusField={focusField} sourceSaves={sourceSaves}
              numbers={numbers} onNumbers={drafts => {
                setNumbers(drafts);
                if (detached && remote) link.send({ type: "numbers", drafts });
              }}
              extraDraft={extraDraft} onExtraDraft={draft => {
                notify(undefined);
                setExtraDraft(draft);
                if (detached && remote) link.send({ type: "extraDraft", draft });
              }}
              key={opened + project.id + backend.id}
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
              updateSetup={setup => change({ ...project, analog_setup: cleanSetup(setup, snapshot.analog_setup) })}
              pending={!current && !error && !topError && !missingDcSource}
              bundle={
                !error && !topError && !missingDcSource && plan?.project.backend_id === project.backend_id &&
                plan.project.id === project.id && plan.project.top_module === project.top_module
                  ? plan.bundle
                  : null
              }
              update={(config, before, key) => change(normalizeConfig(snapshot, updateConfig(project, config, before, key), schema))}
              sync={change}
              disabled={locked}
            />
          </Pane>}
        </div>
      </main>}
      {(!detached || detached === "logs") && <Dock projectPath={projectPath} key={opened + ":" + flow.logRevision + ":" + liveVerification + ":" + !!lvs?.busy + ":" + !!lecState.active}
        openArtifact={openArtifact} plan={!cleaned && sameDesign && !historical ? plan?.graph : undefined}
        run={cleaned ? undefined : flow.selected} checkpoints={cleaned || historical ? [] : checkpoints}
        pop={detached ? undefined : () => pop("logs")}
        maximized={maximized} maximize={() => { collapse(false); maximize(!maximized); }}
        {...selection}
        diagnostics={<Diagnostics client={client} edit={editConfig} key={opened} {...diagnostics} locked={locked} apply={fix} failure={failure}
          open={what => {
            if (what === "corners") return detached ? link.send({ type: "show", name: "PPA & Timing" }) : setTab("PPA & Timing");
            openDockTab(what === "errors" ? 2 : what === "warnings" ? 1 : 0);
          }}
          project={project} logs={flow.logs} stopped={stopped} runLabel={requested ? "run to " + requested : runName.replace("Run", "run")} />}
        count={diagnostics.items.length} macros={macroNames}
        fresh={!liveVerification && !remote?.active && flow.fresh}
        cleared={link.remote ? link.remote.cleared : flow.logsCleared} restore={restoreLogs}
        request={dockTab} handled={() => openDockTab(undefined)}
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
        {activity.map((text, i) => <span title={text} className={"activity " + (!i && result && text === result.text ? result.level : "")} key={i}>
          {!i && <Activity />}
          <span className="job-summary" title={text}>{text}</span>
        </span>)}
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
      {notice && <div className="save-notice" role="status">{notice.text}</div>}
      {diskConflict && <ProjectConflict {...diskConflict} />}
      {waiting && <SaveGuard label={waiting.label} items={unsavedWork(waiting.scope)}
        suggested={dirty && waiting.scope === "all" && !isProjectFile(projectPath) && !client.pickSaveProjectPath
          ? suggestedSavePath(projectPath, project) : undefined}
        save={saveForRun} close={() => ask(undefined)}
        run={unsaved => {
          ask(undefined);
          if (!blocked()) waiting.run(unsaved);
        }} />}
    </div>
    </RunGuard>
    </ProjectPath>
  );
}
