import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Window as TauriWindow } from "@tauri-apps/api/window";
import { confirmAction } from "./confirmAction";

export function leaveWarning(action: string, projectDirty: boolean, sourceDirty: boolean, jobs: string[]) {
  const losses = [];
  if (projectDirty) losses.push("unsaved project changes");
  if (sourceDirty) losses.push("unsaved source edits");
  const warnings = [];
  if (losses.length) warnings.push("You will lose " + losses.join(" and ") + ".");
  if (jobs.length) {
    const effect = action.startsWith("Quit") ? "Quitting OpenHIGHWAY will cancel" :
      action.startsWith("Close") ? "Closing OpenHIGHWAY will cancel" : "You will stop monitoring";
    warnings.push(effect + " running jobs: " + jobs.join(", ") + ".");
  }
  return warnings.length ? [...warnings, action + " anyway?"].join("\n") : "";
}

type Warning = (action: string) => string;
type Report = (error: unknown) => void;

// Only the main webview subscribes. An app event can target the webview window or the whole app.
export function guardDesktop(warning: Warning, report: Report) {
  let active = true;
  let stop: (() => void) | undefined;
  void import("@tauri-apps/api/window").then(({ getCurrentWindow }) => {
    if (active) stop = guardClose(getCurrentWindow(), warning, report, { listen, invoke });
  }).catch(report);
  return () => { active = false; stop?.(); };
}

// Register once. Read the latest edits and jobs at the time of the close request.
export function guardClose(win: Pick<TauriWindow, "onCloseRequested" | "destroy">,
  warning: Warning, report: Report, app?: { listen: typeof listen; invoke: typeof invoke }) {
  let active = true;
  let closing = false;
  async function request(preventClose?: () => void) {
    if (!active) return;
    const message = warning(preventClose ? "Close OpenHIGHWAY" : "Quit OpenHIGHWAY");
    if (preventClose && !message && !closing) return;
    preventClose?.();
    if (closing) return;
    closing = true;
    try {
      if (message && !await confirmAction(message)) return;
      if (!active) return;
      if (preventClose) await win.destroy();
      else await app?.invoke("confirm_app_quit");
    } catch (error) {
      report(error);
    } finally {
      closing = false;
    }
  }
  const subscriptions = [win.onCloseRequested(event => request(() => event.preventDefault()))];
  if (app) subscriptions.push(app.listen("openhighway://quit-requested", () => request()));
  for (const subscription of subscriptions) void subscription.catch(report);
  return () => {
    active = false;
    for (const subscription of subscriptions) void subscription.then(unlisten => unlisten(), () => {});
  };
}

export async function closeNativePanel(win: Pick<TauriWindow, "hide" | "close">) {
  await win.hide().catch(() => {});
  await win.close();
}

// Give WebKit time to finish compositing the detached view before closing it.
export function createDockBack() {
  let docking = false;
  return async (send: () => void, quiesce: (hidden: boolean) => void, close: () => Promise<void>) => {
    if (docking) return;
    docking = true;
    try {
      send();
      quiesce(true);
      await new Promise(resolve => setTimeout(resolve, 70));
      await close();
    } catch (error) {
      docking = false;
      quiesce(false);
      throw error;
    }
  };
}
