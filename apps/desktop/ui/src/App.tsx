import { lazy, Suspense, useEffect, useState } from "react";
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
  docker: { kind: "docker", image: "openroad/orfs", mounts: [] },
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
      <select aria-label={label} value={value} onChange={(e) => change(e.target.value)}>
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
  const [project, setProject] = useState(projects[0]);
  const [targets, setTargets] = useState<Record<string, ConfigurableTarget | undefined>>({});
  const [editing, edit] = useState<ConfigurableTarget>();
  const [schema, setSchema] = useState<ConfigSchema>();
  const [plan, setPlan] = useState<{
    graph: FlowGraph;
    bundle: GeneratedConfigBundle;
    project: ProjectManifest;
    manifest: ProjectManifest;
  }>();
  const [tab, setTab] = useState("PPA & Timing");
  const [stage, setStage] = useState<string>();
  const [collapsed, collapse] = useState(false);
  const [error, fail] = useState("");
  const [retry, refresh] = useState(0);
  const backend = backends.find((b) => b.id === project.backend_id)!;
  const current = plan?.project === project;
  const flow = useFlow(client, project, current ? plan.graph : undefined);
  const disabled = !current || !flow.connected || flow.running || !plan?.graph.nodes.length || !!error;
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
        const defaults = Object.fromEntries(
          schema.sections.flatMap((s) => s.fields.map((f) => [f.key, f.default_value])),
        );
        const manifest = { ...project, config: { ...defaults, ...project.config } };
        const [graph, bundle] = await Promise.all([
          client.planFlow(manifest),
          client.previewConfig(manifest),
        ]);
        if (new Set(graph.nodes.map((n) => n.id)).size !== graph.nodes.length)
          throw new Error("Duplicate flow stages. Check corner names.");
        if (active) {
          setPlan({ graph, bundle, project, manifest });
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

  function switchBackend(id: string) {
    const next = backends.find((b) => b.id === id)!;
    const analog = id === "spice";
    const base = analog === (project.domain === "analog") ? project : projects[analog ? 2 : 0];
    change({
      ...base,
      target: project.target,
      backend_id: id,
      config: {},
      pdk: next.supported_pdks.includes(project.pdk) ? project.pdk : next.supported_pdks[0],
    });
  }

  function select(id?: string) {
    setStage(id);
    if (id) collapse(false);
  }
  function run(id?: string) {
    select(id);
    collapse(false);
    if (current) flow.start(plan.manifest, id);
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
        <fieldset disabled={flow.running}>
          <Picker
            label="Project"
            icon={FolderClosed}
            value={project.id}
            choices={projects.map((p) => [p.id, p.name])}
            change={(id) => change(projects.find((p) => p.id === id)!)}
          />
          <Picker
            label="PDK"
            icon={CircuitBoard}
            value={project.pdk}
            choices={backend.supported_pdks.map((p) => [p, p])}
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
              if (id === "local") change({ ...project, target: { kind: "local" } });
              else if (saved) change({ ...project, target: saved });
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
      {editing && !flow.running && (
        <TargetSettings
          target={editing}
          close={() => edit(undefined)}
          apply={(target) => {
            setTargets({ ...targets, [target.kind]: target });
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
              {name}
            </button>
          ))}
        </nav>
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
              <Sources key={project.id} project={project} />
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
              disabled={flow.running}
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
