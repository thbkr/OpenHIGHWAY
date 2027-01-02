import type { PowerInputs } from "./powerModel";
import type { PowerState } from "./useDynamicPower";
import type { ExtraDraft, NumberDrafts } from "./configMap";
import type { JobNotice } from "./JobNotice";
import type { LecOptions, LecState } from "./useLec";
import type { PhysicalCommand, PhysicalState } from "./useSignoff";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { DetachedPanelKind, FlowNode, LecTargetStage, LogLine, LvsResult, MixedSignalCosimResult, SignoffOverlayMarker, OpenedProject, ProjectManifest, RunMetrics } from "./contracts/protocol";
import type { PathTarget } from "./schematicModel";
import type { SourceLocation } from "./Sources";

export type Context = OpenedProject & {
  saved: ProjectManifest;
  /** The project that Save As copied into this one. */
  copyOf?: string;
  /** Came from project.json, which can be an export of another project here. */
  imported?: boolean;
  review?: string;
  stage?: string;
  artifact?: string;
  waveform?: string;
  active: boolean;
  metrics?: RunMetrics;
  nodes: FlowNode[];
  lec: LecState;
  power?: PowerState;
  extraDraft?: ExtraDraft;
  numbers: NumberDrafts;
  brokenProject?: string;
  lvsBusy: boolean;
  physical?: PhysicalState;
  lvs?: LvsResult;
  cosim?: MixedSignalCosimResult;
  lvsNotice?: JobNotice;
  lvsCancelling?: boolean;
};

export type Action =
  | { type: "power"; input: PowerInputs | "cancel" }
  | { type: "dynamicMap" }
  | { type: "numbers"; drafts: NumberDrafts }
  | { type: "extraDraft"; draft?: ExtraDraft }
  | { type: "lec"; stage: LecTargetStage | "cancel"; options?: LecOptions }
  | { type: "physical"; command: PhysicalCommand }
  | { type: "dock"; panel: DetachedPanelKind }
  | { type: "open_panel"; panel: string; field?: string | null }
  | { type: "show"; name: string; location?: SourceLocation; configKey?: string; cosim?: boolean; plotNet?: string; corner?: string }
  | { type: "cosim"; result?: MixedSignalCosimResult }
  | { type: "edit"; project: ProjectManifest }
  | { type: "checkProject"; path: string }
  | { type: "saved" | "reloaded"; project: ProjectManifest; path: string; fileHash?: string | null }
  | { type: "probe"; marker: SignoffOverlayMarker }
  | { type: "schematic"; path: PathTarget }
  | { type: "review"; id?: string }
  | { type: "layout" | "waveforms"; doc: string }
  | { type: "runLvs" | "cancelLvs" }
  | { type: "clear" | "unclear" | "unfilter" };

type Acknowledgements = Record<string, number>;
type Message = { id: string; owner?: string } & (
  { type: "hello" } | { type: "started" } | { type: "context"; value: Context; revision: number; acknowledged: Acknowledgements } |
  { type: "logs"; offset: number; lines: LogLine[]; verification: boolean; cleared: boolean } |
  { type: "action"; action: Action; request?: { window: string; sequence: number } } |
  { type: "file_saved"; path: string; content: string } |
  { type: "project_saved"; projectPath: string; project: ProjectManifest; fileHash?: string | null } |
  { type: "draft"; window: string; path?: string } |
  { type: "save_drafts"; request: string } |
  { type: "drafts_saved"; request: string; window: string; error?: string }
);

/** What the other windows need from this one. */
export type WindowPeer = {
  fileSaved: (path: string, content: string) => void;
  projectSaved: (path: string, project: ProjectManifest, fileHash?: string | null) => void;
  /** Rejects when the draft is still unsaved. */
  saveDraft: () => Promise<void>;
};

export const channelName = "openhighway-sync";
export function logOffset(previous: LogLine[], lines: LogLine[]) {
  return previous.length && lines[previous.length - 1] === previous.at(-1) ? previous.length : 0;
}

const uuid = () => crypto.randomUUID?.() ?? String(Math.random());

type MainWindow = Window & { openHighwayOwner?: string };
const ownerKey = "openhighway.owner";
/** Name this main window for the panels it opens. It keeps the ID when it is reloaded. */
export function claimOwner() {
  const main = window as MainWindow;
  if (main.openHighwayOwner) return;
  // A duplicated tab gets a copy of the storage. It must not find the ID of a window that is still open,
  // so the ID is stored only while no page is there to use it.
  function take() {
    try {
      const id = sessionStorage.getItem(ownerKey);
      sessionStorage.removeItem(ownerKey);
      return id;
    } catch { return null; } // Without storage, a reloaded window gets a new ID.
  }
  const id = main.openHighwayOwner = take() ?? uuid();
  window.addEventListener("pagehide", () => {
    try { sessionStorage.setItem(ownerKey, id); } catch { /* See take. */ }
  });
  // The browser can bring this page back without loading it again.
  window.addEventListener("pageshow", take);
}
/** The owner ID of the main window that opened this panel. Unknown for native panels, and once that window is closed. */
export function openingOwner() {
  try { return (window.opener as MainWindow | null)?.openHighwayOwner; }
  catch { return; } // The opener shows another site now.
}

/** One detached window follows one owner's revisions, even across project switches. */
export function createPanelOrder() {
  let sequence = 0;
  let pendingProject: string | undefined;
  let lastRevision = 0;
  return {
    sent(id: string) {
      pendingProject = id;
      return ++sequence;
    },
    accept(id: string, revision: number, acknowledged = 0) {
      if (revision <= lastRevision) return false;
      lastRevision = revision;
      if (pendingProject === id && acknowledged < sequence) return false;
      pendingProject = undefined;
      return true;
    },
    /** The main window counts from the start again. Tells whether it never confirmed the last edit. */
    restart() {
      lastRevision = 0;
      return pendingProject !== undefined;
    },
  };
}

// A detached window follows the main window that opened it, even across project switches.
// It stays with that window after a reload. If the window is unknown, it follows the first one that answers for its project.
// The native/WS subscription remains active when no opener is available.
export function usePanelLink(detached: boolean, context: Context, logs: LogLine[], verification: boolean, cleared: boolean,
  receive: (value: Context) => void, dispatch: (action: Action) => void, draft: string | undefined, peer: WindowPeer) {
  const [remote, setRemote] = useState<{ lines: LogLine[]; verification: boolean; cleared: boolean }>();
  const channel = useRef<BroadcastChannel | undefined>(undefined);
  const owner = useRef<string | undefined>(undefined);
  // Unsaved source files in the other windows of this project, by window.
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const self = useRef("");
  const [order] = useState(createPanelOrder);
  const earlyEdit = useRef<ProjectManifest | undefined>(undefined);
  const lastRequest = useRef<{ id: string; action: Action } | undefined>(undefined);
  const revision = useRef(0);
  // Batch acknowledgements with dispatch. A hello before React commits must still see the old pair.
  const [acknowledged, acknowledge] = useState<Acknowledgements>({});
  const replies = useRef(new Map<string, (window: string, error?: string) => void>());
  const state = useRef({ context, acknowledged, logs, verification, cleared, receive, dispatch, draft, peer });
  useLayoutEffect(() => { state.current = { context, acknowledged, logs, verification, cleared, receive, dispatch, draft, peer }; });
  function postContext() {
    const { context, acknowledged } = state.current;
    channel.current?.postMessage({ id: context.project.id, owner: owner.current, type: "context", value: context,
      revision: ++revision.current, acknowledged });
  }
  useEffect(() => {
    if (typeof BroadcastChannel === "undefined") return;
    const port = new BroadcastChannel(channelName);
    channel.current = port;
    owner.current = detached ? openingOwner() : (window as MainWindow).openHighwayOwner;
    self.current = uuid();
    function postDraft(path = state.current.draft) {
      port.postMessage({ type: "draft", id: state.current.context.project.id, owner: owner.current, window: self.current, path });
    }
    function hello() {
      port.postMessage({ type: "hello", id: state.current.context.project.id, owner: owner.current });
    }
    port.onmessage = ({ data }: MessageEvent<Message>) => {
      const current = state.current;
      const id = current.context.project.id;
      // Workspace paths mean the same file in every window, whichever project it shows.
      if (data.type === "file_saved") return current.peer.fileSaved(data.path, data.content);
      if (data.type === "project_saved") return current.peer.projectSaved(data.projectPath, data.project, data.fileHash);
      if (data.owner && owner.current && data.owner !== owner.current) return;
      if (!data.owner && data.id && data.id !== id) return;
      if (detached && !owner.current && data.id !== id) return;
      if (data.type === "draft") {
        const { window: from, path } = data;
        return setDrafts(({ [from]: _, ...rest }) => path ? { ...rest, [from]: path } : rest);
      }
      if (data.type === "save_drafts") {
        if (!current.draft) return;
        const reply = (error?: string) => port.postMessage({
          type: "drafts_saved", id, owner: owner.current, request: data.request, window: self.current, error });
        current.peer.saveDraft().then(() => reply(), e => reply(e instanceof Error ? e.message : String(e)));
        return;
      }
      if (data.type === "drafts_saved") {
        // The window clears its draft only after it renders again. The job that waits for this reply must not ask twice.
        if (!data.error) setDrafts(({ [data.window]: _, ...rest }) => rest);
        return replies.current.get(data.request)?.(data.window, data.error);
      }
      if (data.type === "started") {
        if (!detached || data.owner !== owner.current) return;
        // The main window was reloaded. It missed an edit made meanwhile, and does not know the draft of this window.
        if (order.restart() && lastRequest.current) request(lastRequest.current.id, lastRequest.current.action);
        if (current.draft) postDraft();
        return;
      }
      if (data.type === "hello" && current.draft) postDraft();
      if (detached) {
        if (data.type === "context") {
          owner.current = data.owner;
          if (earlyEdit.current) {
            const project = earlyEdit.current;
            earlyEdit.current = undefined;
            if (project.id === data.id) send({ type: "edit", project });
          }
          if (!order.accept(data.id, data.revision, data.acknowledged[self.current])) return;
          current.receive(data.value);
        } else if (data.type === "logs") {
          setRemote(prev => ({
            lines: data.offset ? [...(prev?.lines ?? []).slice(0, data.offset), ...data.lines] : data.lines,
            verification: data.verification, cleared: data.cleared,
          }));
        }
      } else if (data.type === "hello") {
        postContext();
        port.postMessage({ id, owner: owner.current, type: "logs", lines: current.logs, verification: current.verification,
          cleared: current.cleared, offset: 0 });
      } else if (data.type === "action" && data.id === id) {
        current.dispatch(data.action);
        const request = data.request;
        // Even a locked main window must answer with its authoritative settings.
        if (request) acknowledge(prev => ({
          ...prev, [request.window]: Math.max(prev[request.window] ?? 0, request.sequence),
        }));
      }
    };
    const leave = () => { if (state.current.draft) postDraft(""); };
    window.addEventListener("pagehide", leave);
    if (detached) hello();
    else port.postMessage({ type: "started", id: state.current.context.project.id, owner: owner.current });
    return () => {
      // Docking suspends this effect before pagehide can clear the panel’s draft.
      leave();
      window.removeEventListener("pagehide", leave);
      port.close();
      channel.current = undefined;
    };
  }, [detached]);

  const id = context.project.id;
  useEffect(() => {
    if (!detached) postContext();
  }, [detached, context, acknowledged]);
  useEffect(() => {
    channel.current?.postMessage({ type: "draft", id, owner: owner.current, window: self.current, path: draft });
  }, [id, draft]);
  const previous = useRef<LogLine[]>([]);
  useEffect(() => {
    if (detached) return;
    const offset = logOffset(previous.current, logs);
    channel.current?.postMessage({ id, owner: owner.current, type: "logs", lines: logs.slice(offset), verification, cleared, offset });
    previous.current = logs;
  }, [detached, id, logs, verification, cleared]);
  /** Send a change that the main window has to confirm before its own state counts here again. */
  function request(id: string, action: Action) {
    lastRequest.current = { id, action };
    channel.current?.postMessage({ id, owner: owner.current, type: "action", action,
      request: { window: self.current, sequence: order.sent(id) } });
  }
  function send(action: Action) {
    // The event stream can connect before hello identifies the main window.
    if (action.type === "edit" && !owner.current) {
      earlyEdit.current = action.project;
      return;
    }
    if (action.type === "edit") request(action.project.id, action);
    else if (action.type === "saved" || action.type === "reloaded") request(id, action);
    else channel.current?.postMessage({ id, owner: owner.current, type: "action", action });
  }
  function fileSaved(path: string, content: string) {
    channel.current?.postMessage({ type: "file_saved", id, path, content });
  }
  function projectSaved(projectPath: string, project: ProjectManifest, fileHash?: string | null) {
    channel.current?.postMessage({ type: "project_saved", id: project.id, projectPath, project, fileHash });
  }
  /** Ask the other windows to save their drafts. Rejects with the first problem. */
  function saveDrafts() {
    const waiting = new Set(Object.keys(drafts));
    if (!waiting.size) return Promise.resolve();
    const request = uuid();
    return new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => finish("Another window did not save " + Object.values(drafts).join(", ") +
        ". Save it there, or run without saving."), 8000);
      function finish(error?: string) {
        clearTimeout(timer);
        replies.current.delete(request);
        if (error) reject(new Error(error));
        else resolve();
      }
      replies.current.set(request, (from, error) => {
        waiting.delete(from);
        if (error) finish(error);
        else if (!waiting.size) finish();
      });
      channel.current?.postMessage({ type: "save_drafts", id, owner: owner.current, request });
    });
  }
  return { remote, send, fileSaved, projectSaved, drafts: Object.values(drafts), saveDrafts };
}
