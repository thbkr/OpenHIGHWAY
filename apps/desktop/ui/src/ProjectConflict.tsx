import { X } from "lucide-react";
import { Modal } from "./Modal";

export type DiskChoice = "overwrite" | "reload" | "cancel";

/** Saving would replace a version of the project file that this window has not seen. */
export function ProjectConflict({ path, settle }: { path: string; settle: (choice: DiskChoice) => void }) {
  return <Modal title="Project changed on disk" close={() => settle("cancel")}>
    <p><strong>{path}</strong> was changed or deleted by another window or program since this window last read it.</p>
    <p>Overwrite disk replaces those changes with the settings shown here. Reload from disk drops the unsaved
      settings in this window. Open source files keep their edits.</p>
    <div className="actions">
      <button className="cancel" onClick={() => settle("cancel")}>Cancel</button>
      <button className="cancel" onClick={() => settle("reload")}>Reload from disk</button>
      <button className="danger" onClick={() => settle("overwrite")}>Overwrite disk</button>
    </div>
  </Modal>;
}

/** Reloading automatically could replace local work. */
export function ProjectNotice({ source = "window", path, dirty, locked, reload, keep }: {
  source?: "window" | "disk";
  path: string; dirty: boolean; locked: boolean; reload: () => void; keep: () => void;
}) {
  return <div className="error notice" role="alert">
    {path} {source === "disk" ? "changed on disk." : "was saved in another window."}{" "}
    {dirty ? "This window has different unsaved settings." : locked ? "Reload it when the running job finishes."
      : "The file contains a different project or backend."}
    <button disabled={locked} onClick={reload}>Reload project</button>
    <button onClick={keep}>Keep my settings</button>
  </div>;
}

/** Offers one step back after settings were replaced as a whole. */
export function SettingsUndo({ source, edited, locked, undo, dismiss }: {
  source: string; edited: boolean; locked: boolean; undo: () => void; dismiss: () => void;
}) {
  return <div className="settings-undo" role="status">
    <span>Settings applied — </span>
    <button disabled={locked} onClick={undo}>Undo</button>
    <small>{source}{edited && " · Undo also reverts the settings you edited since"}</small>
    <button className="push" aria-label="Dismiss settings notice" onClick={dismiss}><X /></button>
  </div>;
}
