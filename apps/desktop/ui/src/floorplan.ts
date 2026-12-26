import type {
  FloorplanIssue, FloorplanPlan, IoPinGroup, MacroInstancePlacement, MacroLefInfo, MacroPowerConfig, MacroReference, ProjectManifest, RtlMacroInstance,
} from "./contracts/protocol";

export type Rect = [number, number, number, number];
export const edges = ["north", "south", "east", "west"] as const;
export const orientations = ["N", "E", "S", "W", "FN", "FE", "FS", "FW"];

export function availableInstances(name: string, detected: RtlMacroInstance[], placed: MacroInstancePlacement[], selected?: number) {
  const used = new Set(placed.filter((_, i) => i !== selected).map(p => p.instance_name));
  return detected.filter(m => m.module_name === name && !used.has(m.instance_name)).map(m => m.instance_name);
}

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
  let coords: unknown[];
  if (Array.isArray(value)) coords = value;
  else if (typeof value === "string") {
    const text = value.trim().replace(/^\[(.*)\]$/, "$1").trim();
    coords = text.split(/\s*,\s*|\s+/).map(n => n ? Number(n) : NaN);
  } else return;
  if (coords.length !== 4 || !coords.every(Number.isFinite)) return;
  const [x, y, right, top] = coords as Rect;
  if (right > x && top > y) return [x, y, right, top];
}

export function insetCore([x, y, right, top]: Rect): Rect {
  const margin = Math.min(right - x, top - y) * 0.05;
  return [x + margin, y + margin, right - margin, top - margin].map(n => +n.toPrecision(12)) as Rect;
}

function areaKeys(backend: string) {
  return backend === "librelane" ? ["DIE_AREA", "CORE_AREA"] : ["die_area", "core_area"];
}

export const isDieArea = (project: ProjectManifest, key: string) => key === areaKeys(project.backend_id)[0];

/** Show inherited die and core bounds without writing an override into the project. */
export function configValue(project: ProjectManifest, key: string) {
  const value = project.config[key];
  const index = areaKeys(project.backend_id).indexOf(key);
  if (index < 0 || String(value ?? "").trim()) return value;
  const { die, core } = flowBounds(project);
  return (index ? core : die)?.join(" ") ?? value;
}

export function projectBounds({ floorplan, config, backend_id }: ProjectManifest) {
  const [dieKey, coreKey] = areaKeys(backend_id);
  return {
    die: parseRect(floorplan?.die_area_um) ?? parseRect(config[dieKey]),
    core: parseRect(floorplan?.core_area_um) ?? parseRect(config[coreKey]),
  };
}

/** The bounds that a run uses. The backend drops the floorplan's core if Flow Config sets another die. */
function flowBounds({ floorplan, config, backend_id }: ProjectManifest) {
  const [die, core] = areaKeys(backend_id).map(key => parseRect(config[key]));
  const plan = { die: parseRect(floorplan?.die_area_um), core: parseRect(floorplan?.core_area_um) };
  const sameDie = !die || !plan.die || sameRect(die, plan.die);
  return { die: die ?? plan.die, core: core ?? (sameDie ? plan.core : undefined) };
}

const boundFields = [["Die area", "die_area_um"], ["Core area", "core_area_um"]] as const;
const sameRect = (a: Rect, b: Rect) => a.every((n, i) => n === b[i]);
const contains = (a: Rect, b: Rect) => a[0] <= b[0] && a[1] <= b[1] && a[2] >= b[2] && a[3] >= b[3];

export interface Bounds { die?: Rect; core?: Rect }

/**
 * The core for a new die. One that no longer fits keeps its distance to each edge of the die, or takes the
 * default inset where that would leave less than half of the width or height.
 */
export function coreFor(die: Rect, { die: old, core }: Bounds): Rect {
  if (core && contains(die, core)) return core;
  if (old && core && contains(old, core)) {
    const moved = die.map((n, i) => +(n + core[i] - old[i]).toPrecision(12)) as Rect;
    if ([0, 1].every(i => moved[i + 2] - moved[i] >= (die[i + 2] - die[i]) / 2)) return moved;
  }
  return insetCore(die);
}

/** The core that a smaller die has replaced. */
export function replacedCore(before: Bounds, { die, core }: Bounds) {
  if (die && core && before.core && !contains(die, before.core) && sameRect(core, coreFor(die, before)))
    return before.core;
}

/** Move a core that is outside of the die, wherever it is set. */
function fitCore(project: ProjectManifest, before: ProjectManifest): ProjectManifest {
  const { die, core } = flowBounds(project);
  if (!die || !core || contains(die, core)) return project;
  const fitted = coreFor(die, projectBounds(before));
  const { config, floorplan } = project;
  const key = areaKeys(project.backend_id)[1];
  return { ...project,
    config: parseRect(config[key]) ? { ...config, [key]: fitted.join(" ") } : config,
    floorplan: floorplan?.core_area_um ? { ...floorplan, core_area_um: fitted } : floorplan };
}

/** Bounds set in both places with different values. The flow then uses Flow Config. */
export function boundsConflicts({ floorplan, config, backend_id }: ProjectManifest) {
  const keys = areaKeys(backend_id);
  return boundFields.flatMap(([label, field], i) => {
    const plan = parseRect(floorplan?.[field]), flow = parseRect(config[keys[i]]);
    return plan && flow && !sameRect(plan, flow) ? [{ label, field, key: keys[i], plan, flow }] : [];
  });
}

/** Copy the bounds that differ from one place to the other. */
export function syncBounds(project: ProjectManifest, from: "config" | "floorplan"): ProjectManifest {
  const conflicts = boundsConflicts(project);
  if (from === "floorplan") return fitCore({ ...project, config: { ...project.config,
    ...Object.fromEntries(conflicts.map(({ key, plan }) => [key, plan.join(" ")])) } }, project);
  return fitCore({ ...project, floorplan: patchPlan(project,
    Object.fromEntries(conflicts.map(({ field, flow }) => [field, flow]))) }, project);
}

/**
 * Flow Config edits. A new die or core area also moves the bounds that the floorplan has already set, and a core
 * that no longer fits follows the die. `before` is the project from before the die was edited: coordinates are
 * often valid while they are half typed, and those must not leave their mark on the core.
 */
export function updateConfig(
  project: ProjectManifest, config: ProjectManifest["config"], before = project,
): ProjectManifest {
  const [dieKey, coreKey] = areaKeys(project.backend_id);
  const changed = (key: string) => JSON.stringify(config[key]) !== JSON.stringify(project.config[key]);
  const resized = changed(dieKey);
  const next = { ...project, config };
  if (resized && !changed(coreKey) && before !== project) {
    const { [coreKey]: _, ...rest } = config;
    const core = before.config[coreKey];
    next.config = core === undefined ? rest : { ...rest, [coreKey]: core };
    if (next.floorplan) next.floorplan = { ...next.floorplan,
      die_area_um: before.floorplan?.die_area_um, core_area_um: before.floorplan?.core_area_um };
  }
  const moved = boundsConflicts(next).filter(({ key }) => changed(key));
  if (moved.length) next.floorplan = patchPlan(next,
    Object.fromEntries(moved.map(({ field, flow }) => [field, flow])));
  return resized ? fitCore(next, before) : next;
}

export const isAreaFix = (key: string) => /^(die|core)_area$/i.test(key);

/** A die-size fix must grow the usable core too, even when the old core still fits. */
export function configFix(project: ProjectManifest, key: string, value: unknown) {
  if (!isAreaFix(key)) return updateConfig(project, { ...project.config, [key]: value });
  const rect = parseRect(value);
  if (!rect) throw new Error("Invalid floorplan coordinates. Review the bounds in Flow Config.");
  const resizing = key.toLowerCase() === "die_area";
  const die = resizing ? rect : flowBounds(project).die;
  const core = resizing ? insetCore(rect) : rect;
  if (!die || !contains(die, core)) throw new Error("Set a die that contains the proposed core in Flow Config.");
  const [dieKey, coreKey] = areaKeys(project.backend_id);
  const config = { ...project.config, [dieKey]: die.join(" "), [coreKey]: core.join(" ") };
  delete config[project.backend_id === "librelane" ? "FP_CORE_UTIL" : "core_utilization"];
  return { ...project, config, floorplan: patchPlan(project, { die_area_um: die, core_area_um: core }) };
}

export function applyBounds(project: ProjectManifest, die: Rect, core: Rect): ProjectManifest {
  const config = { ...project.config };
  const [dieKey, coreKey] = areaKeys(project.backend_id);
  // Explicit config entries take priority over the plan during backend generation.
  if (config[dieKey]) config[dieKey] = die.join(" ");
  if (config[coreKey]) config[coreKey] = core.join(" ");
  return { ...project, config, floorplan: patchPlan(project, { die_area_um: die, core_area_um: core }) };
}

export function layoutSources(documents: string[], workspace: string[]) {
  const layout = /\.(def|gds|gdsii)$/i;
  const stage = /(?:^|[\\/])([2-6])_(floorplan|place|cts|route|final)\.(def|gds|gdsii)$/i;
  const priority = (path: string) => Number(path.match(stage)?.[1] ?? 0) * 2 + Number(/\.def$/i.test(path));
  const latest = (a: string, b: string) => priority(b) - priority(a);
  // Project checkpoints come before loose workspace artifacts. Exclude library GDS files.
  return [...new Set([...documents.filter(path => layout.test(path)).sort(latest),
    ...workspace.filter(path => stage.test(path)).sort(latest)])];
}

/**
 * The layout that Bounds suggests. Checkpoints carry no project, so accept only those in the work folder of
 * this project, or elsewhere if it has run at all. A new project gets no layout of its neighbor.
 */
export function ownLayout(documents: string[], projectId: string, hasRuns: boolean) {
  const slug = projectId.replace(/[^\w-]/g, "_");
  return layoutSources(documents, []).find(path => {
    const owner = path.match(/(?:^|[\\/])\.openhighway-work[\\/]([^\\/]+)[\\/]/)?.[1];
    return owner === undefined ? hasRuns
      : owner === slug || (slug !== projectId && owner.startsWith(slug + "-"));
  }) ?? "";
}

export function detectedPower(info: MacroLefInfo): MacroPowerConfig | undefined {
  const vdd_pin = info.power_pins?.[0], gnd_pin = info.ground_pins?.[0];
  if (vdd_pin && gnd_pin) return { vdd_pin, gnd_pin, connect_pdn: true };
}

export function seedPower(macros: MacroReference[], abstracts: Map<string, MacroLefInfo | string>) {
  return macros.map(m => {
    const info = abstracts.get(m.lef_path);
    if (m.power || !info || typeof info === "string") return m;
    const power = detectedPower(info);
    return power ? { ...m, power } : m;
  });
}

export function editorPlan(project: ProjectManifest): FloorplanPlan & {
  die_area_um: Rect; core_area_um: Rect; snap_grid_um: number;
} {
  const { floorplan } = project;
  const grid = floorplan?.snap_grid_um;
  const bounds = projectBounds(project);
  const die: Rect = bounds.die ?? [0, 0, 1000, 1000];
  const core = bounds.core ?? insetCore(die);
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
  return { ...current, ...(placing ? editorPlan(project) : {}), ...changes };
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
