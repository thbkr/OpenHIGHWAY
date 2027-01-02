import type { Camera3d, ClipPlanes3d, LayoutInfo, SignoffOverlayMarker, StackLayer3d } from "./contracts/protocol";

export type Bounds = LayoutInfo["bounds_um"];
export type Target = { roi?: Bounds; marker?: SignoffOverlayMarker; pillarId?: string };
export const presets = {
  Iso: [45, 35.264], Top: [-90, 89], "X-Cut": [0, 2], "Y-Cut": [90, 2], Low: [45, 12],
} as const;
export type Preset = keyof typeof presets;
export const clamp = (n: number, lo: number, hi: number) => Math.max(lo, Math.min(n, hi));

export function intersectDie([x, y, u, v]: Bounds, [a, b, c, d]: Bounds): Bounds | undefined {
  const roi: Bounds = [Math.max(a, x), Math.max(b, y), Math.min(c, u), Math.min(d, v)];
  if (roi[0] >= roi[2] || roi[1] >= roi[3] || (x <= a && y <= b && u >= c && v >= d)) return;
  return roi;
}

export function around([x, y]: number[], radius: number, die: Bounds) {
  return intersectDie([x - radius, y - radius, x + radius, y + radius], die);
}

export function violationTarget(marker: SignoffOverlayMarker, die: Bounds): Target {
  const [x, y, u, v] = marker.bounds_um;
  return { marker, roi: around([(x + u) / 2, (y + v) / 2], 15, die) };
}

/** A cell from the schematic, as a target of the 3D view. */
export function cellMarker({ name, bounds }: { name: string; bounds: Bounds }): SignoffOverlayMarker {
  return { id: "cell:" + name, kind: "macro_boundary", label: name, details: null, bounds_um: bounds, severity: "info" };
}

/** Like violationTarget, but a large macro stays in view as a whole. */
export function cellTarget(marker: SignoffOverlayMarker, die: Bounds): Target {
  const [x, y, u, v] = marker.bounds_um;
  return { marker, roi: around([(x + u) / 2, (y + v) / 2], Math.max(15, .75 * (u - x), .75 * (v - y)), die) };
}

export function layerHint(marker: SignoffOverlayMarker, layers: StackLayer3d[]) {
  const names = new Map(layers.map(l => [l.name.toLowerCase(), l.name]));
  const words = [marker.rule, marker.label, marker.details].join(" ").toLowerCase().match(/[a-z]+\d*/g) ?? [];
  for (const word of words) {
    if (names.has(word)) return names.get(word);
    const level = /^(?:m|met|metal)(\d+)$/.exec(word)?.[1];
    if (level) for (const prefix of ["met", "metal", "m"]) {
      const name = names.get(prefix + level);
      if (name) return name;
    }
  }
  return words.find(w => /^(?:met\d+|(?:top)?(?:metal|via)\d*|m\d+|li1|poly)$/.test(w));
}

export const fullSlice: ClipPlanes3d = {
  x_min_frac: 0, x_max_frac: 1, y_min_frac: 0, y_max_frac: 1, z_min_frac: 0, z_max_frac: 1,
};
export function slice(clip: ClipPlanes3d, axis: "x" | "y" | "z", side: "min" | "max", percent: number) {
  const limit = side === "min" ? Math.min(percent, Math.round(clip[`${axis}_max_frac`] * 100) - 2)
    : Math.max(percent, Math.round(clip[`${axis}_min_frac`] * 100) + 2);
  return { ...clip, [`${axis}_${side}_frac`]: clamp(limit, 0, 100) / 100 };
}

const radians = Math.PI / 180;
export function basis({ yaw_deg, pitch_deg }: Camera3d) {
  const x = Math.cos(yaw_deg * radians), y = Math.sin(yaw_deg * radians);
  const s = Math.sin(pitch_deg * radians), c = Math.cos(pitch_deg * radians);
  return { right: [-y, x, 0], up: [-x * s, -y * s, c], eye: [x * c, y * c, s] };
}

export function fitCamera([x, y, u, v]: Bounds, height: number, scale: number, aspect: number,
  preset: Preset = "Iso", projection: Camera3d["projection"] = "perspective"): Camera3d {
  const [yaw_deg, pitch_deg] = presets[preset];
  const camera: Camera3d = { target_um: [(x + u) / 2, (y + v) / 2, height / 2],
    yaw_deg, pitch_deg, distance_um: 2, fov_deg: 38, projection };
  const { right, up, eye } = basis(camera);
  // Fit all eight corners, including the near edge under perspective foreshortening.
  for (const dx of [x - u, u - x]) for (const dy of [y - v, v - y]) for (const dz of [-height, height]) {
    const dot = (axis: number[]) => (dx * axis[0] + dy * axis[1] + dz * scale * axis[2]) / 2;
    const span = Math.max(Math.abs(dot(up)), Math.abs(dot(right)) / aspect);
    const depth = projection === "perspective" ? dot(eye) : 0;
    camera.distance_um = Math.max(camera.distance_um, depth + span * 1.1 / Math.tan(19 * radians));
  }
  return camera;
}

export function dragCamera(camera: Camera3d, dx: number, dy: number, pan: boolean, height: number): Camera3d {
  if (!pan) return { ...camera, yaw_deg: camera.yaw_deg - dx * .4, pitch_deg: clamp(camera.pitch_deg + dy * .35, 2, 89) };
  const { right: [a, b] } = basis(camera);
  const step = 2 * camera.distance_um * Math.tan((camera.fov_deg ?? 38) * radians / 2) / height;
  const [x, y, z] = camera.target_um;
  return { ...camera, target_um: [x - (dx * a + dy * b) * step, y - (dx * b - dy * a) * step, z] };
}

export function zoomCamera(camera: Camera3d, delta: number, [x, y, u, v]: Bounds): Camera3d {
  return { ...camera, distance_um: clamp(camera.distance_um * Math.exp(delta * .0015), 2, Math.max(u - x, v - y) * 6) };
}
