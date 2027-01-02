import { useFileRevision } from "./workspaceChanges";
import { NativeTool } from "./NativeTool";
import { ProbeCard } from "./ProbeCard";
import { useEffect, useMemo, useRef, useState } from "react";
import type { ProjectManifest, SchematicPreviewResponse, SchematicProbeTarget } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

const fit = { x: 0, y: 0, scale: 1 };

function svgViewBox(svg: string) {
  const root = new DOMParser().parseFromString(svg, "image/svg+xml").documentElement;
  const box = root.getAttribute("viewBox")?.trim().split(/[\s,]+/).map(Number);
  if (box?.length === 4 && box.every(Number.isFinite) && box[2] > 0 && box[3] > 0) return box.join(" ");
}

export function SchematicPreview({ client, project, path, dirty, previewRevision, plotNet }: {
  previewRevision: number; plotNet: (name: string, corner?: string) => void;
  client: OpenHighwayClient; project: ProjectManifest; path: string; dirty: boolean;
}) {
  const [preview, setPreview] = useState<SchematicPreviewResponse>();
  const image = useMemo(() => preview && "data:image/svg+xml;charset=utf-8," + encodeURIComponent(preview.svg), [preview]);
  const [target, inspect] = useState<SchematicProbeTarget>();
  const viewBox = useMemo(() => preview?.probes?.length ? svgViewBox(preview.svg) : undefined, [preview]);
  const external = useFileRevision(client, path);
  const [initial] = useState(previewRevision);
  const [revision, refresh] = useState(0);
  const [error, fail] = useState("");
  const [camera, move] = useState(fit);
  const canvas = useRef<HTMLDivElement>(null);
  const transform = "translate(" + camera.x + "px, " + camera.y + "px) scale(" + camera.scale + ")";
  const moved = useRef(false);
  const drag = useRef<{ x: number; y: number } | null>(null);
  useEffect(() => {
    let active = true;
    fail("");
    inspect(undefined);
    setPreview(undefined);
    client.renderSchematicPreview({ project, schematic_path: path, force_refresh: revision > 0 || external > 0 || previewRevision !== initial }).then(
      data => { if (active) setPreview(data); }, e => { if (active) fail(String(e)); });
    return () => { active = false; };
  }, [client, project, path, revision, previewRevision, external, initial]);
  useEffect(() => {
    const view = canvas.current!;
    function zoom(e: WheelEvent) {
      if (e.target instanceof Element && e.target.closest(".probe-card")) return;
      e.preventDefault();
      inspect(undefined);
      const rect = view.getBoundingClientRect();
      const x = e.clientX - rect.left, y = e.clientY - rect.top;
      move(c => {
        const scale = Math.max(.1, Math.min(32, c.scale * Math.exp(-e.deltaY * .002)));
        return { scale, x: x - (x - c.x) * scale / c.scale, y: y - (y - c.y) * scale / c.scale };
      });
    }
    view.addEventListener("wheel", zoom, { passive: false });
    return () => view.removeEventListener("wheel", zoom);
  }, []);
  return <>
    <div className="strip">
      <button onClick={() => refresh(n => n + 1)}>Refresh</button>
      <button onClick={() => { inspect(undefined); move(fit); }}>Fit</button>
      <NativeTool viewer="xschem" path={path} client={client} options={() => ({ pdk: project.pdk })} />
      <code>{Math.round(camera.scale * 100)}%</code>
      {dirty && <small className="amber">Preview shows the saved file.</small>}
      {preview && <small>{preview.cache_hit ? "Cached" : "Rendered"} · {preview.duration_ms} ms {preview.warnings?.join(" ")}</small>}
    </div>
    {error && <div className="error" role="alert">{error}</div>}
    <div className="sch-view" ref={canvas}
      onKeyDown={e => { if (e.key === "Escape") inspect(undefined); }}
      onPointerDown={e => {
        inspect(undefined);
        moved.current = false;
        (e.target as Element).setPointerCapture(e.pointerId);
        drag.current = { x: e.clientX - camera.x, y: e.clientY - camera.y };
      }}
      onLostPointerCapture={() => { drag.current = null; }}
      onPointerMove={e => {
        if (!drag.current) return;
        const x = e.clientX - drag.current.x, y = e.clientY - drag.current.y;
        if (Math.hypot(x - camera.x, y - camera.y) > 3) moved.current = true;
        if (moved.current) move({ ...camera, x, y });
      }}>
      {/* Keep the sanitized SVG in an isolated image context, outside the editor DOM. */}
      {preview ? <img alt={"Schematic of " + path} draggable={false} onError={() => fail("Invalid schematic image.")}
        src={image}
        style={{ transform }} />
        : !error && <small>Rendering schematic…</small>}
      {viewBox && <svg className="probe-map" viewBox={viewBox} style={{ transform }}>
        {preview?.probes?.map((probe, i) => {
          const [x, y, width, height] = probe.bbox;
          const label = "Inspect " + probe.kind + " " + probe.name;
          return <rect key={i} x={x} y={y} width={width} height={height} role="button" tabIndex={0}
            aria-label={label} aria-pressed={target === probe}
            onClick={e => { if (!e.detail || !moved.current) inspect(probe); }}
            onKeyDown={e => {
              if (e.key === "Enter" || e.key === " ") { e.preventDefault(); inspect(probe); }
            }}><title>{label}</title></rect>;
        })}
      </svg>}
      {target && <ProbeCard path={preview?.schematic_path ?? path} key={preview?.probes?.indexOf(target)} target={target} projectId={project.id}
        client={client} plotNet={plotNet} close={() => inspect(undefined)} />}
    </div>
  </>;
}
