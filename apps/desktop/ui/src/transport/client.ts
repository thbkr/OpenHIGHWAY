import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { simulate } from "./simulate";
import type {
  AppEvent,
  BackendInfo,
  ConfigSchema,
  ConfigField,
  FlowGraph,
  GeneratedConfigBundle,
  HardwareProfile,
  LayoutInfo,
  ProjectManifest,
  ViewportRequest,
} from "../contracts/protocol";

type EventHandler = (event: AppEvent) => void;
type ConnectionHandler = (connected: boolean) => void;

export interface OpenHighwayClient {
  mode: "tauri" | "http" | "mock";
  probeHardware(): Promise<HardwareProfile>;
  listBackends(): Promise<BackendInfo[]>;
  getConfigSchema(backendId: string): Promise<ConfigSchema>;
  previewConfig(project: ProjectManifest): Promise<GeneratedConfigBundle>;
  planFlow(project: ProjectManifest): Promise<FlowGraph>;
  runFlow(project: ProjectManifest, targetNodeId?: string): Promise<string>;
  cancelRun(runId: string): Promise<void>;
  // Returns cleanup immediately, even while the event stream is connecting.
  subscribeEvents(onEvent: EventHandler, onConnection?: ConnectionHandler): () => void;
  describeLayout(documentId: string): Promise<LayoutInfo>;
  renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray>;
}

class TauriTransport implements OpenHighwayClient {
  mode = "tauri" as const;

  probeHardware() {
    return invoke<HardwareProfile>("probe_hw");
  }
  listBackends() {
    return invoke<BackendInfo[]>("list_backends");
  }
  getConfigSchema(backendId: string) {
    return invoke<ConfigSchema>("get_config_schema", { backendId });
  }
  previewConfig(project: ProjectManifest) {
    return invoke<GeneratedConfigBundle>("preview_generated_config", { project });
  }
  planFlow(project: ProjectManifest) {
    return invoke<FlowGraph>("plan_flow", { project });
  }
  runFlow(project: ProjectManifest, targetNodeId?: string) {
    return invoke<string>("run_flow", { project, targetNodeId });
  }
  cancelRun(runId: string) {
    return invoke<void>("cancel_run", { runId });
  }
  subscribeEvents(onEvent: EventHandler, onConnection?: ConnectionHandler) {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    async function connect() {
      const stop = await listen<AppEvent>("app-event", ({ payload }) => {
        if (!disposed) onEvent(payload);
      });
      if (disposed) return stop();
      unlisten = stop;
      await invoke("subscribe_events");
      if (!disposed) onConnection?.(true);
    }
    connect().catch((error) => {
      if (!disposed) onEvent({ event: "error", message: String(error) });
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }
  describeLayout(documentId: string) {
    return invoke<LayoutInfo>("describe_layout", { documentId });
  }
  async renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray> {
    const buf = await invoke<ArrayBuffer>("render_layout_frame", { req });
    return new Uint8ClampedArray(buf);
  }
}

class HttpTransport implements OpenHighwayClient {
  mode = "http" as const;

  constructor(private readonly baseUrl = "") {}

  private async getJson<T>(path: string): Promise<T> {
    const res = await fetch(`${this.baseUrl}${path}`);
    if (!res.ok) {
      const body = await res.json().catch(() => null);
      throw new Error(body?.error ?? `HTTP ${res.status} on ${path}`);
    }
    return res.json() as Promise<T>;
  }

  private async postJson<T>(path: string, body: unknown): Promise<T> {
    const res = await fetch(`${this.baseUrl}${path}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    if (!res.ok) {
      const body = await res.json().catch(() => null);
      throw new Error(body?.error ?? `HTTP ${res.status} on ${path}`);
    }
    return res.json() as Promise<T>;
  }

  probeHardware() {
    return this.getJson<HardwareProfile>("/api/hw");
  }
  listBackends() {
    return this.getJson<BackendInfo[]>("/api/backends");
  }
  getConfigSchema(backendId: string) {
    return this.getJson<ConfigSchema>(`/api/schema/${encodeURIComponent(backendId)}`);
  }
  previewConfig(project: ProjectManifest) {
    return this.postJson<GeneratedConfigBundle>("/api/config/preview", project);
  }
  planFlow(project: ProjectManifest) {
    return this.postJson<FlowGraph>("/api/flow/plan", project);
  }
  async runFlow(project: ProjectManifest, targetNodeId?: string) {
    const { run_id } = await this.postJson<{ run_id: string }>("/api/flow/run", {
      project,
      target_node_id: targetNodeId,
    });
    return run_id;
  }
  async cancelRun(runId: string) {
    await this.postJson("/api/flow/cancel", { run_id: runId });
  }
  subscribeEvents(onEvent: EventHandler, onConnection?: ConnectionHandler) {
    const url = new URL(this.baseUrl + "/api/events", window.location.href);
    url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    let socket: WebSocket;
    let retry: number | undefined;
    let delay = 500;
    function connect() {
      socket = new WebSocket(url);
      socket.onopen = () => {
        delay = 500;
        onConnection?.(true);
      };
      socket.onmessage = ({ data }) => {
        let event: AppEvent;
        try {
          event = JSON.parse(data);
        } catch {
          onEvent({ event: "error", message: "Invalid event JSON" });
          return;
        }
        onEvent(event);
      };
      socket.onclose = () => {
        onConnection?.(false);
        retry = window.setTimeout(connect, delay);
        delay = Math.min(delay * 2, 10000);
      };
    }
    connect();
    return () => {
      window.clearTimeout(retry);
      socket.onopen = socket.onmessage = socket.onclose = null;
      socket.close();
    };
  }
  describeLayout(documentId: string) {
    return this.getJson<LayoutInfo>(`/api/viz/document?id=${encodeURIComponent(documentId)}`);
  }
  async renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray> {
    const res = await fetch(`${this.baseUrl}/api/viz/frame`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(req),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status} on /api/viz/frame`);
    return new Uint8ClampedArray(await res.arrayBuffer());
  }
}

/**
 * Standalone MockTransport so GPT can develop & iterate on the entire UI
 * without needing Docker, ORFS, or a running Rust backend.
 */
class MockTransport implements OpenHighwayClient {
  mode = "mock" as const;

  async probeHardware(): Promise<HardwareProfile> {
    return {
      device_class: "integrated_gpu",
      adapter_name: "Mock Integrated GPU (Unified Memory)",
      graphics_backend: "mock-canvas",
      unified_memory: true,
      cpu_logical_cores: 12,
      system_memory_mib: 32768,
      recommended_tile_cache_mib: 1024,
    };
  }

  async listBackends(): Promise<BackendInfo[]> {
    return [
      {
        id: "orfs",
        display_name: "OpenROAD-flow-scripts (ORFS)",
        description: "Yosys + OpenROAD/OpenSTA + KLayout unified digital RTL-to-GDSII flow.",
        supported_domains: ["digital", "mixed_signal"],
        supported_pdks: ["sky130hd", "asap7", "nangate45", "ihp-sg13g2", "gf180"],
      },
      {
        id: "librelane",
        display_name: "LibreLane (FOSSi Foundation)",
        description: "Turnkey tapeout flow with Magic/Netgen/KLayout signoff.",
        supported_domains: ["digital", "mixed_signal"],
        supported_pdks: ["sky130A", "gf180mcuD", "ihp-sg13g2"],
      },
      {
        id: "spice",
        display_name: "Analog SPICE Cockpit (ngspice)",
        description: "Headless ngspice simulation with parallel PVT corner sweeps.",
        supported_domains: ["analog", "mixed_signal"],
        supported_pdks: ["sky130A", "ihp-sg13g2", "gf180mcuD"],
      },
    ];
  }

  async getConfigSchema(backendId: string): Promise<ConfigSchema> {
    const field = (
      key: string,
      label: string,
      default_value: unknown,
      field_type: ConfigField["field_type"],
      unit?: string,
    ): ConfigField => ({
      key,
      label,
      default_value,
      field_type,
      unit,
      required: true,
      description: label,
      advanced: false,
    });
    if (backendId === "spice")
      return {
        backend_id: backendId,
        version: "1.0",
        sections: [
          {
            id: "pvt",
            title: "PVT Corner Matrix",
            fields: [
              field(
                "vdd_v",
                "Nominal Supply (VDD)",
                1.8,
                { type: "float", min: 0.5, max: 5, step: 0.1 },
                "V",
              ),
              field("corners", "Corners", "tt_25c,ss_125c,ff_m40c", { type: "string" }),
            ],
          },
        ],
      };
    const orfs = backendId === "orfs";
    const schema: ConfigSchema = {
      backend_id: backendId,
      version: "1.0",
      sections: [
        {
          id: "timing",
          title: "Clock & Timing",
          fields: [
            field(orfs ? "clock_port" : "CLOCK_PORT", "Clock Port", "clk", { type: "string" }),
            field(
              orfs ? "clock_period_ns" : "CLOCK_PERIOD",
              "Clock Period",
              10,
              { type: "float", min: 0.5, max: 1000, step: 0.5 },
              "ns",
            ),
          ],
        },
      ],
    };
    if (orfs)
      schema.sections.push({
        id: "floorplan",
        title: "Floorplan & Density",
        fields: [
          field("core_utilization", "Core Utilization", 40, { type: "integer", min: 5, max: 95 }, "%"),
          field("place_density", "Placement Density", 0.6, {
            type: "float",
            min: 0.1,
            max: 0.95,
            step: 0.05,
          }),
          {
            ...field("abc_area", "Synthesis Goal", "delay", {
              type: "enum",
              options: [
                { value: "delay", label: "Speed (Delay)" },
                { value: "area", label: "Compact (Area)" },
              ],
            }),
            advanced: true,
          },
        ],
      });
    return schema;
  }

  async previewConfig(project: ProjectManifest): Promise<GeneratedConfigBundle> {
    const { top_module, source_files, backend_id } = project;
    const schema = await this.getConfigSchema(backend_id);
    const defaults = Object.fromEntries(
      schema.sections.flatMap((s) => s.fields.map((f) => [f.key, f.default_value])),
    );
    const config = { ...defaults, ...project.config };
    if (backend_id === "spice")
      return {
        files: {
          "tb_top.spice": `* Mock SPICE deck\n.title ${top_module}\n.param VDD=${config.vdd_v}\n.end`,
        },
      };
    if (backend_id === "librelane")
      return {
        files: {
          "config.json": JSON.stringify(
            { DESIGN_NAME: top_module, VERILOG_FILES: source_files, ...config },
            null,
            2,
          ),
        },
      };
    return {
      files: {
        "config.mk": `# Mock ORFS config
export DESIGN_NAME = ${top_module}
export PLATFORM = ${project.pdk}
export VERILOG_FILES = ${source_files.join(" ")}
export CORE_UTILIZATION = ${config.core_utilization}
export PLACE_DENSITY = ${config.place_density}`,
        "constraint.sdc": `create_clock -name core_clock -period ${config.clock_period_ns ?? 10} [get_ports ${config.clock_port ?? "clk"}]\n`,
      },
    };
  }

  async planFlow(project: ProjectManifest): Promise<FlowGraph> {
    const analog = project.backend_id === "spice";
    const corners = String(project.config.corners ?? "tt_25c,ss_125c,ff_m40c")
      .split(",")
      .map((c) => c.trim())
      .filter(Boolean);
    type Stage = [string, string, string, string[]];
    const stages: Stage[] = analog
      ? [
          ["netlist", "SPICE Netlist", "Preparation", []],
          ...corners.map((c): Stage => ["sim_" + c, "ngspice (" + c + ")", "PVT Corners", ["netlist"]]),
          ["summarize", "Spec & Corner Summary", "Signoff", corners.map((c) => "sim_" + c)],
        ]
      : project.backend_id === "librelane"
        ? [["classic_flow", "LibreLane Classic Flow", "LibreLane", []]]
        : [
            ["synth", "Synthesis (Yosys)", "Synthesis", []],
            ["floorplan", "Floorplan & PDN", "Physical Design", ["synth"]],
            ["place", "Placement", "Physical Design", ["floorplan"]],
            ["cts", "Clock Tree Synthesis", "Physical Design", ["place"]],
            ["route", "Global & Detailed Route", "Physical Design", ["cts"]],
            ["finish", "Signoff STA & GDSII", "Signoff & GDSII", ["route"]],
          ];

    return {
      id: `mock-${project.id}`,
      backend_id: project.backend_id,
      nodes: stages.map(([id, label, group, deps]) => ({
        id,
        label,
        kind: id,
        domain: project.domain,
        group,
        depends_on: [...deps],
        inputs: [],
        outputs: [],
        backend_params: {},
        status: "pending",
        produced_artifacts: [],
      })),
    };
  }

  private listeners = new Set<EventHandler>();
  private simulation?: ReturnType<typeof simulate>;

  subscribeEvents(onEvent: EventHandler, onConnection?: ConnectionHandler) {
    this.listeners.add(onEvent);
    onConnection?.(true);
    return () => {
      this.listeners.delete(onEvent);
    };
  }
  async runFlow(project: ProjectManifest, targetNodeId?: string) {
    const graph = await this.planFlow(project);
    if (this.simulation) throw new Error("Simulation already running");
    this.simulation = simulate(project, graph, targetNodeId, (event) => {
      if (event.event === "run_finished") this.simulation = undefined;
      this.listeners.forEach((listener) => listener(event));
    });
    return this.simulation.runId;
  }
  async cancelRun(runId: string) {
    if (this.simulation?.runId === runId) this.simulation.cancel();
  }

  async describeLayout(documentId: string): Promise<LayoutInfo> {
    if (documentId !== "demo_soc") throw new Error("Mock mode only supports demo_soc");
    return {
      document_id: documentId,
      top_cell: "picorv32_demo",
      bounds_um: [0, 0, 200, 200],
      layers: [
        { gds_layer: 235, gds_datatype: 4, color_hex: "#A0AAB9" },
        { gds_layer: 68, gds_datatype: 20, color_hex: "#4895EF" },
        { gds_layer: 69, gds_datatype: 20, color_hex: "#E6618E" },
        { gds_layer: 70, gds_datatype: 20, color_hex: "#52D69E" },
      ],
      overlay_markers: 0,
    };
  }

  async renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray> {
    const {
      width_px: w,
      height_px: h,
      world_bounds_um: [x0, y0, x1, y1],
    } = req;
    const buf = new Uint8ClampedArray(w * h * 4);
    const enabled = (id: number, type: number) =>
      !req.visible_layers.length || req.visible_layers.some(([l, d]) => l === id && d === type);
    const cells = enabled(68, 20),
      vertical = enabled(69, 20),
      horizontal = enabled(70, 20),
      die = enabled(235, 4);
    const colors = [
      [11, 16, 32, 255],
      [52, 61, 82, 255],
      [61, 132, 215, 255],
      [201, 87, 163, 255],
      [70, 190, 154, 255],
    ];
    for (let y = 0; y < h; y++) {
      const v = y1 - (y * (y1 - y0)) / h;
      for (let x = 0; x < w; x++) {
        const u = x0 + (x * (x1 - x0)) / w;
        let color = 0;
        if (u >= 0 && v >= 0 && u <= 200 && v <= 200) {
          if (die) color = 1;
          if (
            cells &&
            u > 10 &&
            u < 190 &&
            v > 10 &&
            v < 190 &&
            (v < 110 ? u % 7 < 5 && v % 6 < 4 : v > 120 && Math.abs(u - 100) > 15)
          )
            color = 2;
          if (vertical && u % 10 < 1.2) color = 3;
          if (horizontal && v % 13 < 1.6) color = 4;
        }
        buf.set(colors[color], (y * w + x) * 4);
      }
    }
    return buf;
  }
}

export async function createClient(): Promise<OpenHighwayClient> {
  if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) {
    return new TauriTransport();
  }
  const http = new HttpTransport();
  try {
    await http.probeHardware();
    return http;
  } catch {
    return new MockTransport();
  }
}
