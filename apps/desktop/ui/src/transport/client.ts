import type {
  BackendInfo,
  ConfigSchema,
  FlowGraph,
  GeneratedConfigBundle,
  HardwareProfile,
  ProjectManifest,
  ViewportRequest,
} from "../contracts/protocol";

export interface OpenHighwayClient {
  mode: "tauri" | "http" | "mock";
  probeHardware(): Promise<HardwareProfile>;
  listBackends(): Promise<BackendInfo[]>;
  getConfigSchema(backendId: string): Promise<ConfigSchema>;
  previewConfig(project: ProjectManifest): Promise<GeneratedConfigBundle>;
  planFlow(project: ProjectManifest): Promise<FlowGraph>;
  renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray>;
}

declare global {
  interface Window {
    __TAURI_INTERNALS__?: {
      invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
    };
  }
}

class TauriTransport implements OpenHighwayClient {
  mode = "tauri" as const;

  private invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
    if (!window.__TAURI_INTERNALS__) {
      throw new Error("Tauri IPC not available");
    }
    return window.__TAURI_INTERNALS__.invoke<T>(cmd, args);
  }

  probeHardware() {
    return this.invoke<HardwareProfile>("probe_hw");
  }
  listBackends() {
    return this.invoke<BackendInfo[]>("list_backends");
  }
  getConfigSchema(backendId: string) {
    return this.invoke<ConfigSchema>("get_config_schema", { backendId });
  }
  previewConfig(project: ProjectManifest) {
    return this.invoke<GeneratedConfigBundle>("preview_generated_config", { project });
  }
  planFlow(project: ProjectManifest) {
    return this.invoke<FlowGraph>("plan_flow", { project });
  }
  async renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray> {
    const buf = await this.invoke<ArrayBuffer>("render_layout_frame", { req });
    return new Uint8ClampedArray(buf);
  }
}

class HttpTransport implements OpenHighwayClient {
  mode = "http" as const;

  constructor(private readonly baseUrl = "") {}

  private async getJson<T>(path: string): Promise<T> {
    const res = await fetch(`${this.baseUrl}${path}`);
    if (!res.ok) throw new Error(`HTTP ${res.status} on ${path}`);
    return res.json() as Promise<T>;
  }

  private async postJson<T>(path: string, body: unknown): Promise<T> {
    const res = await fetch(`${this.baseUrl}${path}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    if (!res.ok) throw new Error(`HTTP ${res.status} on ${path}`);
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
        supported_pdks: ["sky130hd", "asap7", "nangate45", "ihp-sg13g2"],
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
        supported_pdks: ["sky130A", "ihp-sg13g2"],
      },
    ];
  }

  async getConfigSchema(backendId: string): Promise<ConfigSchema> {
    return {
      backend_id: backendId,
      version: "1.0",
      sections: [
        {
          id: "timing",
          title: "Clock & Timing",
          description: "Generates constraint.sdc automatically without hand-writing Tcl.",
          fields: [
            {
              key: "clock_port",
              label: "Clock Port",
              description: "Top-level clock signal",
              field_type: { type: "string" },
              required: true,
              default_value: "clk",
              advanced: false,
            },
            {
              key: "clock_period_ns",
              label: "Clock Period",
              description: "Target clock period",
              field_type: { type: "float", min: 0.1, max: 1000, step: 0.5 },
              required: true,
              default_value: 10.0,
              unit: "ns",
              advanced: false,
            },
          ],
        },
      ],
    };
  }

  async previewConfig(project: ProjectManifest): Promise<GeneratedConfigBundle> {
    return {
      files: {
        "config.mk": `# Mock ORFS config\nexport DESIGN_NAME = ${project.top_module}\nexport PLATFORM = ${project.pdk}\n`,
        "constraint.sdc": `create_clock -name core_clock -period ${project.config.clock_period_ns ?? 10} [get_ports ${project.config.clock_port ?? "clk"}]\n`,
      },
    };
  }

  async planFlow(project: ProjectManifest): Promise<FlowGraph> {
    const stages = [
      ["synth", "Synthesis (Yosys)", "Synthesis", []],
      ["floorplan", "Floorplan & PDN", "Physical Design", ["synth"]],
      ["place", "Placement", "Physical Design", ["floorplan"]],
      ["cts", "Clock Tree Synthesis", "Physical Design", ["place"]],
      ["route", "Global & Detailed Route", "Physical Design", ["cts"]],
      ["finish", "Signoff STA & GDSII", "Signoff & GDSII", ["route"]],
    ] as const;

    return {
      id: `mock-${project.id}`,
      backend_id: project.backend_id,
      nodes: stages.map(([id, label, group, deps]) => ({
        id,
        label,
        kind: id,
        domain: "digital",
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

  async renderLayoutFrame(req: ViewportRequest): Promise<Uint8ClampedArray> {
    const buf = new Uint8ClampedArray(req.width_px * req.height_px * 4);
    for (let y = 0; y < req.height_px; y++) {
      for (let x = 0; x < req.width_px; x++) {
        const i = (y * req.width_px + x) * 4;
        const stripe = (x % 24 < 3) || (y % 24 < 3);
        buf[i] = stripe ? 72 : 11;
        buf[i + 1] = stripe ? 149 : 16;
        buf[i + 2] = stripe ? 239 : 32;
        buf[i + 3] = 255;
      }
    }
    return buf;
  }
}

export async function createClient(): Promise<OpenHighwayClient> {
  if (typeof window !== "undefined" && window.__TAURI_INTERNALS__) {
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
