import { useMemo } from "react";
import type { LogLine, ProjectManifest } from "./contracts/protocol";
import { groupWarnings, type WarningGroup } from "./logWarnings";

const shown = 6;
const plural = (count: number, name: string) => `${count.toLocaleString()} ${name}${count === 1 ? "" : "s"}`;

function Groups({ groups, tone }: { groups: WarningGroup[]; tone: string }) {
  return <>
    {groups.slice(0, shown).map(({ key, text, count, stages }) => <code key={key}>
      <b className={tone}>{count.toLocaleString()}×</b> {!!stages.length && <span>{stages.join(", ")} · </span>}{text}
    </code>)}
    {groups.length > shown && <small>{plural(groups.length - shown, "more kind")} in Warnings</small>}
  </>;
}

/** Tells whether any warning of a run needs attention when no diagnostic rule explains them. */
export function WarningGroups({ logs, project, open }: { logs: LogLine[]; project: ProjectManifest; open: () => void }) {
  const { review, routine, toReview, ignorable } = useMemo(() => groupWarnings(logs, project.macros.map(m => m.name)), [logs, project.macros]);
  const total = toReview + ignorable;
  if (!total) return null;
  return <article className="warning-summary" aria-label="Log warning summary">
    <div>
      <strong className={toReview ? "amber" : "green"}>{toReview ? "review" : "routine"}</strong>
      <b>{plural(total, "warning")} in the log</b>
      <p>{toReview ? <><b className="amber">{plural(review.length, "kind")} to review ({plural(toReview, "line")})</b>
        {!!ignorable && ` · ${plural(ignorable, "routine PDK and tool warning")}`}</>
        : "Only routine PDK and tool warnings, which usually need no action."}</p>
      <Groups groups={review} tone="amber" />
      {!!routine.length && <details>
        <summary>Routine PDK and tool warnings · {plural(routine.length, "kind")} · {plural(ignorable, "line")}</summary>
        <Groups groups={routine} tone="muted" />
      </details>}
    </div>
    <div><div className="fix"><button onClick={open}>Open Warnings ({total.toLocaleString()})</button></div></div>
  </article>;
}
