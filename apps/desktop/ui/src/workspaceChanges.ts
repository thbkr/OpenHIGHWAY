import { useContext, useEffect, useEffectEvent, useReducer, useRef } from "react";
import { PaneVisible } from "./Pane";
import { ConnectionError, HttpError, type OpenHighwayClient } from "./transport/client";

type Listener = (paths: ReadonlySet<string>) => void;
const listeners = new WeakMap<OpenHighwayClient, Set<Listener>>();

export function fileKey(path: string) {
  return path.replaceAll("\\", "/").replace(/^\.\//, "");
}

export function gone(e: unknown) {
  return e instanceof HttpError ? e.status === 404 : /not found|no such file|does not exist|cannot find|ENOENT/i.test(String(e));
}

// A failed connection or missing file is not evidence that a project needs repair.
export function brokenProjectFile(e: unknown) {
  if (gone(e) || e instanceof ConnectionError) return false;
  if (e instanceof HttpError && [400, 422].includes(e.status)) return true;
  return e instanceof SyntaxError || /json|parse|deserializ|merge conflict|invalid (project|execution target)|expected (an OpenHIGHWAY|value|ident)|missing field|invalid type|unexpected (token|end)|at line \d+ column/i.test(String(e));
}

export function matchesPath(paths: ReadonlySet<string>, target: string) {
  const name = fileKey(target);
  if (!name) return false;
  if (paths.has(name)) return true;
  const absolute = /^(?:\/|[a-z]:\/)/i;
  for (const path of paths) {
    const key = fileKey(path);
    if (key === name) return true;
    if (absolute.test(key) === absolute.test(name)) continue;
    if (absolute.test(name) ? name.endsWith("/" + key) : key.endsWith("/" + name)) return true;
  }
  return false;
}

export function affectsWorkspaceTree(paths: ReadonlySet<string>) {
  for (const path of paths) {
    if (!fileKey(path).split("/").includes(".openhighway-work")) return true;
  }
  return false;
}

// Fan out the existing flow stream without opening a socket per editor or rerendering every pane.
export function filesChanged(client: OpenHighwayClient, paths: string[]) {
  const changed = new Set(paths.map(fileKey));
  if (changed.size) listeners.get(client)?.forEach(notify => notify(changed));
}

export function useWorkspaceChanges(client: OpenHighwayClient, listener: Listener) {
  const notify = useEffectEvent(listener);
  useEffect(() => {
    const group = listeners.get(client) ?? new Set<Listener>();
    listeners.set(client, group);
    group.add(notify);
    return () => { group.delete(notify); };
  }, [client]);
}

// Reload right away while on screen. A hidden pane defers all its changes to one reload when revealed.
function useFileWatch(client: OpenHighwayClient, path: string, onReload: () => void) {
  const visible = useContext(PaneVisible);
  const pending = useRef(false);
  const reload = useEffectEvent(onReload);
  useWorkspaceChanges(client, paths => {
    if (!paths.has(fileKey(path))) return;
    if (visible) reload();
    else pending.current = true;
  });
  useEffect(() => {
    if (visible && pending.current) {
      pending.current = false;
      reload();
    }
  }, [visible]);
}

export function useFileRevision(client: OpenHighwayClient, path: string) {
  const [revision, reload] = useReducer((n: number) => n + 1, 0);
  useFileWatch(client, path, reload);
  return revision;
}

/** Watches a file without rendering anything, so a tab switch does not re-render the view beside it. */
export function FileWatcher({ client, path, onReload }: {
  client: OpenHighwayClient; path: string; onReload: () => void;
}) {
  useFileWatch(client, path, onReload);
  return null;
}
