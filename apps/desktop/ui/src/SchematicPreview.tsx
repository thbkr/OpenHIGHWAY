import { useEffect, useMemo, useRef, useState } from "react";
import type { ProjectManifest, SchematicPreviewResponse } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

const fit = { x: 0, y: 0, scale: 1 };

export function SchematicPreview({ client, project, path, dirty }: {
  client: OpenHighwayClient; project: ProjectManifest; path: string; dirty: boolean;
}) {
  const [preview, setPreview] = useState<SchematicPreviewResponse>();
  const image = useMemo(() => preview && "data:image/svg+xml;charset=utf-8," + encodeURIComponent(preview.svg), [preview]);
  const [revision, refresh] = useState(0);
  const [error, fail] = useState("");
  const [camera, move] = useState(fit);
  const canvas = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; y: number } | null>(null);
  useEffect(() => {
    let active = true;
    fail("");
    setPreview(undefined);
    client.renderSchematicPreview({ project, schematic_path: path, force_refresh: revision > 0 }).then(
      data => { if (active) setPreview(data); }, e => { if (active) fail(String(e)); });
    return () => { active = false; };
  }, [client, project, path, revision]);
  useEffect(() => {
    const view = canvas.current!;
    function zoom(e: WheelEvent) {
      e.preventDefault();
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
      <button onClick={() => move(fit)}>Fit</button>
      <code>{Math.round(camera.scale * 100)}%</code>
      {dirty && <small className="amber">Preview shows the saved file.</small>}
      {preview && <small>{preview.cache_hit ? "Cached" : "Rendered"} · {preview.duration_ms} ms {preview.warnings?.join(" ")}</small>}
    </div>
    {error && <div className="error" role="alert">{error}</div>}
    <div className="sch-view" ref={canvas}
      onPointerDown={e => {
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { x: e.clientX - camera.x, y: e.clientY - camera.y };
      }}
      onLostPointerCapture={() => { drag.current = null; }}
      onPointerMove={e => {
        if (drag.current) move({ ...camera, x: e.clientX - drag.current.x, y: e.clientY - drag.current.y });
      }}>
      {/* Keep the sanitized SVG in an isolated image context, outside the editor DOM. */}
      {preview ? <img alt={"Schematic of " + path} draggable={false} onError={() => fail("Invalid schematic image.")}
        src={image}
        style={{ transform: `translate(${camera.x}px, ${camera.y}px) scale(${camera.scale})` }} />
        : !error && <small>Rendering schematic…</small>}
    </div>
  </>;
}
