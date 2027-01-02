import type { FloorplanIssue, PadringGenerateRequest, PadringGenerateResponse } from "../contracts/protocol";
import { edges } from "../floorplan";
import { onEdge } from "../padringModel";
import { workspacePath, type WorkspaceClient } from "./workspace";

export async function mockPadring(client: WorkspaceClient, req: PadringGenerateRequest): Promise<PadringGenerateResponse> {
  const plan = req.padring ?? req.project.floorplan?.padring;
  if (!plan) throw new Error("Missing padring plan.");
  const { die_width_um: w, die_height_um: h, pad_ring_margin_um: m, pads = [] } = plan;
  const { pdk, top_module: top } = req.project;
  const pitch = plan.pad_pitch_um ?? 80;
  const issues: FloorplanIssue[] = [];
  if (!(m > 0 && w > m * 2 && h > m * 2 && pitch > 0))
    issues.push({ severity: "error", code: "invalid_padring_geometry", message: "Check die, pitch and margin." });
  const names = new Set<string>(), signals = new Set<string>();
  const lib = pdk.startsWith("sky130") ? "sky130_fd_io__" : pdk.startsWith("gf180") ? "gf180mcu_fd_io__" :
    pdk.startsWith("ihp") ? "sg13g2_IOPad" : "PAD_";
  const wrapper = ["module " + top + "_chip;", "  " + top + " u_core ();"];
  const tcl = ["make_io_sites -offset " + m, "place_corners " + (plan.corner_cell || lib + "corner")];
  const map = edges.flatMap(edge => {
    const row = onEdge(pads, edge);
    const horizontal = edge === "north" || edge === "south";
    const length = horizontal ? w : h;
    if (row.length * pitch > length)
      issues.push({ severity: "error", code: "padring_edge_overflow", message: edge + " exceeds the die length." });
    return row.map((pad, i) => {
      const { instance_name, signal_name } = pad;
      if (!instance_name.trim() || names.has(instance_name))
        issues.push({ severity: "error", code: "duplicate_pad_instance", instance_name, message: "Use unique, non-empty instance names." });
      if (signal_name && signals.has(signal_name))
        issues.push({ severity: "error", code: "duplicate_pad_signal", instance_name, message: "Duplicate signal " + signal_name });
      names.add(instance_name);
      if (signal_name) signals.add(signal_name);
      const cell_name = pad.cell_name || lib + pad.role;
      const pos = length / 2 + (i - (row.length - 1) / 2) * pitch;
      wrapper.push("  " + cell_name + " " + instance_name + " (" + (signal_name ? ".PAD(" + signal_name + ")" : "") + ");");
      tcl.push("place_pad -row IO_" + edge.toUpperCase() + " -location " + pos + " " + instance_name);
      return { ...pad, cell_name, bondpad: pad.bondpad !== false,
        x_um: horizontal ? pos : edge === "east" ? w - m / 2 : m / 2,
        y_um: horizontal ? edge === "north" ? h - m / 2 : m / 2 : pos };
    });
  });
  for (const role of ["vdd_core", "vss_core", "vdd_io", "vss_io"]) {
    if (!pads.some(p => p.role === role)) issues.push({ severity: "warning", code: "missing_power_pad", message: "Missing " + role });
  }
  const dir = workspacePath(req.output_dir || "padring") + "/";
  const wrapper_verilog_path = workspacePath(dir + top + "_chip.v"), padring_tcl_path = dir + "padring.tcl", pin_map_path = dir + "padring_pin_map.json";
  const files = {
    [wrapper_verilog_path]: [...wrapper, "endmodule"].join("\n"),
    [padring_tcl_path]: [...tcl, "place_io_fill", "connect_by_abutment"].join("\n"),
    [pin_map_path]: JSON.stringify(map, null, 2),
  };
  const valid = !issues.some(i => i.severity === "error");
  if (req.write_files !== false && valid) {
    for (const [path, content] of Object.entries(files)) await client.writeWorkspaceFile(path, content, true);
  }
  return { valid, issues, wrapper_verilog_path, padring_tcl_path, pin_map_path, files,
    pad_count: pads.length, core_bounds_um: [m, m, w - m, h - m] };
}
