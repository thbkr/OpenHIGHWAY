import type { DetachedPanelKind, DetachedWindowInfo, OpenDetachedWindowRequest } from "./contracts/protocol";

export const panelNames = {
  sources: "Sources", config: "Flow Config", dashboard: "PPA & Timing", layout: "Layout",
  waveforms: "Waveforms", sweep: "Sweep", logs: "Logs",
} satisfies Record<DetachedPanelKind, string>;

export function readWindow(search: string) {
  const params = new URLSearchParams(search);
  const panel = params.get("detached");
  if (!panel || !Object.hasOwn(panelNames, panel)) return;
  return {
    panel: panel as DetachedPanelKind, projectId: params.get("projectId"), path: params.get("projectPath"),
    doc: params.get("doc") || undefined,
  };
}

export function windowTitle(project: string, dirty: boolean, panel?: DetachedPanelKind, status?: string) {
  if (panel) return panelNames[panel] + " — " + project;
  return (status ? status + " · " : "") + project + (dirty ? "*" : "") + " — OpenHIGHWAY";
}

export async function popup(req: OpenDetachedWindowRequest, mode: "http" | "mock"): Promise<DetachedWindowInfo> {
  const params = new URLSearchParams({ detached: req.panel });
  if (req.project_id) params.set("projectId", req.project_id);
  if (req.project_path) params.set("projectPath", req.project_path);
  if (req.document_id) params.set("doc", req.document_id);
  params.set("mode", mode);
  const child = window.open("?" + params, "openhighway-panel-" + req.panel,
    "popup,width=" + (req.width ?? 1180) + ",height=" + (req.height ?? 780));
  if (!child) throw new Error("Allow pop-ups for OpenHIGHWAY to open a detached panel.");
  child.focus?.();
  return { label: "panel-" + req.panel, panel: req.panel, title: req.title };
}

export async function browserTitle(title: string) {
  document.title = title;
}

export function splitTabs(primary: string, secondary: string | undefined, name: string) {
  return { primary: name, secondary: secondary === name ? primary : secondary };
}

/** Stable protocol destinations, independent of the labels on the active backend's tabs. */
export function panelDestination(panel: string, field?: string | null) {
  switch (panel) {
    case "analog_setup": return { tab: panelNames.config, focus: field || "analog_setup" };
    case "config": return { tab: panelNames.config, focus: field || undefined };
    case "macro_packager": return { dialog: "macro_packager" };
    case "cosim": return { tab: panelNames.waveforms, cosim: true };
    case "floorplan": return { tab: panelNames.layout, floorplan: true };
    case "signoff": return { tab: panelNames.dashboard, signoff: true };
    case "sources": return { tab: panelNames.sources };
  }
}
