import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import type { Viewport3dRequest } from "./contracts/protocol";
import type { Target } from "./layout3dCamera";
import type { OpenHighwayClient } from "./transport/client";

export function useCanvasSize(ref: RefObject<HTMLCanvasElement | null>) {
  const [size, resize] = useState({ width_px: 0, height_px: 0 });
  useLayoutEffect(() => {
    const canvas = ref.current!;
    const observer = new ResizeObserver(() => {
      const w = canvas.clientWidth, h = canvas.clientHeight;
      const dpr = Math.min(devicePixelRatio, 2, 4096 / Math.max(w, h));
      resize({ width_px: Math.round(w * dpr), height_px: Math.round(h * dpr) });
    });
    observer.observe(canvas);
    return () => observer.disconnect();
  }, [ref]);
  return size;
}

export function preview(req: Viewport3dRequest): Viewport3dRequest {
  const factor = Math.min(.55, 900 / Math.max(req.width_px, req.height_px));
  return { ...req, interactive: true, width_px: Math.max(1, Math.round(req.width_px * factor)),
    height_px: Math.max(1, Math.round(req.height_px * factor)) };
}

// The pending slot is overwritten during a drag. A slow renderer never accumulates a backlog.
export function useLayout3dFrame(client: OpenHighwayClient, ref: RefObject<HTMLCanvasElement | null>,
  viewport: Viewport3dRequest | undefined, focus?: Target) {
  const [interactive, setInteractive] = useState(false);
  const [error, fail] = useState("");
  const timer = useRef<number>(undefined);
  const enqueue = useRef<(req: Viewport3dRequest) => void>(() => {});
  const displayed = useRef<Viewport3dRequest>(undefined);
  const holding = useRef(false);
  function settle() {
    holding.current = false;
    clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setInteractive(false), 120);
  }
  function interact() {
    setInteractive(true);
    if (!holding.current) settle();
  }
  function hold() {
    holding.current = true;
    clearTimeout(timer.current);
  }
  useEffect(() => () => clearTimeout(timer.current), []);
  useEffect(() => {
    let active = true, inFlight = false;
    let pending: Viewport3dRequest | undefined;
    async function pump() {
      if (inFlight) return;
      inFlight = true;
      while (active && pending) {
        const req = pending;
        pending = undefined;
        try {
          const pixels = await client.renderLayout3dFrame(req);
          const canvas = ref.current;
          if (!active || !canvas) return;
          const { width_px: w, height_px: h } = req;
          if (pixels.length !== w * h * 4) throw new Error("Invalid 3D RGBA8 frame length");
          if (canvas.width !== w) canvas.width = w;
          if (canvas.height !== h) canvas.height = h;
          const rgba = pixels.buffer instanceof ArrayBuffer
            ? new Uint8ClampedArray(pixels.buffer, pixels.byteOffset, pixels.length) : new Uint8ClampedArray(pixels);
          canvas.getContext("2d")!.putImageData(new ImageData(rgba, w, h), 0, 0);
          displayed.current = req;
          fail("");
        } catch (e) {
          if (active) fail(String(e));
        }
      }
      inFlight = false;
    }
    enqueue.current = req => {
      pending = req;
      void pump();
    };
    return () => { active = false; displayed.current = undefined; };
  }, [client, ref, viewport?.document_id]);
  const lastFocus = useRef<Target>(undefined);
  useEffect(() => {
    if (!viewport) return;
    const fly = focus && lastFocus.current !== focus && !matchMedia("(prefers-reduced-motion: reduce)").matches;
    lastFocus.current = focus;
    if (!fly || interactive) {
      enqueue.current(interactive ? preview(viewport) : viewport);
      return;
    }
    // Keep the new ROI fixed while easing into it, so geometry can stay cached throughout.
    const start = performance.now();
    const { camera } = viewport;
    let raf: number;
    const step = (now: number) => {
      const t = Math.max(0, (now - start) / 220);
      if (t >= 1) return enqueue.current(viewport);
      const distance_um = camera.distance_um * (1 + .8 * (1 - t) ** 3);
      enqueue.current(preview({ ...viewport, camera: { ...camera, distance_um } }));
      raf = requestAnimationFrame(step);
    };
    raf = requestAnimationFrame(step);
    return () => cancelAnimationFrame(raf);
  }, [viewport, interactive, focus]);
  return { error, displayed, hold, interact, settle };
}
