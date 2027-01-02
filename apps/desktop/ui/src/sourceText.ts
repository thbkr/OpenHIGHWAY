import { invertedEffects } from "@codemirror/commands";
import { StateEffect } from "@codemirror/state";
import type { ViewUpdate } from "@codemirror/view";

type Eol = "\n" | "\r\n";
// Both snapshots use CodeMirror's LF representation. Only disk and peer messages use the file's EOL.
export type SourceText = {
  text: string; saved: string; eol: Eol; mixed: boolean;
  endings?: Eol[];
  // Saved break index, -1 for an insertion, or the original EOL restored across a save.
  origins?: (number | Eol)[];
};

type Breaks = Pick<SourceText, "eol" | "endings" | "origins">;
const restoreBreaks = StateEffect.define<Breaks>();

// CodeMirror groups and discards these snapshots with the corresponding undo/redo events.
// Retain immutable break maps only, never the source text.
export function sourceHistory(current: () => SourceText) {
  return invertedEffects.of(tr => {
    if (!tr.docChanged) return [];
    const { eol, endings, origins } = current();
    if (!endings && !origins && !tr.effects.some(effect => effect.is(restoreBreaks))) return [];
    return [restoreBreaks.of({ eol, endings, origins })];
  });
}

function endingAt({ eol, endings, origins }: Breaks, index: number) {
  const origin = origins?.[index] ?? index;
  return typeof origin === "number" ? endings?.[origin] ?? eol : origin;
}

export function readSource(content: string): SourceText {
  const text = content.replaceAll("\r\n", "\n");
  const crlf = content.length - text.length;
  if (!crlf) return { text, saved: text, eol: "\n", mixed: false, endings: undefined };
  const endings = content.match(/\r?\n/g) as Eol[];
  const mixed = crlf < endings.length;
  const eol = crlf * 2 >= endings.length ? "\r\n" : "\n";
  return { text, saved: text, eol, mixed, endings: mixed ? endings : undefined };
}

// Use actual change positions, including for repeated or blank lines and multi-cursor edits.
export function editSource<T extends SourceText>(source: T, update: ViewUpdate): T {
  const text = update.state.doc.toString();
  if (source.text === text) return source;
  if (text === source.saved) return { ...source, text, origins: undefined };
  // Grouped inverses run newest first. The last snapshot predates the whole edit.
  let restored: Breaks | undefined;
  for (const tr of update.transactions ?? []) {
    for (const effect of tr.effects) if (effect.is(restoreBreaks)) restored = effect.value;
  }
  if (restored) {
    const origins = restored.endings === source.endings && restored.eol === source.eol
      ? restored.origins
      : Array.from({ length: update.state.doc.lines - 1 }, (_, i) => endingAt(restored, i));
    return { ...source, text, origins };
  }
  if (!source.mixed && !source.origins) return { ...source, text };
  const old = update.startState.doc;
  let origins: SourceText["origins"];
  let cursor = 0;
  function copyUntil(end: number) {
    origins ??= [];
    while (cursor < end) {
      origins.push(source.origins?.[cursor] ?? cursor);
      cursor++;
    }
  }
  update.changes.iterChanges((from, to, _fromB, _toB, insert) => {
    const line = old.lineAt(from);
    const last = old.lineAt(to);
    const removed = last.number - line.number;
    const added = insert.lines - 1;
    if (added === removed) return;
    // Inserting or removing whole lines below the cursor keeps the preceding line's ending.
    const below = line.length > 0 && from === line.to && to === last.to && to < old.length && !insert.line(1).length;
    copyUntil(line.number - 1 + Math.min(removed, added) + (below ? 1 : 0));
    cursor += Math.max(0, removed - added);
    for (let i = removed; i < added; i++) origins!.push(-1);
  });
  if (origins) copyUntil(old.lines - 1);
  return { ...source, text, origins: origins ?? source.origins };
}

export function diskText({ text, saved, eol, endings, origins }: SourceText) {
  if (!endings && !origins) return eol === "\n" ? text : text.replaceAll("\n", eol);
  const lines = text.split("\n");
  const count = lines.length - 1;
  // A buffer rebased during an asynchronous write has no CodeMirror transaction.
  // Match its unchanged prefix and suffix around the edit.
  if (!origins && endings && count !== endings.length) {
    const before = saved.split("\n");
    let start = 0, end = 0;
    const limit = Math.min(count, endings.length);
    while (start < limit && lines[start] === before[start]) start++;
    while (end < limit - start && lines[count - end - 1] === before[endings.length - end - 1]) end++;
    origins = Array.from({ length: count }, (_, i) =>
      i < start ? i : i >= count - end ? i + endings.length - count : -1);
  }
  const breaks = { endings, origins, eol };
  for (let i = 0; i < count; i++) lines[i] += endingAt(breaks, i);
  return lines.join("");
}

// Keep edits if only the disk line endings changed. Two different edits require a decision.
export function externalSource<T extends SourceText & { version: number }>(open: T, content: string | SourceText): T | undefined {
  const disk = typeof content === "string" ? readSource(content) : content;
  if (disk.text === open.saved) {
    if (disk.eol === open.eol && disk.endings?.join("") === open.endings?.join("")) return open;
    return { ...open, ...disk, text: open.text };
  }
  if (disk.text === open.text) return { ...open, ...disk, origins: undefined };
  if (open.text !== open.saved) return;
  return { ...open, ...disk, origins: undefined, version: open.version + 1 };
}
