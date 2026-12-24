import { useLayoutEffect, useRef } from "react";

const labels = {
  navigator: "Flow Navigator", dock: "Logs dock", split: "Split View",
  sources: "Source files", config: "Config form", layers: "Layers",
  browser: "Signal browser", hierarchy: "Module hierarchy", gutter: "Signal gutter",
};
type Pane = keyof typeof labels;
const prefix = "openhighway.layout.";
const resetEvent = "openhighway-reset-layout";

export function limits(pane: Pane, width: number, height: number) {
  const stacked = width < 500 && ["sources", "config", "layers", "browser"].includes(pane);
  const row = stacked || pane === "dock" || pane === "hierarchy";
  const length = row ? height : width;
  const reverse = pane === "dock" || pane === "layers";
  const ranges: Record<Pane, number[]> = {
    navigator: [180, 420, width <= 1100 ? 218 : Math.min(305, Math.max(246, width * .19))],
    dock: [110, height * .7, Math.min(304, Math.max(143, height * .22))],
    split: [Math.min(285, width * .42), width - Math.min(285, width * .42) - 6, (width - 6) / 2],
    sources: [195, width - 205, Math.min(370, Math.max(265, width * .27))],
    config: [230, width - 182, Math.max(315, width * .44)],
    layers: [150, width - 302, 224],
    browser: [148, width - 320, Math.max(175, Math.min(260, width * .21))],
    hierarchy: [62, height - 151, height * .35],
    gutter: [Math.min(182, width * .62), width - Math.min(105, width * .35), Math.min(390, Math.max(218, width * .39))],
  };
  const [min, max, initial] = stacked ? [125, height - 225, height * .4] : ranges[pane];
  return { row, reverse, length, min: Math.round(min), max: Math.round(Math.max(min, max)), initial, stacked };
}

export function clampSize(range: ReturnType<typeof limits>, value: number) {
  return Math.round(Math.min(range.max, Math.max(range.min, Number.isFinite(value) ? value : range.initial)));
}

export function resetLayout() {
  try {
    for (const key of Object.keys(localStorage)) if (key.startsWith(prefix)) localStorage.removeItem(key);
  } catch { /* Private browsing can disable storage. */ }
  window.dispatchEvent(new Event(resetEvent));
}

// Only change the containing grid track. Canvas lifetimes and the render pumps are independent of pointer moves.
export function Splitter({ pane }: { pane: Pane }) {
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const handle = ref.current!;
    const host = handle.parentElement!;
    let range: ReturnType<typeof limits>;
    let key: string;
    let size = 0;
    let drag: { origin: number; size: number } | undefined;
    const variable = "--pane-" + pane;
    function apply(value: number) {
      size = clampSize(range, value);
      host.style.setProperty(variable, size + "px");
      handle.setAttribute("aria-valuenow", String(size));
    }
    function save() {
      try { localStorage.setItem(key, String(pane === "split" ? size / range.length : size)); }
      catch { /* The grid still works without persistence. */ }
    }
    function reset() {
      try { localStorage.removeItem(key); } catch { /* Storage unavailable. */ }
      apply(range.initial);
    }
    function measure() {
      const width = host.clientWidth, height = host.clientHeight;
      if (!width || !height) return;
      range = limits(pane, width, height);
      key = prefix + pane + (range.stacked ? ".stacked" : "");
      handle.setAttribute("aria-orientation", range.row ? "horizontal" : "vertical");
      handle.setAttribute("aria-valuemin", String(range.min));
      handle.setAttribute("aria-valuemax", String(range.max));
      if (range.stacked) host.dataset.stacked = "";
      else delete host.dataset.stacked;
      let value: string | null = null;
      try { value = localStorage.getItem(key); } catch { /* Use the default. */ }
      apply(value === null ? range.initial : Number(value) * (pane === "split" ? range.length : 1));
    }
    const axis = (e: PointerEvent) => range.row ? e.clientY : e.clientX;
    handle.onpointerdown = e => {
      if (e.button !== 0 || !range) return;
      handle.setPointerCapture(e.pointerId);
      drag = { origin: axis(e), size };
      handle.dataset.dragging = "";
    };
    handle.onpointermove = e => {
      if (drag) apply(drag.size + (axis(e) - drag.origin) * (range.reverse ? -1 : 1));
    };
    handle.onlostpointercapture = () => {
      if (drag) save();
      drag = undefined;
      delete handle.dataset.dragging;
    };
    handle.ondblclick = reset;
    handle.onkeydown = e => {
      const keys = range.row ? ["ArrowUp", "ArrowDown"] : ["ArrowLeft", "ArrowRight"];
      if (e.key === "Enter" || e.key === "Home") reset();
      else if (keys.includes(e.key)) {
        apply(size + (e.shiftKey ? 32 : 8) * ((e.key === keys[1]) !== range.reverse ? 1 : -1));
        save();
      } else return;
      e.preventDefault();
    };
    const observer = new ResizeObserver(measure);
    measure();
    observer.observe(host);
    window.addEventListener(resetEvent, measure);
    return () => {
      observer.disconnect();
      window.removeEventListener(resetEvent, measure);
      host.style.removeProperty(variable);
      handle.onpointerdown = handle.onpointermove = handle.onlostpointercapture = handle.ondblclick = handle.onkeydown = null;
    };
  }, [pane]);
  return <div ref={ref} role="separator" tabIndex={0} aria-label={labels[pane]}
    title={labels[pane] + " · Drag or use arrow keys · Double-click or Enter to reset"}
    className={"splitter resize-" + pane} />;
}
