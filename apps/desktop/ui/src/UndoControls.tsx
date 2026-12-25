import { useEffect, useEffectEvent, useRef } from "react";
import { Redo2, Undo2, X } from "lucide-react";
import { undoKey, type Undo } from "./undoStack";

export function UndoControls({ undo, redo, canUndo, canRedo, notice, dismiss }: Undo) {
  const ref = useRef<HTMLDivElement>(null);
  // A toolbar button loses focus once it is disabled, so also accept keys that
  // land on the page itself. A hidden tab or an open dialog never reacts.
  const key = useEffectEvent((e: KeyboardEvent) => {
    const command = undoKey(e);
    const root = ref.current?.closest(".floorplan");
    const target = e.target as Element;
    if (!command || !root || e.defaultPrevented || root.closest("[hidden]") || document.querySelector("dialog[open]")) return;
    if (!root.contains(target) &&
      !(target === document.body && document.querySelector(".workspace:not([hidden]) .floorplan") === root)) return;
    if (target.closest("input:not([type=checkbox]),textarea,select")) return;
    e.preventDefault();
    if (command === "undo") undo();
    else redo();
  });
  useEffect(() => {
    const listener = (e: KeyboardEvent) => key(e);
    document.addEventListener("keydown", listener);
    return () => document.removeEventListener("keydown", listener);
  }, []);
  return <div className="undo-controls" ref={ref}>
    <button type="button" title="Undo (Ctrl+Z)" disabled={!canUndo} onClick={undo}><Undo2 />Undo</button>
    <button type="button" title="Redo (Ctrl+Shift+Z or Ctrl+Y)" disabled={!canRedo} onClick={redo}><Redo2 />Redo</button>
    {notice && <span role="status">{notice}
      <button type="button" className="purple" aria-label={"Undo · " + notice} disabled={!canUndo} onClick={undo}>Undo</button>
      <button type="button" aria-label="Dismiss undo notice" onClick={dismiss}><X /></button>
    </span>}
  </div>;
}
