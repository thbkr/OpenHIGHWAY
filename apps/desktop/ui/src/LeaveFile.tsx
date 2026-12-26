import { Modal } from "./Modal";

export type LeaveChoice = "save" | "discard" | "cancel";

/** Opening another file would drop the edits in this one. */
export function LeaveFile({ path, locked, settle }: {
  path: string;
  /** A running job reads the files on disk, so they cannot be saved now. */
  locked: boolean;
  settle: (choice: LeaveChoice) => void;
}) {
  return <Modal title="Unsaved file" close={() => settle("cancel")}>
    <p><strong>{path}</strong> has unsaved edits.</p>
    {locked && <p className="amber">Files can be saved again when the running job finishes.</p>}
    <div className="actions">
      <button className="cancel" onClick={() => settle("cancel")}>Cancel</button>
      <button className="danger" onClick={() => settle("discard")}>Discard</button>
      <button className="primary" data-autofocus={!locked || undefined} disabled={locked} onClick={() => settle("save")}>Save &amp; Switch</button>
    </div>
  </Modal>;
}
