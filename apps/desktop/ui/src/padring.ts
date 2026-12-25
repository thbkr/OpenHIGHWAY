import type { PadPlacement, PadringPlan, PinEdge, ProjectManifest } from "./contracts/protocol";
import { edges, projectBounds } from "./floorplan";

export function initialRing(project: ProjectManifest): PadringPlan {
  if (project.floorplan?.padring) return project.floorplan.padring;
  const { die, core } = projectBounds(project);
  return {
    enabled: false, die_width_um: die ? die[2] - die[0] : 0, die_height_um: die ? die[3] - die[1] : 0,
    pad_ring_margin_um: die && core ? Math.max(0, Math.min(core[0] - die[0], core[1] - die[1],
      die[2] - core[2], die[3] - core[3])) : 0,
    pads: [],
  };
}

export function onEdge(pads: PadPlacement[], edge: PinEdge) {
  return pads.filter(p => p.edge === edge).sort((a, b) => a.order - b.order);
}

// Normalize only after structural edits. Order is local to an edge.
export function movePad(pads: PadPlacement[], pad: PadPlacement, edge?: PinEdge, index?: number) {
  const rest = pads.filter(p => p !== pad);
  return edges.flatMap(side => {
    const row = onEdge(rest, side);
    if (edge === side) row.splice(index ?? row.length, 0, { ...pad, edge });
    return row.map((p, order) => ({ ...p, order }));
  });
}

export function addPad(pads: PadPlacement[], edge: PinEdge) {
  const names = new Set(pads.map(p => p.instance_name));
  let i = 1;
  while (names.has("u_pad_" + i)) i++;
  return movePad(pads, { instance_name: "u_pad_" + i, edge, order: 0, role: "digital_in", bondpad: true }, edge);
}
