import { simulationMetrics } from "./mockPhysical";
import type {
  AppEvent,
  FlowGraph,
  FlowNode,
  LogLine,
  NodeStatus,
  ProjectManifest,
} from "../contracts/protocol";
import { runs } from "../demo";

function line(
  text: string,
  node_id?: string,
  severity: LogLine["severity"] = "info",
  time = Date.now(),
): LogLine {
  return { seq: 0, timestamp: new Date(time).toISOString(), node_id, severity, text };
}

function append(logs: LogLine[], ...entries: LogLine[]) {
  return logs.concat(entries.map((entry, i) => ({ ...entry, seq: logs.length + i + 1 })));
}

const sampleStages: Record<string, [number, string]> = {
  synth: [43, "Mapped RTL to sky130_fd_sc_hd standard cells."],
  floorplan: [18, "Floorplan and power distribution network initialized."],
  place: [84, "Placement legalized. No overlapping instances."],
  cts: [32, "Clock tree synthesized for core_clock."],
  route: [156, "Detailed routing complete. DRC violations: 0"],
  finish: [49, "Static timing analysis complete. WNS: +0.36 ns   TNS: 0.00 ns"],
};

export function sampleSession(graph: FlowGraph) {
  let logs: LogLine[] = [];
  let time = Date.now() - 382000;
  const nodes = graph.nodes.map((node) => {
    if (!sampleStages[node.id] || node.status !== "pending") {
      logs = append(logs, line(node.label + " · " + node.status, node.id));
      return node;
    }
    const [seconds, message] = sampleStages[node.id];
    const started_at = new Date(time).toISOString();
    time += seconds * 1000;
    if (node.id === "route")
      logs = append(
        logs,
        line(
          "High routing demand near macro boundary. Rerouting local nets.",
          node.id,
          "warning",
          time - 8000,
        ),
      );
    logs = append(logs, line(message, node.id, "info", time));
    if (node.id === "finish")
      logs = append(
        logs,
        line("Writing GDSII stream to results/sky130hd/picorv32/6_final.gds", node.id, "stdout", time),
        line("Demo flow completed successfully in 00:06:22.", node.id, "info", time),
      );
    const status: NodeStatus = node.id === "route" ? "succeeded_with_warnings" : "succeeded";
    return { ...node, status, started_at, finished_at: new Date(time).toISOString() };
  });
  return { nodes, logs };
}

// Walk dependencies, not the displayed group order (SPICE corners are siblings).
export function executionOrder(nodes: FlowNode[], target_node_id?: string) {
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const order = new Set<string>();
  const visiting = new Set<string>();
  function visit(id: string) {
    if (order.has(id)) return;
    const node = byId.get(id);
    if (!node || visiting.has(id)) throw new Error("Invalid dependency at " + id);
    visiting.add(id);
    node.depends_on.forEach(visit);
    visiting.delete(id);
    order.add(id);
  }
  if (target_node_id) visit(target_node_id);
  else nodes.forEach((node) => visit(node.id));
  return [...order];
}

export function simulate(
  project: ProjectManifest,
  graph: FlowGraph,
  target: string | undefined,
  emit: (event: AppEvent) => void,
) {
  const queue = executionOrder(graph.nodes, target);
  const start = Date.now();
  const run_id = "mock-" + start;
  let seq = 0;
  let timer: number;
  function log(text: string, node?: string, severity?: LogLine["severity"]) {
    emit({ event: "log_batch", run_id, lines: [{ ...line(text, node, severity), seq: ++seq }] });
  }
  function status(node_id: string, status: NodeStatus) {
    emit({ event: "node_status_changed", run_id, node_id, status });
  }
  function finish(succeeded: boolean) {
    const sample = runs[runs.length - 1].metrics;
    const { synth_area_um2, instance_count, sequential_count } = sample.digital!;
    const digital = target === "synth" ? { synth_area_um2, instance_count, sequential_count } : sample.digital;
    const metrics = project.backend_id === "spice" ? simulationMetrics(project.analog_setup?.sim_view, succeeded)
      : { digital: succeeded ? digital : null, analog_corners: [], extra: {} };
    emit({ event: "run_metrics_updated", run_id, metrics });
    emit({
      event: "run_finished",
      record: {
        run_id,
        project_id: project.id,
        target_node_id: target,
        config_snapshot: structuredClone(project.config),
        backend_id: project.backend_id,
        pdk: project.pdk,
        label: project.name + (target ? " (to " + target + ")" : " (simulated)"),
        started_at: new Date(start).toISOString(),
        finished_at: new Date().toISOString(),
        duration_secs: (Date.now() - start) / 1000,
        succeeded,
        ...(project.backend_id === "spice" && { sim_view: project.analog_setup?.sim_view ?? "schematic" }),
        metrics,
      },
    });
  }
  function next() {
    const id = queue[0];
    if (!id) {
      log("Simulation complete.");
      return finish(true);
    }
    const label = graph.nodes.find((node) => node.id === id)!.label;
    status(id, "running");
    log("Starting " + label, id);
    timer = window.setTimeout(() => {
      queue.shift();
      status(id, "succeeded");
      log(label + " complete (simulated).", id);
      next();
    }, 1600);
  }
  emit({
    event: "run_started",
    run_id,
    graph: {
      ...graph,
      nodes: graph.nodes.map((node) => ({ ...node, status: queue.includes(node.id) ? "queued" : "pending" })),
    },
  });
  log("Simulation started · no EDA tools will run.");
  next();
  return {
    projectId: project.id,
    runId: run_id,
    cancel() {
      window.clearTimeout(timer);
      queue.forEach((id) => status(id, "cancelled"));
      log("Simulation cancelled.", queue[0], "warning");
      finish(false);
    },
  };
}
