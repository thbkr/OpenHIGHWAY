import type { LogLine, ProjectManifest } from "./contracts/protocol";

export type WarningGroup = { key: string; text: string; count: number; stages: string[]; routine: boolean };

/** Messages that tools print for every design with the same PDK. */
const routinePatterns = [
  /\b(?:LEFPARS|DEFPARS)-\d+|\bLEF58_\w+|\bODB-0220\b/,
  /\.t?(?:lib|lef)(?:\.gz)?\b/i,
  /\blibrary\b.*\balready exists\b/i,
  /\bno (?:layer )?mapping for\b/i,
  /\bcalma reading is not undoable\b/i,
  /\b(?:deprecated|obsolete)\b/i,
  /\bestimated parasitics\b|\bwire load model/i,
  /\b(?:voltage (?:source|pad)|vsrc|bump)\b.*\bnot (?:specified|provided|found|set)\b/i,
  /\bsnapped to\b/i,
  /\bcan't find the initialization file\b|\bno compatibility mode selected\b/i,
  /[\\/](?:pdks?|platforms|\.?volare|\.?ciel|libs\.(?:ref|tech))[\\/]/i,
];
/** These say something about the design, whichever file they name. */
const attention = /\b(?:violat\w*|unconstrained|unconnected|not connected|undriven|no drivers?|multiple drivers|short(?:s|ed)?|overflow|latch(?:es)?|loops?|clocks?)\b/i;

const message = (text: string) => text.trim().replace(/^\[\d\d:\d\d:\d\d\]\s*/, "");

/** What stays the same if a tool repeats a message for another net, line or number. */
function kind(text: string) {
  const code = /\[WARNING[ :]+([A-Z]{2,5}-\d+)\]|(%Warning-\w+)/.exec(text);
  if (code) return code[1] ?? code[2];
  return text.replace(/(["'`])[^"'`]*\1/g, "'…'").replace(/\\\S+/g, "…").replace(/[^\s:,()]*[\\/][^\s:,()]*/g, "…")
    .replace(/\S*\d\S*/g, "#").replace(/(?:#\W*)+/g, "# ").toLowerCase();
}

/** Files of the project, whose names make any message one about the design. */
export function ownFiles({ source_files, macros }: Pick<ProjectManifest, "source_files" | "macros">) {
  const paths = [...source_files, ...macros.flatMap(m => [m.lef_path, m.gds_path, m.lib_path])];
  return paths.flatMap(path => path?.split(/[\\/]/).at(-1) || []);
}

export function isRoutine(text: string, own: string[]) {
  return !attention.test(text) && !own.some(name => text.includes(name)) && routinePatterns.some(pattern => pattern.test(text));
}

/** The warnings of a log by kind: those about the design first, and the most frequent ones first in each half. */
export function groupWarnings(lines: LogLine[], own: string[]) {
  const groups = new Map<string, WarningGroup>();
  for (const line of lines) {
    if (line.severity !== "warning") continue;
    const text = message(line.text), routine = isRoutine(text, own);
    const key = Number(routine) + kind(text);
    const group = groups.get(key);
    if (!group) groups.set(key, { key, text, routine, count: 1, stages: line.node_id ? [line.node_id] : [] });
    else {
      group.count++;
      if (line.node_id && !group.stages.includes(line.node_id)) group.stages.push(line.node_id);
    }
  }
  const all = [...groups.values()].sort((a, b) => b.count - a.count);
  const review = all.filter(g => !g.routine), routine = all.filter(g => g.routine);
  const total = (part: WarningGroup[]) => part.reduce((sum, g) => sum + g.count, 0);
  return { review, routine, toReview: total(review), ignorable: total(routine) };
}
