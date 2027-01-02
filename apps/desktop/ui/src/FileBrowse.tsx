import { friendlyError } from "./friendlyError";
import { useState } from "react";
import { pickFiles, type FileSlot } from "./filePick";
import type { OpenHighwayClient } from "./transport/client";

export function FileBrowse({ client, slot, apply, disabled, label }: {
  client: OpenHighwayClient;
  slot: FileSlot;
  apply: (paths: string[]) => void;
  disabled?: boolean;
  label?: string;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  if (!client.pickImportPaths) return null;
  async function browse() {
    setBusy(true);
    setError("");
    try {
      const { paths, skipped } = await pickFiles(client, slot);
      if (paths.length) apply(paths);
      if (skipped.length) setError(skipped.join(" "));
    } catch (e) { setError(friendlyError(e)); }
    finally { setBusy(false); }
  }
  return <>
    <button type="button" className="file-browse" title={slot.title} disabled={disabled || busy}
      onClick={browse}>{busy ? "Importing…" : label ?? (slot.multiple ? "Add Files…" : "Browse…")}</button>
    {error && <small className="file-pick-error amber" role="alert">{error}</small>}
  </>;
}
