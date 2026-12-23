import { useEffect, useRef, useState } from "react";
import type {
  BackendInfo,
  ConfigSchema,
  FlowGraph,
  GeneratedConfigBundle,
  HardwareProfile,
  ProjectManifest,
} from "./contracts/protocol";
import { createClient, type OpenHighwayClient } from "./transport/client";

type ActiveTab = "config" | "ppa" | "layout";

const DEFAULT_PROJECT: ProjectManifest = {
  id: "demo-picorv32",
  name: "PicoRV32 Demo",
  domain: "digital",
  pdk: "sky130hd",
  backend_id: "orfs",
  top_module: "picorv32",
  source_files: ["rtl/picorv32.v"],
  target: { kind: "local", tool_root: null },
  config: {
    clock_port: "clk",
    clock_period_ns: 10.0,
    core_utilization: 40,
    place_density: 0.6,
  },
  macros: [],
  created_at: new Date().toISOString(),
  updated_at: new Date().toISOString(),
};

/**
 * Minimal architectural starter shell for OpenHIGHWAY.
 * GPT owns this UI layer (`apps/desktop/ui/`): expand into the full Vivado-grade workbench
 * using the strict types in `src/contracts/protocol.ts` and `src/transport/client.ts`.
 */
export function App() {
  const [client, setClient] = useState<OpenHighwayClient | null>(null);
  const [hw, setHw] = useState<HardwareProfile | null>(null);
  const [backends, setBackends] = useState<BackendInfo[]>([]);
  const [project, setProject] = useState<ProjectManifest>(DEFAULT_PROJECT);
  const [schema, setSchema] = useState<ConfigSchema | null>(null);
  const [graph, setGraph] = useState<FlowGraph | null>(null);
  const [preview, setPreview] = useState<GeneratedConfigBundle | null>(null);
  const [tab, setTab] = useState<ActiveTab>("config");
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    void (async () => {
      const c = await createClient();
      setClient(c);
      const [hwProfile, backendList] = await Promise.all([
        c.probeHardware(),
        c.listBackends(),
      ]);
      setHw(hwProfile);
      setBackends(backendList);
    })();
  }, []);

  useEffect(() => {
    if (!client) return;
    void (async () => {
      const [s, g, p] = await Promise.all([
        client.getConfigSchema(project.backend_id),
        client.planFlow(project),
        client.previewConfig(project),
      ]);
      setSchema(s);
      setGraph(g);
      setPreview(p);
    })();
  }, [client, project]);

  useEffect(() => {
    if (tab !== "layout" || !client || !canvasRef.current) return;
    const canvas = canvasRef.current;
    const width = 640;
    const height = 420;
    canvas.width = width;
    canvas.height = height;
    void (async () => {
      const rgba = await client.renderLayoutFrame({
        document_id: "demo_soc",
        width_px: width,
        height_px: height,
        world_bounds_um: [0, 0, 200, 200],
        visible_layers: [],
        show_overlays: true,
      });
      const ctx = canvas.getContext("2d");
      if (ctx) {
        const img = new ImageData(new Uint8ClampedArray(rgba), width, height);
        ctx.putImageData(img, 0, 0);
      }
    })();
  }, [tab, client]);

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100vh", background: "#0b1020", color: "#e2e8f0", fontFamily: "system-ui, sans-serif" }}>
      <header style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "10px 16px", borderBottom: "1px solid #1e293b", background: "#0f172a" }}>
        <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
          <strong>OpenHIGHWAY</strong>
          <span style={{ opacity: 0.7, fontSize: 13 }}>{project.name}</span>
          <select
            value={project.backend_id}
            onChange={(e) => setProject((p) => ({ ...p, backend_id: e.target.value }))}
            style={{ background: "#1e293b", color: "#e2e8f0", border: "1px solid #334155", borderRadius: 4, padding: "4px 8px" }}
          >
            {backends.map((b) => (
              <option key={b.id} value={b.id}>
                {b.display_name}
              </option>
            ))}
          </select>
        </div>
        <div style={{ fontSize: 12, opacity: 0.85 }}>
          Transport: <code>{client?.mode ?? "..."}</code> | HW:{" "}
          <code>{hw ? `${hw.device_class} (${hw.graphics_backend})` : "probing..."}</code>
        </div>
      </header>

      <div style={{ display: "flex", flex: 1, minHeight: 0 }}>
        <aside style={{ width: 260, borderRight: "1px solid #1e293b", padding: 12, overflowY: "auto" }}>
          <div style={{ fontSize: 11, textTransform: "uppercase", letterSpacing: 1, opacity: 0.6, marginBottom: 8 }}>
            Flow Navigator (DAG)
          </div>
          {graph?.nodes.map((node) => (
            <div
              key={node.id}
              style={{ padding: "8px 10px", marginBottom: 6, borderRadius: 6, background: "#111c33", border: "1px solid #1e293b", fontSize: 13 }}
            >
              <div>{node.label}</div>
              <div style={{ fontSize: 11, opacity: 0.6 }}>{node.group} · {node.status}</div>
            </div>
          ))}
        </aside>

        <main style={{ flex: 1, display: "flex", flexDirection: "column", minWidth: 0 }}>
          <div style={{ display: "flex", gap: 8, padding: "8px 16px", borderBottom: "1px solid #1e293b" }}>
            {(["config", "ppa", "layout"] as const).map((t) => (
              <button
                key={t}
                onClick={() => setTab(t)}
                style={{
                  padding: "6px 12px",
                  borderRadius: 6,
                  border: "1px solid #334155",
                  background: tab === t ? "#2563eb" : "#1e293b",
                  color: "#fff",
                  cursor: "pointer",
                }}
              >
                {t === "config" ? "Flow Config" : t === "ppa" ? "PPA & Timing" : "Layout (Binary Frame)"}
              </button>
            ))}
          </div>

          <div style={{ flex: 1, padding: 16, overflowY: "auto" }}>
            {tab === "config" && (
              <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 16 }}>
                <div>
                  <h3 style={{ marginTop: 0 }}>Declarative Schema Form</h3>
                  {schema?.sections.map((sec) => (
                    <section key={sec.id} style={{ marginBottom: 16, padding: 12, background: "#111c33", borderRadius: 8 }}>
                      <h4 style={{ margin: "0 0 8px 0" }}>{sec.title}</h4>
                      {sec.fields.map((f) => (
                        <div key={f.key} style={{ marginBottom: 10 }}>
                          <label style={{ display: "block", fontSize: 12, marginBottom: 4 }}>
                            {f.label} {f.unit ? `(${f.unit})` : ""}
                          </label>
                          <input
                            value={String(project.config[f.key] ?? f.default_value ?? "")}
                            onChange={(e) =>
                              setProject((prev) => ({
                                ...prev,
                                config: { ...prev.config, [f.key]: e.target.value },
                              }))
                            }
                            style={{ width: "100%", boxSizing: "border-box", padding: "6px 8px", background: "#0b1020", color: "#e2e8f0", border: "1px solid #334155", borderRadius: 4 }}
                          />
                        </div>
                      ))}
                    </section>
                  ))}
                </div>
                <div>
                  <h3 style={{ marginTop: 0 }}>Generated Native Files (Git-Friendly)</h3>
                  {preview &&
                    Object.entries(preview.files).map(([name, text]) => (
                      <div key={name} style={{ marginBottom: 12 }}>
                        <div style={{ fontSize: 12, opacity: 0.7, marginBottom: 4 }}>{name}</div>
                        <pre style={{ margin: 0, padding: 12, background: "#020617", borderRadius: 6, overflowX: "auto", fontSize: 12 }}>
                          {text}
                        </pre>
                      </div>
                    ))}
                </div>
              </div>
            )}

            {tab === "ppa" && (
              <div style={{ opacity: 0.8 }}>
                <h3 style={{ marginTop: 0 }}>PPA & Analog Corner Dashboard</h3>
                <p>Ready for GPT UI expansion: connect <code>RunRecord</code> & <code>RunMetrics</code> for run-to-run comparison charts and DRC/Timing jump-to-layout actions.</p>
              </div>
            )}

            {tab === "layout" && (
              <div>
                <h3 style={{ marginTop: 0 }}>Layout Viewport (Rust Binary RGBA Stream)</h3>
                <canvas
                  ref={canvasRef}
                  style={{ border: "1px solid #334155", borderRadius: 6, maxWidth: "100%" }}
                />
              </div>
            )}
          </div>
        </main>
      </div>
    </div>
  );
}
