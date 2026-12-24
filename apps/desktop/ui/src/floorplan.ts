import type {
  FloorplanIssue, FloorplanPlan, IoPinGroup, MacroInstancePlacement, MacroLefInfo, ProjectManifest,
} from "./contracts/protocol";

export type Rect = [number, number, number, number];
export const edges = ["north", "south", "east", "west"] as const;
export const orientations = ["N", "E", "S", "W", "FN", "FE", "FS", "FW"];

// DEF transforms in a Y-up coordinate system, translated back to the lower-left anchor.
export function transform({ width_um: w, height_um: h }: MacroLefInfo, orientation: string) {
  const matrices: Record<string, number[]> = {
    N: [1, 0, 0, 1, 0, 0], E: [0, -1, 1, 0, 0, w],
    S: [-1, 0, 0, -1, w, h], W: [0, 1, -1, 0, h, 0],
    FN: [-1, 0, 0, 1, w, 0], FE: [0, -1, -1, 0, h, w],
    FS: [1, 0, 0, -1, 0, h], FW: [0, 1, 1, 0, 0, 0],
  };
  const matrix = orientations.includes(orientation) ? matrices[orientation] : matrices.N;
  return { matrix, width: matrix[0] ? w : h, height: matrix[0] ? h : w };
}

export function orient(orientation: string, key: "r" | "h" | "v") {
  const index = orientations.indexOf(orientation);
  if (index < 0) return "N";
  // Reflect in screen axes, including when the input is already reflected.
  const quarter = index % 4;
  if (key === "r") return orientations[index - quarter + (quarter + 1) % 4];
  return orientations[(index < 4 ? 4 : 0) + ((key === "h" ? 4 : 6) - quarter) % 4];
}

export function snap(value: number, grid: number) {
  return grid > 0 ? +(Math.round(value / grid) * grid).toPrecision(12) : value;
}

export function dragged(p: MacroInstancePlacement, dx: number, dy: number, grid: number) {
  return p.locked ? p : { ...p, x_um: snap(p.x_um + dx, grid), y_um: snap(p.y_um + dy, grid) };
}

export function reorder(group: IoPinGroup, index: number, offset: number) {
  const patterns = [...group.patterns];
  const next = index + offset;
  if (next < 0 || next >= patterns.length) return group;
  [patterns[index], patterns[next]] = [patterns[next], patterns[index]];
  return { ...group, patterns };
}

export function parseRect(value: unknown): Rect | undefined {
  const coords = String(value ?? "").trim().split(/[\s,]+/).map(Number);
  if (coords.length === 4 && coords.every(Number.isFinite) && coords[2] > coords[0] && coords[3] > coords[1])
    return coords as Rect;
}

export function editorPlan({ floorplan, config, backend_id }: ProjectManifest): FloorplanPlan & {
  die_area_um: Rect; core_area_um: Rect; snap_grid_um: number;
} {
  const libre = backend_id === "librelane";
  const grid = floorplan?.snap_grid_um;
  const die: Rect = parseRect(floorplan?.die_area_um) ?? parseRect(config[libre ? "DIE_AREA" : "die_area"]) ?? [0, 0, 1000, 1000];
  const [x, y, right, top] = die;
  const margin = Math.min(right - x, top - y) * 0.05;
  const core: Rect = parseRect(floorplan?.core_area_um) ?? parseRect(config[libre ? "CORE_AREA" : "core_area"])
    ?? [x + margin, y + margin, right - margin, top - margin];
  return {
    die_area_um: die, core_area_um: core,
    snap_grid_um: grid && grid > 0 ? grid : 1,
    macro_placements: floorplan?.macro_placements ?? [], io_pin_groups: floorplan?.io_pin_groups ?? [],
  };
}

// Editing pins or grid pitch alone should leave automatic die sizing in effect.
export function patchPlan(project: ProjectManifest, changes: Partial<FloorplanPlan>): FloorplanPlan {
  const current = project.floorplan ?? { macro_placements: [], io_pin_groups: [] };
  const placing = changes.macro_placements?.length && !current.macro_placements.length;
  return { ...(placing ? editorPlan(project) : current), ...changes };
}

export function keepout(p: MacroInstancePlacement, width: number, height: number): Rect {
  const [l, b, r, t] = p.halo_um ?? [0, 0, 0, 0];
  return [p.x_um - l, p.y_um - b, p.x_um + width + r, p.y_um + height + t];
}

// Local feedback during a drag. The server also checks paths and project-specific rules.
export function geometry(plan: FloorplanPlan, library: Map<string, MacroLefInfo>) {
  const issues: FloorplanIssue[] = [];
  const boxes: { name: string; rect: Rect }[] = [];
  let area = 0;
  for (const p of plan.macro_placements) {
    const name = p.instance_name;
    const info = library.get(p.macro_name);
    if (!info) continue;
    const { width, height } = transform(info, p.orientation);
    area += width * height;
    const rect = keepout(p, width, height);
    const [l, b, r, t] = rect;
    if ([plan.core_area_um, plan.die_area_um].some(a => a && (l < a[0] || b < a[1] || r > a[2] || t > a[3])))
      issues.push({ severity: "error", code: "macro_out_of_bounds", instance_name: name, message: name + " exceeds bounds." });
    for (const other of boxes) {
      const [x, y, right, top] = other.rect;
      if (l < right && r > x && b < top && t > y) {
        const message = name + " overlaps " + other.name + " including keepouts.";
        for (const instance_name of [name, other.name])
          issues.push({ severity: "error", code: "macro_overlap", instance_name, message });
      }
    }
    boxes.push({ name, rect });
  }
  return { issues, area };
}
