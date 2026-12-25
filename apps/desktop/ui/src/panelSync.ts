import type { JobNotice } from "./JobNotice";
import type { LecState } from "./useLec";
import type { PhysicalCommand, PhysicalState } from "./useSignoff";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { DetachedPanelKind, FlowNode, LecTargetStage, LogLine, LvsResult, SignoffOverlayMarker, OpenedProject, ProjectManifest, RunMetrics } from "./contracts/protocol";
import type { SourceLocation } from "./Sources";

export type Context = OpenedProject & {
  saved: ProjectManifest;
  review?: string;
  stage?: string;
  artifact?: string;
  waveform?: string;
  active: boolean;
  metrics?: RunMetrics;
  nodes: FlowNode[];
  lec: LecState;
  lvsBusy: boolean;
  physical?: PhysicalState;
  lvs?: LvsResult;
  lvsNotice?: JobNotice;
  lvsCancelling?: boolean;
};

export type Action =
  | { type: "lec"; stage: LecTargetStage | "cancel" }
  | { type: "physical"; command: PhysicalCommand }
  | { type: "dock"; panel: DetachedPanelKind }
  | { type: "show"; name: string; location?: SourceLocation }
  | { type: "edit"; project: ProjectManifest; saved?: ProjectManifest }
  | { type: "probe"; marker: SignoffOverlayMarker }
  | { type: "review"; id?: string }
  | { type: "layout" | "waveforms"; doc: string }
  | { type: "runLvs" | "cancelLvs" }
  | { type: "clear" | "unfilter" };

type Message = { id: string; owner?: string } & (
  { type: "hello" } | { type: "context"; value: Context } |
  { type: "logs"; offset: number; lines: LogLine[]; verification: boolean } | { type: "action"; action: Action }
);

export const channelName = "openhighway-sync";
export function logOffset(previous: LogLine[], lines: LogLine[]) {
  return previous.length && lines[previous.length - 1] === previous.at(-1) ? previous.length : 0;
}

// A detached window follows one main window, even across project switches.
// The native/WS subscription remains active when no opener is available.
export function usePanelLink(detached: boolean, context: Context, logs: LogLine[], verification: boolean,
  receive: (value: Context) => void, dispatch: (action: Action) => void) {
  const [remote, setRemote] = useState<{ lines: LogLine[]; verification: boolean }>();
  const channel = useRef<BroadcastChannel | undefined>(undefined);
  const owner = useRef<string | undefined>(undefined);
  const state = useRef({ context, logs, verification, receive, dispatch });
  useLayoutEffect(() => { state.current = { context, logs, verification, receive, dispatch }; });
  useEffect(() => {
    if (typeof BroadcastChannel === "undefined") return;
    const port = new BroadcastChannel(channelName);
    channel.current = port;
    if (!detached) owner.current = crypto.randomUUID?.() ?? String(Math.random());
    function hello() {
      port.postMessage({ type: "hello", id: state.current.context.project.id, owner: owner.current });
    }
    port.onmessage = ({ data }: MessageEvent<Message>) => {
      const current = state.current;
      const id = current.context.project.id;
      if (data.owner && owner.current && data.owner !== owner.current) return;
      if (!data.owner && data.id && data.id !== id) return;
      if (detached) {
        if (!owner.current && data.id !== id) return;
        if (data.type === "context") {
          owner.current = data.owner;
          current.receive(data.value);
        } else if (data.type === "logs") {
          setRemote(prev => ({
            lines: data.offset ? [...(prev?.lines ?? []).slice(0, data.offset), ...data.lines] : data.lines,
            verification: data.verification,
          }));
        }
      } else if (data.type === "hello") {
        port.postMessage({ id, owner: owner.current, type: "context", value: current.context });
        port.postMessage({ id, owner: owner.current, type: "logs", lines: current.logs, verification: current.verification, offset: 0 });
      } else if (data.type === "action" && data.id === id) current.dispatch(data.action);
    };
    if (detached) hello();
    return () => { port.close(); channel.current = undefined; };
  }, [detached]);

  const id = context.project.id;
  useEffect(() => {
    if (!detached) channel.current?.postMessage({ id, owner: owner.current, type: "context", value: context });
  }, [detached, id, context]);
  const previous = useRef<LogLine[]>([]);
  useEffect(() => {
    if (detached) return;
    const offset = logOffset(previous.current, logs);
    channel.current?.postMessage({ id, owner: owner.current, type: "logs", lines: logs.slice(offset), verification, offset });
    previous.current = logs;
  }, [detached, id, logs, verification]);
  function send(action: Action) {
    channel.current?.postMessage({ id, owner: owner.current, type: "action", action });
  }
  return { remote, send };
}
