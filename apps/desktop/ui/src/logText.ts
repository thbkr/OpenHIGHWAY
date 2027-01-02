import type { LogLine } from "./contracts/protocol";

const two = (n: number) => String(n).padStart(2, "0");

/** The wall-clock time where the user is, like the start times in Run Comparison. */
export function logTime(timestamp: string) {
  const at = new Date(timestamp);
  if (Number.isNaN(+at)) return timestamp.slice(11, 19);
  return [at.getHours(), at.getMinutes(), at.getSeconds()].map(two).join(":");
}

function logDate(timestamp: string) {
  const at = new Date(timestamp);
  if (Number.isNaN(+at)) return timestamp.slice(0, 10);
  return [at.getFullYear(), two(at.getMonth() + 1), two(at.getDate())].join("-");
}

export const logLevel = (severity: string) => severity === "warning" ? "WARN" : severity.toUpperCase();

/** Log lines as plain text for the clipboard or a file. */
export function logText(lines: LogLine[]) {
  return lines.map(({ timestamp, severity, node_id, text }) =>
    `${logDate(timestamp)} ${logTime(timestamp)} ${logLevel(severity)} [${node_id ?? "system"}] ${text}\n`).join("");
}
