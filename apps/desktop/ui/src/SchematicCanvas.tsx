import { Expand, Minus, Plus } from "lucide-react";
import { useEffect, useEffectEvent, useLayoutEffect, useRef, type KeyboardEvent, type ReactNode } from "react";
import type { SourceLocation } from "./Sources";

type Camera = { x: number; y: number; scale: number };
/** x, y, width and height */
export type Extent = readonly [number, number, number, number];
/** A placed cell to show in the layout, from above or in the 3D stack. */
export type PlacedCell = { name: string; bounds: [number, number, number, number]; document?: string | null; stack: boolean };
export type SchematicProbes = { jump: (location: SourceLocation) => void; locate: (cell: PlacedCell) => void };

const limits = [.05, 6] as const;

/** An SVG sheet with pan, zoom and fit. Moving it does not render its contents again. */
export function SchematicCanvas({ label, extent, resized, focus, tools, children }: {
  label: string;
  extent: Extent;
  /** Tells the size of the pane, before the sheet is fitted to it. */
  resized?: (width: number, height: number) => void;
  /** The element to keep in view, by its data-id. */
  focus?: string;
  tools?: ReactNode;
  children: ReactNode;
}) {
  const svg = useRef<SVGSVGElement>(null);
  const sheet = useRef<SVGGElement>(null);
  const percent = useRef<HTMLElement>(null);
  const camera = useRef<Camera>({ x: 0, y: 0, scale: 1 });
  const touched = useRef(false);
  const drag = useRef<{ x: number; y: number; start: Camera; moved: boolean }>(undefined);

  function show(next: Camera) {
    camera.current = next;
    sheet.current!.setAttribute("transform", `translate(${next.x} ${next.y}) scale(${next.scale})`);
    // Labels that would be too small to read only add noise.
    svg.current!.dataset.detail = next.scale < .42 ? "low" : "full";
    percent.current!.textContent = Math.round(next.scale * 100) + "%";
  }
  function fit() {
    const { clientWidth: width, clientHeight: height } = svg.current!;
    const [x, y, w, h] = extent;
    if (!width || !height || !w || !h) return;
    const scale = Math.min(1.5, .96 * Math.min(width / w, height / h));
    touched.current = false;
    show({ scale, x: width / 2 - scale * (x + w / 2), y: height / 2 - scale * (y + h / 2) });
  }
  function zoom(factor: number, at?: { x: number; y: number }) {
    const { clientWidth, clientHeight } = svg.current!;
    const { x, y } = at ?? { x: clientWidth / 2, y: clientHeight / 2 };
    const old = camera.current;
    const scale = Math.min(limits[1], Math.max(limits[0], old.scale * factor));
    touched.current = true;
    show({ scale, x: x - (x - old.x) * scale / old.scale, y: y - (y - old.y) * scale / old.scale });
  }
  const resize = useEffectEvent(() => {
    const { clientWidth, clientHeight } = svg.current!;
    if (clientWidth && clientHeight) resized?.(clientWidth, clientHeight);
    if (!touched.current) fit();
  });
  const wheel = useEffectEvent((event: WheelEvent) => {
    event.preventDefault();
    const box = svg.current!.getBoundingClientRect();
    zoom(Math.exp(-event.deltaY * .002), { x: event.clientX - box.left, y: event.clientY - box.top });
  });
  useLayoutEffect(() => {
    const node = svg.current!;
    const observer = new ResizeObserver(() => resize());
    const onWheel = (event: WheelEvent) => wheel(event);
    observer.observe(node);
    node.addEventListener("wheel", onWheel, { passive: false });
    return () => { observer.disconnect(); node.removeEventListener("wheel", onWheel); };
  }, []);
  // Another drawing starts in full view.
  useLayoutEffect(fit, [extent.join()]);
  const reveal = useEffectEvent((id: string) => {
    const target = [...sheet.current!.querySelectorAll<SVGGElement>("[data-id]")].find(node => node.dataset.id === id);
    if (!target) return;
    const box = target.getBoundingClientRect(), view = svg.current!.getBoundingClientRect();
    const dx = Math.max(0, view.left + 12 - box.left) - Math.max(0, box.right - view.right + 12);
    const dy = Math.max(0, view.top + 12 - box.top) - Math.max(0, box.bottom - view.bottom + 12);
    if (dx || dy) show({ ...camera.current, x: camera.current.x + dx, y: camera.current.y + dy });
  });
  useEffect(() => { if (focus != null) reveal(focus); }, [focus]);

  function onKeyDown(event: KeyboardEvent) {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === "+" || event.key === "=") zoom(1.25);
    else if (event.key === "-") zoom(1 / 1.25);
    else if (event.key === "0") fit();
    else return;
    event.preventDefault();
  }
  return <div className="schematic-canvas">
    <div className="strip schematic-tools">
      {tools}
      <div className="zoom-controls push">
        <button aria-label="Zoom out" onClick={() => zoom(1 / 1.25)}><Minus /></button>
        <code ref={percent} />
        <button aria-label="Zoom in" onClick={() => zoom(1.25)}><Plus /></button>
        <button title="Show the whole schematic (0)" onClick={fit}><Expand /> Fit</button>
      </div>
    </div>
    <svg ref={svg} role="group" aria-label={label} onKeyDown={onKeyDown}
      onPointerDown={event => {
        if (event.button === 0) drag.current = { x: event.clientX, y: event.clientY, start: camera.current, moved: false };
      }}
      onPointerMove={event => {
        const from = drag.current;
        if (!from) return;
        const dx = event.clientX - from.x, dy = event.clientY - from.y;
        if (!from.moved && Math.hypot(dx, dy) < 4) return;
        // Capture only now, so that a plain click still reaches the gate.
        if (!from.moved) event.currentTarget.setPointerCapture(event.pointerId);
        from.moved = touched.current = true;
        show({ ...from.start, x: from.start.x + dx, y: from.start.y + dy });
      }}
      onPointerUp={() => { drag.current = undefined; }}
      onPointerCancel={() => { drag.current = undefined; }}
      onLostPointerCapture={() => { drag.current = undefined; }}>
      <g ref={sheet}>{children}</g>
    </svg>
  </div>;
}

/** Makes a drawn gate work like a button. */
export function gateButton(label: string, pressed: boolean, select: () => void) {
  return {
    role: "button", tabIndex: 0, "aria-label": label, "aria-pressed": pressed, onClick: select,
    onKeyDown(event: KeyboardEvent) {
      if (event.key !== "Enter" && event.key !== " ") return;
      event.preventDefault();
      select();
    },
  } as const;
}

/** From a gate to its source line, its place in the layout and the 3D stack. */
export function ProbeButtons({ name, bounds, document, file, line, probes, children }: {
  name: string;
  bounds?: PlacedCell["bounds"] | null;
  document?: string | null;
  file?: string | null;
  line?: number | null;
  probes: SchematicProbes;
  children?: ReactNode;
}) {
  const unplaced = "This cell has no placement yet. Run the flow to placement first.";
  const at = (stack: boolean) => () => { if (bounds) probes.locate({ name, bounds, document, stack }); };
  return <div className="schematic-probes">
    <button disabled={!file} title={file ? file + (line ? ":" + line : "") : "No RTL line is known for this cell. Synthesis made it from a larger expression."}
      onClick={() => { if (file) probes.jump({ path: file, line }); }}>Open RTL</button>
    <button disabled={!bounds} title={bounds ? "Show the cell in the layout" : unplaced} onClick={at(false)}>Locate in 2D</button>
    <button disabled={!bounds} title={bounds ? "Show the cell in the layer stack" : unplaced} onClick={at(true)}>Inspect in 3D</button>
    {children}
  </div>;
}

/** The details of a gate. In a narrow pane they stand below the drawing, so a click brings them into view. */
export function Inspector({ title, selected, clear, children }: {
  title: string; selected?: string | number; clear: () => void; children: ReactNode;
}) {
  const panel = useRef<HTMLElement>(null);
  const open = selected != null;
  useEffect(() => { if (selected != null) panel.current!.scrollIntoView({ block: "nearest" }); }, [selected]);
  return <aside ref={panel} className="schematic-inspector" aria-label={title} aria-live="polite">
    <h3>{title} {open && <button className="push" onClick={clear}>Clear</button>}</h3>
    {children}
  </aside>;
}

export function Facts({ items }: { items: Record<string, ReactNode> }) {
  return <dl>{Object.entries(items).map(([name, value]) => value != null && value !== "" &&
    <div key={name}><dt>{name}</dt><dd>{value}</dd></div>)}</dl>;
}
