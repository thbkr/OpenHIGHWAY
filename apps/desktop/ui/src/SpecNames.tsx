import type { ProjectManifest } from "./contracts/protocol";
import type { CircuitFile } from "./netlistNodes";
import { builtInSpecs, configuredNames, measuredNames, renameSpec, unknownSpecs } from "./specCheck";

/** Checks the names in the specifications before a run fails every corner because of a typo. */
export function SpecNames({ project, specs, circuits, update }: {
  project: ProjectManifest;
  specs: unknown;
  /** Undefined until the source netlists have been read, because they can declare measurements too. */
  circuits?: { files: CircuitFile[]; complete: boolean };
  update: (specs: string) => void;
}) {
  if (!circuits || typeof specs !== "string") return null;
  const measured = [...new Set([...configuredNames(project), ...circuits.files.flatMap(f => measuredNames(f.text))])].sort();
  const issues = unknownSpecs(specs, measured);
  if (!issues.length) return null;
  return <div className="field-note spec-names" role="status">
    {issues.map(({ name, meant }) => <small className="amber" key={name}>
      Unknown metric '{name}'{meant ? <> — did you mean '{meant}'?
        <button type="button" onClick={() => update(renameSpec(specs, name, meant))}>Use {meant}</button></>
        : circuits.complete ? " — add a .meas entry with this name, or use a built-in metric."
          : " — no .meas entry has this name in the netlists that could be read."}
    </small>)}
    {issues.some(issue => !issue.meant) && <small>Built-in metrics · {builtInSpecs.join(", ")}</small>}
  </div>;
}
