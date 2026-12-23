import { lazy, Suspense, useEffect, useRef, useState } from "react";
import {
  Activity,
  ChartNoAxesCombined,
  ChevronDown,
  CircuitBoard,
  Cpu,
  Download,
  FolderClosed,
  Layers3,
  Monitor,
  Play,
  Settings,
  SlidersHorizontal,
  Square,
  Upload,
  Workflow,
  type LucideIcon,
} from "lucide-react";
import type {
  ConfigSchema,
  FlowGraph,
  GeneratedConfigBundle,
  ProjectManifest,
} from "./contracts/protocol";
import { createClient } from "./transport/client";
import { Config } from "./Config";
import { Dashboard } from "./Dashboard";
import { Dock, Navigator } from "./FlowPanels";
import { Layout, layoutDocument } from "./Layout";
import { TargetSettings, type ConfigurableTarget } from "./TargetSettings";
import { exportProject, parseProject } from "./projectFile";
import { projects } from "./demo";
import { useFlow } from "./useFlow";
import "./style.css";

const Sources = lazy(() => import("./Sources"));
const tabs = [
  ["Sources", FolderClosed],
  ["Flow Config", SlidersHorizontal],
  ["PPA & Timing", ChartNoAxesCombined],
  ["Layout", Layers3],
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
  icon: Icon,
  value,
  choices,
  change,
}: {
  label: string;
  icon: LucideIcon;
  value: string;
  choices: string[][];
  change: (id: string) => void;
}) {
  return (
    <label className="picker">
      <Icon />
      <span>{label}</span>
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
  return { client, hw, backends };
}

export function App() {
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
  return <Workbench {...services} />;
}

function Workbench({ client, hw, backends }: Awaited<ReturnType<typeof loadServices>>) {
  const fileInput = useRef<HTMLInputElement>(null);
  const [catalog, setCatalog] = useState(projects);
  const [importing, setImporting] = useState(false);
  const [importError, setImportError] = useState("");
  const [project, setProject] = useState(projects[0]);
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
  const backend = backends.find((b) => b.id === project.backend_id)!;
  const current = plan?.project === project;
  const flow = useFlow(client, project, current ? plan.graph : undefined);
  const locked = flow.running || importing;
  const disabled = locked || !current || !flow.connected || !plan?.graph.nodes.length || !!error;
  const documentId = layoutDocument(flow.metrics);
  const target = project.target;
  const destination = target.kind === "ssh_remote" ? target.host : target.kind === "docker" ? target.image || "Auto" : "";
  const selected = flow.nodes.find((n) => n.id === stage);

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
    if (!schema || schema.backend_id !== project.backend_id) return;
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
  }, [client, project, schema, retry]);

  function change(next: ProjectManifest) {
    fail("");
    setStage(undefined);
    setProject(next);
  }

  async function importProject(file: File) {
    setImporting(true);
    setImportError("");
    try {
      const next = parseProject(await file.text(), backends);
      // Check backend-specific settings before replacing the current project.
      await client.previewConfig(next);
      setTargets({});
      setCatalog((prev) => [...prev.filter((p) => p.id !== next.id), next]);
      change(next);
    } catch (e) {
      setImportError("Could not import project.json. " + String(e));
    } finally {
      setImporting(false);
    }
  }

  function switchBackend(id: string) {
    const next = backends.find((b) => b.id === id)!;
    const sameDomain = (id === "spice") === (project.backend_id === "spice");
    const example = projects.find((p) => p.backend_id === id);
    const base = sameDomain || !example ? project : example;
    change({
      ...base,
      target: project.target,
      backend_id: id,
      config: base === project ? {} : base.config,
      pdk: next.supported_pdks[0],
    });
  }

  function select(id?: string) {
    setStage(id);
    if (id) collapse(false);
  }
  function run(id?: string) {
    select(id);
    collapse(false);
    if (current) flow.start(project, id);
  }
  function status() {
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
        <div className="brand">
          <svg width="32" height="32" viewBox="0 0 32 32" fill="none" aria-hidden="true">
            <path fill="currentColor" d="M9 3h6L5 29H0zM26 3h6L22 29h-6zM13 13h9l-2 6h-9z" />
          </svg>
          Open<span>HIGHWAY</span>
        </div>
        <fieldset disabled={locked}>
          <Picker
            label="Project"
            icon={FolderClosed}
            value={project.id}
            choices={catalog.map((p) => [p.id, p.name])}
            change={(id) => change(catalog.find((p) => p.id === id)!)}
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
            choices={backends.map((b) => [b.id, backendNames[b.id] ?? b.display_name])}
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
          <input
            ref={fileInput}
            type="file"
            accept=".json,application/json"
            hidden
            onChange={(e) => {
              const file = e.target.files?.[0];
              e.target.value = "";
              if (file) void importProject(file);
            }}
          />
          <button
            className="project-file"
            title="Import project.json"
            aria-label="Import project.json"
            disabled={locked}
            onClick={() => fileInput.current?.click()}
          >
            <Upload />
            <span>Import</span>
          </button>
          <button
            className="project-file"
            title="Export project.json"
            aria-label="Export project.json"
            disabled={!current || !!error || importing}
            onClick={() => exportProject(project)}
          >
            <Download />
            <span>Export</span>
          </button>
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
      <Navigator {...selection} start={run} disabled={disabled} />
      <main>
        <nav>
          {tabs.map(([name, Icon]) => (
            <button key={name} aria-pressed={tab === name} onClick={() => setTab(name)}>
              <Icon />
              {name === "PPA & Timing" && project.backend_id === "spice" ? "PVT Corners" : name}
            </button>
          ))}
        </nav>
        {importError && (
          <div className="error" role="alert">
            {importError}
            <button onClick={() => setImportError("")}>Dismiss</button>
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
              key={project.id + project.backend_id}
              projectName={project.name}
              runs={flow.runs}
              metrics={flow.metrics}
              selected={flow.selected}
              selectRun={flow.selectRun}
              live={!!flow.active}
              client={client}
              open={() => setTab("Layout")}
              analog={project.backend_id === "spice"}
            />
          )}
          {tab === "Layout" && (
            <Layout
              key={`${project.id}:${project.backend_id}:${flow.selected?.run_id ?? flow.runId}:${documentId}`}
              client={client}
              documentId={documentId}
              metrics={flow.metrics}
            />
          )}
          {tab === "Sources" && (
            <Suspense fallback="Loading editor…">
              <Sources key={JSON.stringify([project.id, project.source_files])} project={project} />
            </Suspense>
          )}
          {tab === "Flow Config" && schema?.backend_id === project.backend_id && (
            <Config
              key={project.id + backend.id}
              schema={schema}
              project={project}
              pending={!current && !error}
              bundle={
                !error && plan?.project.backend_id === project.backend_id && plan.project.id === project.id
                  ? plan.bundle
                  : null
              }
              update={(config) => change({ ...project, config })}
              disabled={locked}
            />
          )}
        </div>
      </main>
      <Dock
        {...selection}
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
        <span className="push">
          {project.top_module} · {project.pdk}
        </span>
        <span>
          Execution · {client.mode === "mock" ? "Simulation" : target.kind}
          {client.mode !== "mock" && destination && <code title={destination}>{destination}</code>}
        </span>
      </footer>
    </div>
  );
}
