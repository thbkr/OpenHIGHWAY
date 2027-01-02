import type {
  LayoutStackInfo, Pick3dHit, Pick3dRequest, Pick3dResponse, StackLayer3d, ViaPillar,
  ViaPillarRequest, ViaPillarResponse, Viewport3dRequest,
} from "../contracts/protocol";
import { basis, clamp, fullSlice, type Bounds } from "../layout3dCamera";

const die: Bounds = [0, 0, 200, 200];
function layer(name: string, gds_layer: number, gds_datatype: number, material: StackLayer3d["material"],
  z_min_um: number, z_max_um: number, color_hex: string, connects_layers?: [string, string]): StackLayer3d {
  return { name, gds_layer, gds_datatype, material, z_min_um, z_max_um, color_hex, connects_layers,
    category: connects_layers ? "via" : material === "metal" ? "routing" : "device",
    thickness_um: +(z_max_um - z_min_um).toFixed(3), opacity: connects_layers ? 1 : .92, stack_order: 0 };
}

const layers = [
  layer("diff", 65, 20, "diffusion", .2, .32, "#8272cd"),
  layer("poly", 66, 20, "poly", .32, .5, "#db7654"),
  layer("licon1", 66, 44, "contact", .32, .94, "#fac474", ["poly", "li1"]),
  layer("li1", 67, 20, "metal", .94, 1.04, "#a18fc8"),
  layer("mcon", 67, 44, "contact", 1.04, 1.38, "#ffdb93", ["li1", "met1"]),
  layer("met1", 68, 20, "metal", 1.38, 1.74, "#4895ef"),
  layer("via", 68, 44, "via", 1.74, 2.01, "#ffc455", ["met1", "met2"]),
  layer("met2", 69, 20, "metal", 2.01, 2.37, "#e6618e"),
  layer("via2", 69, 44, "via", 2.37, 2.79, "#ffdc70", ["met2", "met3"]),
  layer("met3", 70, 20, "metal", 2.79, 3.64, "#52d69e"),
  layer("via3", 70, 44, "via", 3.64, 4.03, "#ffb946", ["met3", "met4"]),
  layer("met4", 71, 20, "metal", 4.03, 4.88, "#a593ff"),
  layer("via4", 71, 44, "via", 4.88, 5.39, "#ffe58b", ["met4", "met5"]),
  layer("met5", 72, 20, "metal", 5.39, 6.65, "#5ac6e8"),
].map((l, stack_order) => ({ ...l, stack_order }));
const total = 6.65;
export function mockStack(document_id: string): LayoutStackInfo {
  return { document_id, pdk: "sky130", stack_source: "pdk_builtin", total_height_um: total, layers };
}

function pillar(x: number, y: number, cut_counts: number[], index: number): ViaPillar {
  const levels = layers.filter(l => l.material === "via").slice(0, cut_counts.length);
  return { id: "vp-" + index, bounds_um: [x - 1, y - 1, x + 1, y + 1], center_um: [x, y],
    z_min_um: levels[0].z_min_um, z_max_um: levels.at(-1)!.z_max_um, stack_depth: levels.length,
    via_layers: levels.map(l => l.name), bottom_metal: "met1", top_metal: "met" + (levels.length + 1),
    cut_counts, single_cut_risk: cut_counts.includes(1) };
}
const pillars = [
  pillar(100, 100, [2, 1, 2, 2], 1), pillar(40.5, 52.5, [2, 2, 2, 2], 2),
  pillar(150.5, 78.5, [1, 2, 2], 3), pillar(60.5, 98, [2, 2], 4), pillar(120.5, 156.5, [2, 2], 5),
];

export function mockPillars(req: ViaPillarRequest): ViaPillarResponse {
  const analyzed_bounds_um = req.roi_bounds_um ?? die;
  const [a, b, c, d] = analyzed_bounds_um;
  const inside = pillars.filter(({ center_um: [x, y] }) => x >= a && y >= b && x <= c && y <= d);
  const found = inside.filter(p => p.stack_depth >= (req.min_stack_depth ?? 2));
  const limit = clamp(req.max_pillars ?? 200, 1, 1000);
  return { document_id: req.document_id, pdk: "sky130", analyzed_bounds_um,
    total_via_shapes_scanned: inside.flatMap(p => p.cut_counts).reduce((sum, n) => sum + n, 0),
    total_pillars_found: found.length, single_cut_pillar_count: found.filter(p => p.single_cut_risk).length,
    max_stack_depth: found[0]?.stack_depth ?? 0, truncated: found.length > limit, pillars: found.slice(0, limit), warnings: [] };
}

type Shape = Omit<Pick3dHit, "hit_point_um">;
type Box = { lo: number[]; hi: number[]; shape: Shape; offset: number; color: string; dim: boolean; cut: boolean };

// One clipped, exploded scene for both the painter and ray tests. Keep physical hit metadata separate.
function scene(req: Viewport3dRequest) {
  const [x, y, u, v] = req.roi_bounds_um ?? die;
  const step = (req.explode_factor ?? 0) * total / layers.length;
  const scale = req.z_scale ?? 6, height = total + step * (layers.length - 1);
  const clip = req.clip ?? fullSlice;
  const min = [x + (u - x) * clip.x_min_frac, y + (v - y) * clip.y_min_frac, height * clip.z_min_frac];
  const max = [x + (u - x) * clip.x_max_frac, y + (v - y) * clip.y_max_frac, height * clip.z_max_frac];
  const boxes: Box[] = [];
  function add(shape: Shape, color: string, offset = 0) {
    const [a, b, c, d] = shape.bounds_um;
    const bottom = shape.z_min_um + offset, top = shape.z_max_um + offset;
    const lo = [Math.max(a, min[0]), Math.max(b, min[1]), bottom < 0 && !min[2] ? bottom : Math.max(bottom, min[2])];
    const hi = [Math.min(c, max[0]), Math.min(d, max[1]), Math.min(top, max[2])];
    if (hi.some((n, i) => n <= lo[i])) return;
    const cut = a < lo[0] || b < lo[1] || c > hi[0] || d > hi[1] || bottom < lo[2] || top > hi[2];
    lo[2] *= scale;
    hi[2] *= scale;
    boxes.push({ lo, hi, offset, color, shape, cut, dim: !!req.dim_non_vias && ["metal", "device"].includes(shape.kind) });
  }
  if (req.show_substrate !== false) add({ kind: "substrate", layer_name: "Silicon", material: "substrate",
    bounds_um: [x,y,u,v], z_min_um: -.35, z_max_um: 0 }, "#34405b");
  const map = req.heatmap;
  if (map) {
    const [a,b,c,d] = map.bounds_um, w = (c-a)/map.cols, h = (d-b)/map.rows;
    map.values.forEach((value, i) => {
      const left = a + i % map.cols * w, bottom = b + Math.floor(i / map.cols) * h;
      const ratio = (value - map.min_value) / (map.max_value - map.min_value || 1);
      add({ kind: "heatmap", layer_name: map.label, bounds_um: [left,bottom,left+w,bottom+h], z_min_um: 0, z_max_um: .02 },
        `hsl(${220 * (1-ratio)} 83% 49%)`);
    });
  }
  function trace(index: number, bounds_um: Bounds, nets = ["VDD"]) {
    const l = layers[index];
    if (req.visible_layers?.length && !req.visible_layers.some(([g,d]) => g === l.gds_layer && d === l.gds_datatype)) return;
    const kind = l.connects_layers ? "via" : l.material === "metal" ? "metal" : "device";
    add({ kind, layer_name: l.name, material: l.material, gds_layer: l.gds_layer, gds_datatype: l.gds_datatype,
      bounds_um, z_min_um: l.z_min_um, z_max_um: l.z_max_um, nets }, l.color_hex, index * step);
  }
  // Align the cell rows and orthogonal routing with the demo's 2D pitches.
  for (let i = 14; i < 190; i += 7) for (let j = 12; j < 110; j += 6) {
    trace(0, [i,j,i+5,j+4], ["clk","sum_q"]);
    if ((i/7 + j/6) % 3 === 0) {
      trace(1, [i+1,j,i+2,j+4]);
      trace(2, [i+1,j,i+1.6,j+.6]);
      trace(3, [i,j,i+4,j+1]);
      trace(4, [i+2,j,i+2.6,j+.6]);
    }
  }
  for (const i of [10,115]) trace(0, [i,120,i+75,190], ["clk","addr"]);
  for (let j = 0; j < 200; j += 6) trace(5, [0,j,200,j+1.5], ["sum_d"]);
  for (let i = 0; i < 200; i += 10) trace(7, [i,0,i+1.2,200]);
  for (let j = 0; j < 200; j += 13) trace(9, [0,j,200,j+1.6], ["VSS"]);
  for (let i = 20; i < 200; i += 40) trace(11, [i-1,10,i+1,190]);
  for (let j = 20; j < 200; j += 40) trace(13, [10,j-1.6,190,j+1.6]);
  for (const { center_um: [a,b], cut_counts } of pillars) {
    trace(5, [a-3,b-1,a+3,b+1]);
    cut_counts.forEach((count, k) => {
      for (const dx of count === 1 ? [0] : [-.5,.5]) trace(6 + k*2, [a+dx-.35,b-.35,a+dx+.35,b+.35]);
      const dx = k % 2 ? 10 : 1.2, dy = k % 2 ? 1.2 : 10;
      trace(7 + k*2, [a-dx,b-dy,a+dx,b+dy]);
    });
  }
  for (const o of req.overlay_boxes ?? []) {
    const l = layers.find(item => item.name === o.layer_hint);
    const [a,b,c,d] = o.bounds_um, pad = Math.max(.1, Math.max(u-x,v-y) * .006);
    const dx = Math.max(0, pad - (c-a)/2), dy = Math.max(0, pad - (d-b)/2);
    add({ kind: "overlay", layer_name: l?.name ?? o.kind, overlay_id: o.id,
      bounds_um: [a-dx,b-dy,c+dx,d+dy], z_min_um: o.z_min_um ?? l?.z_min_um ?? 0,
      z_max_um: o.z_max_um ?? l?.z_max_um ?? height }, o.color_hex ?? "#ff596f", (l?.stack_order ?? 0)*step);
  }
  return boxes;
}

function projection(req: Viewport3dRequest) {
  const { camera, width_px, height_px } = req;
  const { right, up, eye } = basis(camera);
  const [x, y, z] = camera.target_um, pivot = [x, y, z * (req.z_scale ?? 6)];
  const focal = height_px / (2 * Math.tan((camera.fov_deg ?? 38) * Math.PI / 360));
  const ortho = camera.projection === "orthographic", distance = camera.distance_um;
  function project(point: number[]) {
    const dot = (axis: number[]) => axis.reduce((n, a, i) => n + a * (point[i] - pivot[i]), 0);
    const depth = distance - dot(eye);
    const factor = focal / (ortho ? distance : Math.max(.001, depth));
    return [width_px/2 + dot(right)*factor, height_px/2 - dot(up)*factor, depth];
  }
  function ray(x: number, y: number) {
    const offset = right.map((r,i) => (r * (x - width_px/2) - up[i] * (y - height_px/2)) / focal);
    return { origin: eye.map((a,i) => pivot[i] + distance * (a + (ortho ? offset[i] : 0))),
      direction: eye.map((a,i) => (ortho ? 0 : offset[i]) - a) };
  }
  return { project, ray, eye };
}

export function mockPick({ viewport, x_px, y_px, project_id }: Pick3dRequest): Pick3dResponse {
  const { origin, direction } = projection(viewport).ray(x_px, y_px);
  let hit: Pick3dHit | undefined, nearest = Infinity, priority = -1;
  for (const { lo, hi, shape, offset, dim } of scene(viewport)) {
    if (shape.kind === "heatmap") continue;
    let near = 0, far = Infinity;
    for (let i = 0; i < 3; i++) {
      if (Math.abs(direction[i]) < 1e-10) {
        if (origin[i] < lo[i] || origin[i] > hi[i]) far = -1;
        continue;
      }
      const a = (lo[i]-origin[i])/direction[i], b = (hi[i]-origin[i])/direction[i];
      near = Math.max(near, Math.min(a,b));
      far = Math.min(far, Math.max(a,b));
    }
    const rank = shape.kind === "overlay" ? 2 : dim || shape.kind === "substrate" ? 0 : 1;
    if (near > far || rank < priority || (rank === priority && near >= nearest)) continue;
    nearest = near;
    priority = rank;
    const [x,y,z] = origin.map((a,i) => a + direction[i]*near);
    hit = { ...shape, hit_point_um: [x,y,z/(viewport.z_scale ?? 6)-offset] };
    if (project_id && shape.nets && y < 110) {
      hit.instance_name = `u_alu/U${Math.floor(y/6)}_${Math.floor(x/7)}`;
      hit.cell_type = "sky130_fd_sc_hd__dfxtp_1";
    }
  }
  return { document_id: viewport.document_id, x_px, y_px, hit };
}

export function mockCanvas(req: Viewport3dRequest) {
  const canvas = document.createElement("canvas");
  canvas.width = req.width_px;
  canvas.height = req.height_px;
  const ctx = canvas.getContext("2d")!;
  ctx.fillStyle = "#0b1020";
  ctx.fillRect(0,0,canvas.width,canvas.height);
  const { project, eye } = projection(req);
  // Paint from the floor up. Keep translucent markers and X-ray vias legible above the wiring.
  const boxes = scene(req).map(box => {
    const { lo, hi, shape } = box;
    const order = shape.kind === "overlay" ? Infinity : req.dim_non_vias && shape.kind === "via" ? 1e6 : lo[2];
    const depth = project(lo.map((a,i) => (a+hi[i])/2))[2];
    return { ...box, order, depth };
  }).sort((a,b) => a.order - b.order || b.depth - a.depth);
  for (const { lo, hi, shape, color, dim, cut } of boxes) {
    const beacon = shape.kind === "overlay";
    const points = Array.from({ length: 8 }, (_, n) => project(lo.map((a,i) => n & (1<<i) ? hi[i] : a)));
    if (points.every(p => p[2] <= 0)) continue;
    function face(indices: number[], shade: number) {
      ctx.beginPath();
      for (const i of indices) ctx.lineTo(points[i][0], points[i][1]);
      ctx.closePath();
      ctx.globalAlpha = beacon ? .46 : dim ? .15 : 1;
      ctx.fillStyle = color;
      ctx.fill();
      if (shade && !dim) {
        ctx.fillStyle = `rgba(3,10,31,${shade})`;
        ctx.fill();
      }
      ctx.strokeStyle = beacon ? color : cut ? "#ffdf98" : "#080d2180";
      ctx.lineWidth = beacon ? 2 : .55;
      if (beacon) ctx.globalAlpha = 1;
      if (shape.kind !== "heatmap") ctx.stroke();
    }
    if (shape.kind !== "heatmap") {
      face(eye[0] > 0 ? [1,3,7,5] : [0,2,6,4], .42);
      face(eye[1] > 0 ? [2,3,7,6] : [0,1,5,4], .22);
    }
    face([4,5,7,6], 0);
  }
  return canvas;
}
