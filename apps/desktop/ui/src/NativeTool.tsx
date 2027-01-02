import { SquareArrowOutUpRight } from "lucide-react";
import { useEffect, useState } from "react";
import type { ExternalViewerLaunchOptions, ExternalViewerStatus } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { friendlyError } from "./friendlyError";

const labels = { vs_code: "Open in VS Code", xschem: "Edit in Xschem", magic: "Edit in Magic" };
// Share an installation check across all the file links in a diagnostics list.
const pending = new WeakMap<OpenHighwayClient, Promise<ExternalViewerStatus[]>>();

export function NativeTool({ client, viewer, path, options }: {
  client: OpenHighwayClient; viewer: keyof typeof labels; path: string; options: () => ExternalViewerLaunchOptions;
}) {
  const [status, setStatus] = useState<ExternalViewerStatus | null>();
  const [launching, setLaunching] = useState(false);
  const [message, report] = useState<{ path: string; text: string; error: boolean }>();
  useEffect(() => {
    let active = true;
    const check = pending.get(client) ?? client.checkExternalViewers().catch(() => []).finally(() => pending.delete(client));
    pending.set(client, check);
    check.then(result => { if (active) setStatus(result.find(s => s.viewer === viewer) ?? null); });
    return () => { active = false; };
  }, [client, viewer]);
  async function launch() {
    setLaunching(true);
    report(undefined);
    try {
      const result = await client.openExternalViewer(viewer, path, options());
      if (!result.launched) throw new Error("The viewer did not launch.");
      report({ path, text: (client.mode === "mock" ? "Simulated" : "Launched") + (result.command ? " · " + result.command : ""), error: false });
    } catch (e) {
      report({ path, text: friendlyError(e), error: true });
    } finally {
      setLaunching(false);
    }
  }
  return <>
    <button type="button" disabled={launching || !status?.available} onClick={launch}
      title={status?.hint || (status === undefined ? "Checking local installation…" : "Viewer availability could not be verified.")}>
      <SquareArrowOutUpRight size={14} />{labels[viewer]}
    </button>
    {message?.path === path && <small style={{ overflowWrap: "anywhere" }} className={message.error ? "amber" : "green"}
      role={message.error ? "alert" : "status"}>{message.text}</small>}
  </>;
}
