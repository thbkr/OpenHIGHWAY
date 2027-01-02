import type { LecMismatch, LecResult } from "./contracts/protocol";
import type { WorkspaceClient } from "./transport/workspace";

// Mirror the workspace's project directory naming for imported IDs as well as UUIDs.
export function workSlug(id: string) {
  if (/^[a-zA-Z0-9_-]+$/.test(id)) return id;
  let hash = 0xcbf29ce484222325n;
  for (const byte of new TextEncoder().encode(id))
    hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
  return id.replace(/[^a-zA-Z0-9_-]/gu, "_") + "-" + hash.toString(16).padStart(16, "0");
}

export async function savedLec(client: Pick<WorkspaceClient, "readWorkspaceFile">, projectId: string): Promise<LecResult | undefined> {
  const base = ".openhighway-work/" + workSlug(projectId) + "/lec/lec_";
  for (const stage of ["post_pnr", "post_synth"] as const) {
    try {
      const { content } = await client.readWorkspaceFile(base + stage + ".json");
      const saved = JSON.parse(content);
      const r = saved.result ?? saved;
      if (r.target_stage === stage && typeof r.passed === "boolean" && typeof r.engine === "string" &&
        typeof r.netlist_path === "string" && typeof r.detail === "string" &&
        [r.checked_points, r.unproven_points, r.duration_ms].every(Number.isFinite) &&
        (r.blackboxed_macros == null || (Array.isArray(r.blackboxed_macros) && r.blackboxed_macros.every((name: unknown) => typeof name === "string"))) &&
        (r.svf_guidance_used == null || typeof r.svf_guidance_used === "boolean") &&
        (r.report_path == null || typeof r.report_path === "string") &&
        (r.mismatches == null || (Array.isArray(r.mismatches) && r.mismatches.every((m: LecMismatch) =>
          typeof m.signal === "string" && typeof m.reason === "string")))) return r;
    } catch { /* A missing or unreadable result is normal before the first proof. */ }
  }
}
