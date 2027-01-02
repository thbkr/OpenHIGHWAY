import { discardViews, recreateViews, type ImportedViews } from "./macroImport";
import { fieldEditState } from "./desktopInput";
import type { OpenHighwayClient } from "./transport/client";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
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

// Only the slices these editors own. Undo must never revert Flow Config, a source
// list or an execution target edited elsewhere in the meantime.
type Stub = { path: string; index: number };
type Slice = Pick<ProjectManifest, "macros" | "floorplan"> & {
  addStubs?: Stub[]; removeStubs?: Stub[];
  views?: ImportedViews[];
  deleted?: Promise<ImportedViews[]>;
};

const slice = ({ macros, floorplan }: ProjectManifest): Slice => ({ macros, floorplan });

export function beforeEdit(project: ProjectManifest, next: ProjectManifest): Slice {
  const before = slice(project);
  if (project.source_files !== next.source_files) {
    const missing = (from: string[], to: string[]) => from.flatMap((path, index) =>
      /\.bb\.v$/i.test(path) && !to.includes(path) ? [{ path, index }] : []);
    before.addStubs = missing(project.source_files, next.source_files);
    before.removeStubs = missing(next.source_files, project.source_files);
  }
  return before;
}

export function restore(project: ProjectManifest, { macros, floorplan, addStubs, removeStubs }: Slice): ProjectManifest {
  let sources = project.source_files;
  if (removeStubs?.length) sources = sources.filter(path => !removeStubs.some(stub => stub.path === path));
  if (addStubs?.length) {
    sources = [...sources];
    for (const { path, index } of addStubs) if (!sources.includes(path)) sources.splice(index, 0, path);
  }
  return { ...project, macros, floorplan, source_files: sources };
}

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

export type Undo = ReturnType<typeof useUndo>;

/** Undo history for the floorplan and padring editors. */
export function useUndo(project: ProjectManifest, update: (project: ProjectManifest) => void, locked: boolean,
  client: OpenHighwayClient, report: (message: string) => void) {
  const [history, setHistory] = useState<History<Slice>>(emptyHistory);
  const [removal, notify] = useState<{ message: string; history: History<Slice> }>();
  const pending = useRef(false);
  const revision = useRef(0);
  useLayoutEffect(() => () => { revision.current++; }, [project, history, locked]);
  // Typing in one field is a single step. A pause or another field starts a new one.
  const typing = useRef<{ focus: object; at: number; past: Slice[] } | null>(null);
  const scope = JSON.stringify([project.id, project.backend_id]);
  const previous = useRef(scope);
  useEffect(() => {
    if (previous.current === scope) return;
    previous.current = scope;
    typing.current = null;
    setHistory(emptyHistory);
    notify(undefined);
  }, [scope]);

  /** Apply an edit. A removal passes a notice, which offers an immediate Undo. A held key continues the last step. */
  function edit(next: ProjectManifest, removed = "", held = false, views?: ImportedViews[]) {
    if (!same(slice(project), slice(next))) {
      const before = beforeEdit(project, next);
      if (views?.length) before.views = views;
      const field = document.activeElement;
      const text = !removed && !views && field?.matches("input:not([type=checkbox]),textarea")
        ? fieldEditState(field) : undefined;
      const previousEdit = text && typing.current?.focus === text.focus ? typing.current : null;
      const now = Date.now();
      if (removed) {
        // Keep the removal's own undo target while later typing advances the toolbar history.
        const recorded = record(history, before);
        setHistory(recorded);
        notify({ message: removed, history: recorded });
        typing.current = null;
      } else if (text?.restored && previousEdit) {
        // Native undo already reverted this field, including any paused typing steps.
        setHistory({ past: previousEdit.past, future: [] });
        typing.current = null;
      } else {
        const merge = !before.views && history.past.length > 0 &&
          (held || (previousEdit && now - previousEdit.at < 1000));
        typing.current = text ? { focus: text.focus, at: now, past: previousEdit?.past ?? history.past } : null;
        if (!merge) setHistory(prev => record(prev, before));
        else setHistory(prev => ({ ...prev, future: [] }));
      }
      if (!removed && !text) notify(undefined);
    }
    update(next);
  }
  async function move(forward: boolean, stack = history) {
    if (locked || pending.current) return;
    const target = (forward ? stack.future : stack.past).at(-1);
    if (!target) return;
    // Undo is immediate. Only Redo waits for cleanup and reimports deleted bytes
    // before publishing any paths. Ignore a late completion after another edit.
    if (forward && target.deleted) {
      pending.current = true;
      const start = revision.current;
      try {
        const deleted = await target.deleted;
        if (start !== revision.current) return;
        await recreateViews(client, deleted);
      } catch {
        if (start === revision.current) report("Cannot redo macro replacement. Check the original view files and try again.");
        return;
      } finally { pending.current = false; }
      if (start !== revision.current) return;
    }
    const restored = restore(project, target);
    const inverse: Slice = { ...slice(project), addStubs: target.removeStubs, removeStubs: target.addStubs, views: target.views };
    if (!forward && target.views) inverse.deleted = discardViews(client, restored, target.views);
    const next = step(stack, inverse, forward);
    if (!next) return;
    typing.current = null;
    setHistory(next.history);
    notify(undefined);
    update(restored);
  }
  return {
    replaceViews: (next: ProjectManifest, views: ImportedViews[]) => edit(next, "", false, views),
    edit, notice: removal?.message ?? "", dismiss: () => notify(undefined),
    undoNotice: () => removal && move(false, removal.history),
    undo: () => move(false), redo: () => move(true),
    canUndo: !locked && history.past.length > 0, canRedo: !locked && history.future.length > 0,
  };
}
