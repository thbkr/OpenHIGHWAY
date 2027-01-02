import { technicalInput } from "./desktopInput";
import { createContext, useContext, useState } from "react";
import { Play, Save } from "lucide-react";
import { Modal } from "./Modal";

export type Guard = (label: string, run: (unsaved: boolean) => void, scope?: "all" | "sources") => void;

/** Starts a job, after asking about unsaved work. Outside a workbench it starts immediately. */
export const RunGuard = createContext<Guard>((_, run) => run(false));
export const useRunGuard = () => useContext(RunGuard);

export type Unsaved = { kind: "source" | "project"; name: string; elsewhere?: boolean };

export function SaveGuard({ label, items, suggested, save, run, close }: {
  label: string;
  items: Unsaved[];
  /** Set when the project has no file yet and the path is typed here. */
  suggested?: string;
  /** Resolves to false when the user backed out of a conflict or a file picker. */
  save: (path?: string) => Promise<boolean>;
  run: (unsaved: boolean) => void;
  close: () => void;
}) {
  const [path, edit] = useState(suggested ?? "");
  const [busy, wait] = useState(false);
  const [error, fail] = useState("");
  async function submit() {
    wait(true);
    fail("");
    try {
      if (await save(suggested === undefined ? undefined : path.trim())) run(false);
      else wait(false);
    } catch (e) {
      fail(e instanceof Error ? e.message : String(e));
      wait(false);
    }
  }
  return <Modal title="Unsaved changes" close={close} busy={busy}>
    <form className="save-guard" onSubmit={e => { e.preventDefault(); void submit(); }}>
      <p>{items.some(item => item.kind === "source")
        ? label + " reads source files from disk. Unsaved source edits are left out unless you save them."
        : label + " uses the project settings shown here, but the project file does not contain them yet."}</p>
      <ul>
        {items.map(({ kind, name, elsewhere }) => <li key={kind + name}>
          <code>{name}</code> <small>{kind === "project" ? "Project settings" : "Source"}{elsewhere && " · open in another window"}</small>
        </li>)}
      </ul>
      {suggested !== undefined && <label>Project file (.ohw)
        <input {...technicalInput} name="path" required value={path} disabled={busy} onChange={e => edit(e.target.value)} />
      </label>}
      {error && <div className="error" role="alert">{error}</div>}
      <div className="actions">
        <button type="button" className="cancel" disabled={busy} onClick={close}>Cancel</button>
        <button type="button" className="cancel" disabled={busy} onClick={() => run(true)}><Play />Run without saving</button>
        <button className="primary" data-autofocus disabled={busy}><Save />{busy ? "Saving…" : "Save & Run"}</button>
      </div>
    </form>
  </Modal>;
}
