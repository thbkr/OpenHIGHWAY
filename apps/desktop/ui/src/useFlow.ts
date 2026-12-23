import { useEffect, useState } from "react";
import type { FlowGraph, FlowNode, LogLine, NodeStatus } from "./contracts/protocol";

type Session = {
  nodes: FlowNode[];
  logs: LogLine[];
  queue: string[];
};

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

function initialSession(graph: FlowGraph, sample: boolean): Session {
  let logs: LogLine[] = [];
  let time = Date.now() - 382000;
  const nodes = graph.nodes.map((node) => {
    if (!sample || !sampleStages[node.id] || node.status !== "pending") {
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
  return { nodes, logs, queue: [] };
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

// Local rehearsal only. No execution/cancellation transport is exposed yet.
export function useFlow(graph: FlowGraph | null, sample: boolean) {
  const [session, setSession] = useState<Session>({ nodes: [], logs: [], queue: [] });
  useEffect(() => {
    if (graph) setSession(initialSession(graph, sample));
  }, [graph, sample]);

  function start(target_node_id?: string) {
    if (!graph || session.queue.length) return;
    try {
      const queue = executionOrder(graph.nodes, target_node_id);
      const nodes = graph.nodes.map(
        (node): FlowNode => ({
          ...node,
          status: node.id === queue[0] ? "running" : queue.includes(node.id) ? "queued" : "pending",
          started_at: node.id === queue[0] ? new Date().toISOString() : null,
          finished_at: null,
        }),
      );
      setSession({
        nodes,
        queue,
        logs: append(
          session.logs,
          line("Simulation started · no EDA tools will run."),
          line("Starting " + nodes.find((n) => n.id === queue[0])?.label, queue[0]),
        ),
      });
    } catch (error) {
      setSession({ ...session, logs: append(session.logs, line(String(error), undefined, "error")) });
    }
  }
  useEffect(() => {
    if (!session.queue.length) return;
    const timer = setTimeout(
      () =>
        setSession((prev) => {
          const [id, ...queue] = prev.queue;
          if (!id) return prev;
          const now = new Date().toISOString();
          const nodes = prev.nodes.map((node): FlowNode => {
            if (node.id === id) return { ...node, status: "succeeded", finished_at: now };
            if (node.id === queue[0]) return { ...node, status: "running", started_at: now };
            return node;
          });
          const next = nodes.find((n) => n.id === queue[0]);
          return {
            nodes,
            queue,
            logs: append(
              prev.logs,
              line(nodes.find((n) => n.id === id)?.label + " complete (simulated).", id),
              next ? line("Starting " + next.label, next.id) : line("Simulation complete."),
            ),
          };
        }),
      1600,
    );
    return () => clearTimeout(timer);
  }, [session.queue]);

  function cancel() {
    setSession((prev) => ({
      queue: [],
      logs: append(prev.logs, line("Simulation cancelled.", prev.queue[0], "warning")),
      nodes: prev.nodes.map((node) =>
        node.status === "running" || node.status === "queued"
          ? { ...node, status: "cancelled", finished_at: new Date().toISOString() }
          : node,
      ),
    }));
  }
  return {
    ...session,
    start,
    cancel,
    running: !!session.queue.length,
    clear: () => setSession((prev) => ({ ...prev, logs: [] })),
  };
}
