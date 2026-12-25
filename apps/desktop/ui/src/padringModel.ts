import type { PadPlacement, PadRole, PadringPlan, PinEdge, ProjectManifest, RtlPortInfo } from "./contracts/protocol";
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

// Work in edge-local coordinates. With no pitch, split spare space into
// equal gaps before, between and after the pads, as in the backend row.
export function padCenters(length: number, count: number, corner: number, width: number, pitch?: number | null) {
  const gap = Math.max(0, length - 2 * corner - count * width) / (count + 1);
  const step = pitch != null && pitch > 0 ? pitch : width + gap;
  return Array.from({ length: count }, (_, i) => length / 2 + (i - (count - 1) / 2) * step);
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

const portRoles = new Map<string, PadRole>([
  ["input", "digital_in"], ["output", "digital_out"], ["inout", "digital_inout"],
]);
const supplies: PadRole[] = ["vdd_core", "vss_core", "vdd_io", "vss_io"];

export function importRtlPorts(pads: PadPlacement[], ports: RtlPortInfo[]) {
  if (!ports.length) throw new Error("No RTL ports found. Check the top module and RTL sources.");
  const mapped = new Set(pads.map(p => p.signal_name?.trim()));
  const names = new Set(pads.map(p => p.instance_name));
  const sides = edges.map(edge => {
    const row = onEdge(pads, edge);
    return { edge, count: row.length, order: (row.at(-1)?.order ?? -1) + 1 };
  });
  const next = [...pads];
  let serial = 1;
  function append(side: typeof sides[number], role: PadRole, signal_name?: string) {
    while (names.has("u_pad_" + serial)) serial++;
    next.push({ instance_name: "u_pad_" + serial++, edge: side.edge, order: side.order++, role, signal_name, bondpad: true });
    side.count++;
  }

  if (!pads.some(p => supplies.includes(p.role)))
    supplies.forEach((role, i) => append(sides[i], role));

  let bits = 0;
  for (const { name, direction, width = 1 } of ports) {
    const role = portRoles.get(direction);
    if (!role || !name.trim() || !Number.isSafeInteger(width) || width < 1)
      throw new Error("Invalid RTL port description for " + name + ". Check the RTL scan.");
    bits += width;
    if (bits > 1024) throw new Error("RTL import is limited to 1024 signal bits. Map the required pads manually.");
    for (let bit = 0; bit < width; bit++) {
      const signal = width === 1 ? name : name + "[" + bit + "]";
      if (mapped.has(signal)) continue;
      mapped.add(signal);
      append(sides.reduce((a, b) => a.count <= b.count ? a : b), role, signal);
    }
  }
  return next;
}
