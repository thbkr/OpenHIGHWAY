import { confirm } from "@tauri-apps/plugin-dialog";

let pending = false;

// A second click must never reuse the first prompt's approval.
export async function confirmAction(message: string): Promise<boolean> {
  if (pending) return false;
  pending = true;
  try {
    if ("__TAURI_INTERNALS__" in window)
      return await confirm(message, { title: "OpenHIGHWAY", kind: "warning" });
    return Boolean(await window.confirm(message));
  } catch (error) {
    console.error("Could not confirm action", error);
    return false;
  } finally {
    pending = false;
  }
}
