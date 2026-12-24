import { useId, useRef, useState, type PointerEvent } from "react";
import type { FloorplanIssue, MacroInstancePlacement, MacroLefInfo } from "./contracts/protocol";
import { dragged, edges, editorPlan, geometry, keepout, transform } from "./floorplan";

type Placement = MacroInstancePlacement;
type Drag = { index: number; initial: Placement; start: DOMPoint; pointerId: number };

function point(event: PointerEvent<SVGSVGElement>) {
  const screen = new DOMPoint(event.clientX, event.clientY);
  return screen.matrixTransform(event.currentTarget.getScreenCTM()!.inverse());
}

function PinTicks({ info, unit }: { info: MacroLefInfo; unit: number }) {
  return info.pins.map(({ name, bounds_um: box }, i) => {
    const x = box ? (box[0] + box[2]) / 2 : (i + 1) * info.width_um / (info.pins.length + 1);
    const y = box ? (box[1] + box[3]) / 2 : 0;
    const horizontal = Math.min(x, info.width_um - x) < Math.min(y, info.height_um - y);
    const length = Math.min(unit * 8, Math.min(info.height_um, info.width_um) / 5);
    const dx = horizontal ? length / 2 : 0;
    const dy = horizontal ? 0 : length / 2;
    return <line key={i} x1={x - dx} y1={y - dy} x2={x + dx} y2={y + dy}
      stroke="#fde59b" strokeWidth={2} vectorEffect="non-scaling-stroke"><title>{name}</title></line>;
  });
}

export function FloorplanCanvas({ plan, library, issues, selected, select, locked, move }: {
  plan: ReturnType<typeof editorPlan>;
  library: Map<string, MacroLefInfo>;
  issues: FloorplanIssue[];
  selected: number;
  select: (index: number) => void;
  locked: boolean;
  move: (index: number, placement: Placement) => void;
}) {
  const gridId = useId();
  const drag = useRef<Drag | null>(null);
  const [preview, setPreview] = useState<Placement>();
  const [x, y, right, top] = plan.die_area_um;
  const [cx, cy, cr, ct] = plan.core_area_um;
  const w = right - x, h = top - y;
  const unit = Math.max(w, h) / 500;
  const pad = 32 * unit;
  // Thin the displayed grid at small pitches without changing snapping precision.
  const pitch = plan.snap_grid_um * Math.max(1, Math.ceil(8 * unit / plan.snap_grid_um));
  const macro_placements = plan.macro_placements.map((p, i) => preview && drag.current?.index === i ? preview : p);
  const local = geometry({ ...plan, macro_placements }, library);
  const invalid = new Set([...local.issues, ...(preview ? [] : issues)]
    .filter(i => ["macro_overlap", "macro_out_of_bounds"].includes(i.code)).map(i => i.instance_name));

  function finish() {
    drag.current = null;
    setPreview(undefined);
  }

  return <svg className="fp-canvas" aria-label="Floorplan in micrometers" tabIndex={0}
    viewBox={[x - pad, -top - pad, w + 2 * pad, h + 2 * pad].join(" ")}
    onPointerDown={e => {
      if (!e.isPrimary || e.button !== 0) return;
      e.currentTarget.focus();
      const index = (e.target as Element).closest("[data-instance]")?.getAttribute("data-instance");
      if (index == null) return;
      select(+index);
      const initial = plan.macro_placements[+index];
      if (locked || initial.locked) return;
      e.currentTarget.setPointerCapture(e.pointerId);
      drag.current = { index: +index, initial, start: point(e), pointerId: e.pointerId };
    }}
    onPointerMove={e => {
      const d = drag.current;
      if (!d || locked || d.pointerId !== e.pointerId) return;
      const pos = point(e);
      setPreview(dragged(d.initial, pos.x - d.start.x, d.start.y - pos.y, plan.snap_grid_um));
    }}
    onPointerUp={e => {
      const d = drag.current;
      if (!d || d.pointerId !== e.pointerId) return;
      if (!locked && d.initial === plan.macro_placements[d.index]) {
        const pos = point(e);
        if (pos.x !== d.start.x || pos.y !== d.start.y)
          move(d.index, dragged(d.initial, pos.x - d.start.x, d.start.y - pos.y, plan.snap_grid_um));
      }
      finish();
    }}
    onLostPointerCapture={finish} onPointerCancel={finish}>
    <defs>
      <pattern id={gridId} width={pitch} height={pitch} patternUnits="userSpaceOnUse">
        <circle cx={0} cy={0} r={unit * 1.5} fill="#56708e" />
      </pattern>
    </defs>
    <g transform="scale(1 -1)">
      <rect x={x} y={y} width={w} height={h} fill="#121d30" stroke="#9aaeca" strokeWidth={unit * 1.5} />
      <rect x={x} y={y} width={w} height={h} fill={`url(#${gridId})`} />
      <rect x={cx} y={cy} width={cr - cx} height={ct - cy} fill="#54d7a408" stroke="#54d7a4"
        strokeDasharray={6 * unit + " " + 4 * unit} strokeWidth={unit * 1.4} />
      {macro_placements.map((p, i) => {
        const info = library.get(p.macro_name);
        if (!info) return null;
        const { width, height, matrix } = transform(info, p.orientation);
        const [l, b, r, t] = keepout(p, width, height);
        const size = Math.min(info.width_um, info.height_um) * 0.2;
        const color = invalid.has(p.instance_name) ? "#ff667c" : selected === i ? "#c7baff" : "#71b4ff";
        const label = p.instance_name + " · " + p.orientation;
        return <g key={i} data-instance={i} style={{ cursor: locked || p.locked ? "default" : "grab" }}>
          <title>{`${label} · ${width} × ${height} µm`}</title>
          {p.halo_um && <rect x={l} y={b} width={r - l} height={t - b} fill="#f3b95e24" stroke="#f3b95e"
            strokeWidth={unit} strokeDasharray={4 * unit} pointerEvents="none" />}
          <g transform={`translate(${p.x_um} ${p.y_um}) matrix(${matrix.join(" ")})`}>
            <rect width={info.width_um} height={info.height_um} fill={selected === i ? "#453877" : "#254572"}
              stroke={color} vectorEffect="non-scaling-stroke" strokeWidth={selected === i ? 2.5 : 2} />
            <path d={`M0 0 h${size} L0 ${size * 0.65} Z`} fill={color} />
            <PinTicks info={info} unit={unit} />
          </g>
          <text transform="scale(1 -1)" x={p.x_um + width / 2} y={-p.y_um - height / 2}
            fontSize={Math.min(14 * unit, width * 1.42 / label.length, height / 3)}
            textAnchor="middle" dominantBaseline="middle" fill="white">{label}</text>
        </g>;
      })}
      {edges.map(edge => {
        const pins = plan.io_pin_groups.filter(g => g.edge === edge)
          .flatMap(g => g.patterns.map(pattern => ({ pattern, spacing: g.spacing_multiplier || 1 })));
        const total = pins.reduce((sum, p) => sum + p.spacing, 0);
        let offset = 0;
        return pins.map(({ pattern, spacing }, index) => {
          const fraction = (offset + spacing / 2) / total;
          offset += spacing;
          const px = edge === "west" ? x : edge === "east" ? right : x + fraction * w;
          const py = edge === "north" ? top : edge === "south" ? y : y + fraction * h;
          return <rect key={edge + index} data-edge={edge} x={px - 4 * unit} y={py - 4 * unit}
            width={8 * unit} height={8 * unit} fill="#f3b95e"><title>{edge + " · " + pattern}</title></rect>;
        });
      })}
    </g>
    <g fill="#afc0d9" fontSize={13 * unit}>
      <text x={x} y={-top - 10 * unit}>Die · {w} × {h} µm</text>
      <text x={x} y={-y + 21 * unit} fill="#54d7a4">Core · {+(cr - cx).toPrecision(8)} × {+(ct - cy).toPrecision(8)} µm</text>
    </g>
  </svg>;
}
