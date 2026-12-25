import { useEffect, useRef, useState } from "react";
import type { ProjectManifest } from "./contracts/protocol";

export type History<T> = { past: T[]; future: T[] };
export const emptyHistory = { past: [], future: [] };
const limit = 100;

export function record<T>({ past }: History<T>, before: T): History<T> {
  return { past: [...past, before].slice(-limit), future: [] };
}

/** Step back or forward. Returns undefined when there is nothing to restore. */
export function step<T>({ past, future }: History<T>, current: T, forward: boolean) {
  const from = forward ? future : past;
  const value = from.at(-1);
  if (value === undefined) return;
  const rest = from.slice(0, -1);
  return { value, history: forward
    ? { past: [...past, current], future: rest }
    : { past: rest, future: [...future, current] } };
}

/** Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y. Text fields keep their native undo. */
export function undoKey(e: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "shiftKey" | "altKey">) {
  if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
  const key = e.key.toLowerCase();
  if (key === "z") return e.shiftKey ? "redo" : "undo";
  if (key === "y" && !e.shiftKey) return "redo";
}

// Only the slices these editors change. Undo must never revert a source list or
// an execution target edited elsewhere in the meantime.
type Slice = Pick<ProjectManifest, "macros" | "floorplan"> & { bounds: Record<string, unknown> };
const boundKeys = ["die_area", "core_area", "DIE_AREA", "CORE_AREA"];

function slice(project: ProjectManifest): Slice {
  return { macros: project.macros, floorplan: project.floorplan,
    bounds: Object.fromEntries(boundKeys.filter(k => k in project.config).map(k => [k, project.config[k]])) };
}

export function restore(project: ProjectManifest, { macros, floorplan, bounds }: Slice): ProjectManifest {
  const config = { ...project.config };
  for (const key of boundKeys) {
    if (key in bounds) config[key] = bounds[key];
    else delete config[key];
  }
  return { ...project, macros, floorplan, config };
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

export type Undo = ReturnType<typeof useUndo>;

/** Undo history for the floorplan and padring editors. */
export function useUndo(project: ProjectManifest, update: (project: ProjectManifest) => void, locked: boolean) {
  const [history, setHistory] = useState<History<Slice>>(emptyHistory);
  const [notice, notify] = useState("");
  // Typing in one field is a single step. A pause or another field starts a new one.
  const typing = useRef<{ field: EventTarget | null; at: number }>({ field: null, at: 0 });
  const scope = JSON.stringify([project.id, project.backend_id]);
  const previous = useRef(scope);
  useEffect(() => {
    if (previous.current === scope) return;
    previous.current = scope;
    setHistory(emptyHistory);
    notify("");
  }, [scope]);

  /** Apply an edit. A removal passes a notice, which offers an immediate Undo. */
  function edit(next: ProjectManifest, removed = "") {
    const before = slice(project);
    if (!same(before, slice(next))) {
      const field = document.activeElement;
      const text = !removed && field?.matches("input:not([type=checkbox]),textarea") ? field : null;
      const now = Date.now();
      const merge = !!text && typing.current.field === text && now - typing.current.at < 1000 && history.past.length > 0;
      typing.current = { field: text, at: now };
      if (!merge) setHistory(prev => record(prev, before));
      else setHistory(prev => ({ ...prev, future: [] }));
      notify(removed);
    }
    update(next);
  }
  function move(forward: boolean) {
    if (locked) return;
    const next = step(history, slice(project), forward);
    if (!next) return;
    typing.current = { field: null, at: 0 };
    setHistory(next.history);
    notify("");
    update(restore(project, next.value));
  }
  return {
    edit, notice, dismiss: () => notify(""),
    undo: () => move(false), redo: () => move(true),
    canUndo: !locked && history.past.length > 0, canRedo: !locked && history.future.length > 0,
  };
}
