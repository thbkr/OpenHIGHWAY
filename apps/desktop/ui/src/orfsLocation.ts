import type { ProjectManifest } from "./contracts/protocol";

/** The Flow Config field labeled "ORFS Location". */
export const orfsLocation = "flow_home";

/** Whether a problem says that OpenROAD-flow-scripts was not found where the flow runs. */
export function orfsMissing({ backend_id }: Pick<ProjectManifest, "backend_id">, code: string, ...texts: (string | null | undefined)[]) {
  return backend_id === "orfs" && (code === "missing_tool" || code === "env.missing_tool_or_shell") &&
    texts.some(text => text && /OpenROAD-flow-scripts|ORFS Location/i.test(text));
}
