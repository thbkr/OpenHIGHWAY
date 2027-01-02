import { useLayoutEffect, useState, type RefObject } from "react";
import type { SignoffOverlayMarker } from "./contracts/protocol";
import { violationTarget, type Bounds, type Target } from "./layout3dCamera";
import "./layout3d.css";

type Mode = "2D" | "Split" | "3D";

export function useLayoutMode(host: RefObject<HTMLDivElement | null>, die: Bounds, viewport: () => Bounds | undefined) {
  const [mode, change] = useState<Mode>("2D");
  const [wide, allowSplit] = useState(false);
  const [target, aim] = useState<Target>({});
  useLayoutEffect(() => {
    const node = host.current!;
    const media = matchMedia("(min-width: 1040px)");
    const check = () => {
      if (!node.clientWidth) return;
      const available = media.matches && node.clientWidth >= 740;
      allowSplit(available);
      if (!available) change(old => old === "Split" ? "3D" : old);
    };
    const observer = new ResizeObserver(check);
    observer.observe(node);
    media.addEventListener("change", check);
    check();
    return () => { observer.disconnect(); media.removeEventListener("change", check); };
  }, [host]);
  function jump(marker: SignoffOverlayMarker) {
    aim(violationTarget(marker, die));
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
