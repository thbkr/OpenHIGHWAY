import { mockCanvas, mockPick, mockPillars, mockStack } from "./mockLayout3d";
import { resumeStages } from "../flowResume";
import { MockPhysical } from "./mockPhysical";
import { mockDeck, opReport, probes, schematic } from "./mockAnalog";
import { MockMonteCarlo } from "./mockMonteCarlo";
import { overlay } from "./mockWaveforms";
import { topModuleError } from "../hdl";
import { proControls } from "./mockProConfig";
import { mockDigitalConfig } from "./mockDigitalConfig";
import { MockLab } from "./mockLab";
import { inspectPoint } from "./mockSignoff";
import { simulate } from "./simulate";
import type { OpenHighwayClient } from "./client";
import type {
  AnalogVerifyRequest, AnalogPexRequest, AnalogPexResult, PackageAnalogMacroRequest, FlowResumeOptions, PackageDigitalMacroRequest,
  AnalogOpReportRequest, MonteCarloRequest, SchematicPreviewRequest, WaveformOverlayRequest,
  BackendInfo, ConfigField, ConfigSchema, FlowGraph, GeneratedConfigBundle,
  Pick3dRequest, ViaPillarRequest, Viewport3dRequest, HardwareProfile, LayoutInspectRequest, LayoutInfo, ProjectManifest, ViewportRequest,
} from "../contracts/protocol";

export { projects, runs } from "../demo";
export { sampleSession } from "./simulate";

/**
 * Standalone MockTransport so GPT can develop & iterate on the entire UI
 * without needing Docker, ORFS, or a running Rust backend.
 */
export class MockTransport extends MockLab implements OpenHighwayClient {
  mode = "mock" as const;
  async getStartupWarning() { return null; }

  private physical = new MockPhysical(this, event => this.listeners.forEach(f => f(event)));
  runAnalogVerify(req: AnalogVerifyRequest) { return this.physical.verify(req); }
  async cancelAnalogVerify(projectId: string) { return this.physical.cancel(projectId, "verify"); }
  async getAnalogVerify(projectId: string) { return this.physical.latestVerify(projectId); }
  async getAnalogPex(projectId: string) {
    const pex = await this.savedResult<AnalogPexResult>(projectId, "analog_pex");
    if (pex?.pex_netlist_path && !await this.readWorkspaceFile(pex.pex_netlist_path).catch(() => null))
      pex.pex_netlist_path = "";
    return pex;
  }
  async extractAnalogPex(req: AnalogPexRequest) {
    const [now, result] = await Promise.all([this.fingerprintProject(req), this.physical.extract(req)]);
    return this.saveResult(req.project.id, "analog_pex", {
      ...result, sources_fingerprint: now.analog_verify_fingerprint ?? now.sources_fingerprint,
    });
  }
  async cancelAnalogPex(projectId: string) { return this.physical.cancel(projectId, "pex"); }
  packageDigitalMacro(req: PackageDigitalMacroRequest) { return this.physical.packageDigitalMacro(req); }
  packageAnalogMacro(req: PackageAnalogMacroRequest) { return this.physical.packageMacro(req); }

  private mc = new MockMonteCarlo(run => this.listeners.forEach(f => f({ event: "monte_carlo_updated", run })));
  private previews = new Map<string, string>();
  async getAnalogOpReport(req: AnalogOpReportRequest) { return opReport(req); }
  async queryWaveformOverlay(req: WaveformOverlayRequest) { return overlay(req); }
  async startMonteCarlo(req: MonteCarloRequest) { return this.mc.start(req); }
  async cancelMonteCarlo(mcId: string) { return this.mc.cancel(mcId); }
  async listMonteCarloRuns(projectId: string) { return this.mc.list(projectId); }
  async renderSchematicPreview({ project, schematic_path, force_refresh }: SchematicPreviewRequest) {
    if (!/\.sch$/i.test(schematic_path)) throw new Error("Expected an Xschem .sch file.");
    const { content } = await this.readWorkspaceFile(schematic_path);
    const key = JSON.stringify([project.id, project.pdk, schematic_path]);
    const cache_hit = !force_refresh && this.previews.get(key) === content;
    this.previews.set(key, content);
    return { schematic_path, cache_hit, duration_ms: cache_hit ? 1 : 123, svg: schematic, probes };
  }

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
              { ...field("specs", "Specifications", undefined, { type: "string" }), required: false,
                description: "Comma-separated limits, e.g. dc_gain_db >= 60, phase_margin_deg >= 55" },
            ],
          },
        ],
      };
    const orfs = backendId === "orfs";
    const frontends = orfs ? ["auto", "default", "slang"] : ["auto", "true", "false"];
    const schema: ConfigSchema = {
      backend_id: backendId,
      version: "1.0",
      sections: [
        {
          id: "hdl",
          title: "SystemVerilog",
          description: "Auto selects slang for .sv and .svh sources.",
          fields: [field(orfs ? "hdl_frontend" : "USE_SLANG", orfs ? "HDL Frontend" : "Use slang", "auto", {
            type: "enum", options: frontends.map(value => ({ value, label: value })),
          })],
        },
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
    if (!orfs)
      schema.sections.push({
        id: "floorplan", title: "Floorplan",
        fields: [field("FP_CORE_UTIL", "Core Utilization", 40, { type: "integer", min: 5, max: 95 }, "%")],
      });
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
    schema.sections.push({
      id: "areas",
      title: "Explicit floorplan",
      description: "Optional x0 y0 x1 y1 in µm. Die area overrides core utilization.",
      fields: [
        { ...field(orfs ? "die_area" : "DIE_AREA", "Die Area", "", { type: "string" }, "µm"), required: false },
        { ...field(orfs ? "core_area" : "CORE_AREA", "Core Area", "", { type: "string" }, "µm"), required: false },
      ],
    });
    schema.sections.push(proControls(orfs));
    if (orfs) schema.sections.push({
      id: "tools", title: "Tool Setup",
      fields: [{ ...field("flow_home", "ORFS Location", "", { type: "string" }), required: false, advanced: true }],
    });
    return schema;
  }

  async previewConfig(project: ProjectManifest): Promise<GeneratedConfigBundle> {
    const { top_module, backend_id } = project;
    const error = topModuleError(top_module, project);
    if (error) throw new Error(error);
    const schema = await this.getConfigSchema(backend_id);
    const defaults = Object.fromEntries(
      schema.sections.flatMap((s) => s.fields.map((f) => [f.key, f.default_value])),
    );
    const config = { ...defaults, ...project.config };
    if (backend_id === "spice" && project.analog_setup?.sim_view === "post_layout_pex") {
      const path = project.analog_setup.pex_netlist_path;
      if (!path) throw new Error("Select a PEX netlist before running post-layout simulations.");
      await this.readWorkspaceFile(path);
    }
    if (backend_id === "spice")
      return {
        files: {
          "tb_top.spice": mockDeck(project, config.vdd_v),
        },
      };
    return mockDigitalConfig(project, config);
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
        ? [
            ["synth", "Synthesis", "Frontend", []],
            ["floorplan", "Floorplan", "Physical", ["synth"]],
            ["place", "Placement", "Physical", ["floorplan"]],
            ["cts", "Clock Tree Synthesis", "Physical", ["place"]],
            ["route", "Routing", "Physical", ["cts"]],
            ["signoff", "Signoff (DRC / LVS / GDSII)", "Signoff", ["route"]],
          ]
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

  private simulation?: ReturnType<typeof simulate>;

  subscribeEvents: OpenHighwayClient["subscribeEvents"] = (onEvent, onConnection) => {
    this.listeners.add(onEvent);
    const detach = () => { this.listeners.delete(onEvent); };
    if (typeof window !== "undefined") window.addEventListener?.("pagehide", detach);
    this.replaySweeps(onEvent);
    onConnection?.(true);
    return () => {
      detach();
      if (typeof window !== "undefined") window.removeEventListener?.("pagehide", detach);
    };
  };
  async runFlow(project: ProjectManifest, targetNodeId?: string, resume?: FlowResumeOptions) {
    const graph = await this.planFlow(project);
    let start: string | undefined;
    if (resume?.from_node_id) {
      const stage = resumeStages(graph.nodes, await this.listCheckpoints(project.id))
        .find(stage => stage.from === resume.from_node_id);
      if (!stage?.predecessor) throw new Error("Missing predecessor checkpoint for " + resume.from_node_id);
      start = stage.node.id;
    }
    if (resume?.eco_sdc_path) await this.readWorkspaceFile(resume.eco_sdc_path);
    const { sources_fingerprint } = await this.fingerprintProject({ project });
    if (this.simulation) throw new Error("Simulation already running");
    this.simulation = simulate(project, graph, targetNodeId, (event) => {
      if (event.event === "log_batch") this.appendLogs(project.id, event.run_id, event.lines);
      if (event.event === "run_finished") {
        this.simulation = undefined;
        event.record.sources_fingerprint = sources_fingerprint;
        this.recordRun(event.record, start);
      }
      this.listeners.forEach((listener) => listener(event));
    }, start, resume);
    return this.simulation.runId;
  }
  async cancelRun(runId: string) {
    if (this.simulation?.runId === runId) this.simulation.cancel();
  }

  async cleanProjectWork(projectId: string, keepHistory = true) {
    if (this.simulation?.projectId === projectId) throw new Error("Wait for the active flow to finish before cleaning.");
    return this.cleanLabWork(projectId, keepHistory);
  }

  async inspectLayoutPoint(req: LayoutInspectRequest) {
    await this.describeLayout(req.document_id);
    return inspectPoint(req);
  }

  async getLayoutStack(documentId: string) {
    await this.describeLayout(documentId);
    return mockStack(documentId);
  }
  async renderLayout3dFrame(req: Viewport3dRequest) {
    return mockCanvas(req).getContext("2d")!.getImageData(0, 0, req.width_px, req.height_px).data;
  }
  async pickLayout3d(req: Pick3dRequest) { return mockPick(req); }
  async analyzeViaPillars(req: ViaPillarRequest) { return mockPillars(req); }
  async exportLayout3dPng(req: Viewport3dRequest, suggestedName: string) {
    const png = await new Promise<Blob | null>(resolve => mockCanvas(req).toBlob(resolve, "image/png"));
    if (!png) throw new Error("PNG encoding failed");
    return { saved: true, bytes: png.size, path: suggestedName };
  }

  async describeLayout(documentId: string): Promise<LayoutInfo> {
    if (documentId !== "demo_soc") await this.readWorkspaceFile(documentId);
    return {
      document_id: documentId,
      format: /\.oas(is)?$/i.test(documentId) ? "oasis" : /\.def$/i.test(documentId) ? "def" : /\.mag$/i.test(documentId) ? "mag" : "gds",
      cell_count: 42, instance_count: 12840,
      top_cell: documentId === "demo_soc" ? "picorv32_demo" : documentId.split("/").pop()!,
      bounds_um: [0, 0, 200, 200],
      layers: [
        { name: "prBoundary", category: "boundary", gds_layer: 235, gds_datatype: 4, color_hex: "#A0AAB9" },
        { name: "diff", category: "device", gds_layer: 65, gds_datatype: 20, color_hex: "#7F76CB" },
        { name: "met1", category: "routing", gds_layer: 68, gds_datatype: 20, color_hex: "#4895EF" },
        { name: "met2", category: "routing", gds_layer: 69, gds_datatype: 20, color_hex: "#E6618E" },
        { name: "met3", category: "routing", gds_layer: 70, gds_datatype: 20, color_hex: "#52D69E" },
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
    const cells = enabled(65, 20),
      local = enabled(68, 20),
      vertical = enabled(69, 20),
      horizontal = enabled(70, 20),
      die = enabled(235, 4);
    const colors = [
      [11, 16, 32, 255],
      [52, 61, 82, 255],
      [61, 132, 215, 255],
      [201, 87, 163, 255],
      [70, 190, 154, 255],
      [127, 118, 203, 255],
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
            color = 5;
          if (local && u % 7 < 5 && v % 6 < 1.5) color = 2;
          if (vertical && u % 10 < 1.2) color = 3;
          if (horizontal && v % 13 < 1.6) color = 4;
        }
        buf.set(colors[color], (y * w + x) * 4);
      }
    }
    return buf;
  }
}
