import type { DetachedPanelKind } from "./contracts/protocol";
import { panelNames } from "./windows";

export function PanelBar({ panel, name, path, connected, close }: {
  panel: DetachedPanelKind; name: string; path: string; connected: boolean; close: () => void;
}) {
  return <div className="panel-bar">
    <strong>{panelNames[panel]}</strong>
    <span title={path}>{name}</span>
    <small className={connected ? "green" : "amber"}>{connected ? "● Connected" : "Connecting…"}</small>
    <button className="push" onClick={close}>Dock back</button>
  </div>;
}
