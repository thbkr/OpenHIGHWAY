import { useLayoutEffect, useState, type RefObject } from "react";
import type { SignoffOverlayMarker } from "./contracts/protocol";
import { cellTarget, violationTarget, type Bounds, type Target } from "./layout3dCamera";
import "./layout3d.css";

type Mode = "2D" | "Split" | "3D";
const roomy = (node: HTMLElement) => matchMedia("(min-width: 1040px)").matches && node.clientWidth >= 740;

/** With a cell, the viewer opens in 3D right there. */
export function useLayoutMode(host: RefObject<HTMLDivElement | null>, die: Bounds, viewport: () => Bounds | undefined, cell?: SignoffOverlayMarker) {
  const [mode, change] = useState<Mode>(cell ? "3D" : "2D");
  const [wide, allowSplit] = useState(false);
  const [target, aim] = useState<Target>(() => cell ? cellTarget(cell, die) : {});
  useLayoutEffect(() => {
    const node = host.current!;
    if (cell && roomy(node)) change("Split");
    const media = matchMedia("(min-width: 1040px)");
    const check = () => {
      if (!node.clientWidth) return;
      const available = roomy(node);
      allowSplit(available);
      if (!available) change(old => old === "Split" ? "3D" : old);
    };
    const observer = new ResizeObserver(check);
    observer.observe(node);
    media.addEventListener("change", check);
    check();
    return () => { observer.disconnect(); media.removeEventListener("change", check); };
  }, [host]);
  function jump(marker: SignoffOverlayMarker, isCell = false) {
    aim((isCell ? cellTarget : violationTarget)(marker, die));
    change(wide ? "Split" : "3D");
  }
  function sync(next: Mode) {
    aim({ roi: viewport() });
    change(next);
  }
  const controls = (inStack = false) => <div className="layout-modes" role="group" aria-label="Layout view">
    {(["2D", "Split", "3D"] as const).map(next => (next !== "Split" || wide) &&
      <button key={next} aria-pressed={next === mode} onClick={() =>
        mode === "2D" && next !== mode ? sync(next) : change(next)}>{next}</button>)}
    {!inStack && <button className="sync-roi" onClick={() => sync(mode === "Split" ? mode : "3D")}>
      {mode === "Split" ? "Sync 2D → 3D" : "View in 3D"}
    </button>}
  </div>;
  return { mode, target, aim, jump, controls };
}
