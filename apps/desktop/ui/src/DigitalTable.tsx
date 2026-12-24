import type { ReactNode } from "react";

export function DigitalTable({ title, columns, rows }: {
  title: string;
  columns: string[];
  rows: ReactNode[][];
}) {
  return <div className="table-wrap digital-table">
    <table aria-label={title}>
      <thead><tr>{columns.map(name => <th key={name} scope="col">{name}</th>)}</tr></thead>
      <tbody>{rows.map((row, i) => <tr key={i}>
        {row.map((cell, j) => <td key={columns[j]} data-label={columns[j]}>{cell ?? "—"}</td>)}
      </tr>)}</tbody>
    </table>
  </div>;
}

export function Badge({ status }: { status: string }) {
  const tone = /^(pass|passed|succeeded)$/i.test(status) ? "green" : /^(fail|failed|error)$/i.test(status)
    ? "red" : status === "warn" ? "amber" : status === "running" ? "purple" : "muted";
  return <span className={"digital-badge " + tone}>{status}</span>;
}
