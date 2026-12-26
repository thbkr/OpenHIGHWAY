import { TriangleAlert } from "lucide-react";
import type { MixedSignalCosimResult } from "./contracts/protocol";
import { cosimOutcome } from "./cosimResult";
import { Outdated } from "./Outdated";

/** The latest co-simulation on the dashboard of a mixed-signal project. */
export function CosimSummary({ result, outdated, open }: { result: MixedSignalCosimResult; outdated: boolean; open: () => void }) {
  const { tone, text, warnings } = cosimOutcome(result);
  const measured = Object.entries(result.measurements ?? {});
  const shown = measured.slice(0, 6);
  return <section className="panel cosim-summary" aria-label="Co-Simulation summary">
    <h3>Co-Simulation {outdated && <Outdated />}<span className={"cosim-badge " + tone}>{text}</span>
      <small>{result.engine} · {result.duration_ms} ms</small>
      <button className="purple" onClick={open}>Open Co-Simulation</button>
    </h3>
    {result.error && <p className="red">{result.error}</p>}
    {warnings[0] && <p className="amber" title={warnings.map(w => w.text).join("\n")}>
      <TriangleAlert />{warnings[0].text}{warnings.length > 1 && " (+" + (warnings.length - 1) + " more)"}
    </p>}
    <p>
      <small>{result.digital_signals?.length ?? 0} digital · {result.analog_signals?.length ?? 0} analog signals</small>
      {shown.map(([name, value]) => <code key={name}>{name} = {value}</code>)}
      {measured.length > shown.length && <small>+{measured.length - shown.length} more</small>}
    </p>
  </section>;
}
