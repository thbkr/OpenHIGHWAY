import { technicalInput } from "./desktopInput";
import { memo, useLayoutEffect, useMemo, useState } from "react";
import { ChevronDown } from "lucide-react";
import type { WaveformInfo } from "./contracts/protocol";
import { Splitter } from "./Splitter";
import { findSignals, hierarchy, signalLabel, type Scope } from "./waveformModel";

export type SignalBrowserProps = { info: WaveformInfo; primary: string; ids: string[]; select: (ids: string[]) => void };

// Enough to scroll through. A wider search is quicker to refine than to read.
const limit = 500;

/** Lists the signals of one module, or searches every module of the hierarchy. */
export const SignalBrowser = memo(function SignalBrowser({ info, primary, ids, select, plot }: SignalBrowserProps & { plot?: { id: string } }) {
  const [hide, setHide] = useState(true);
  const [chosen, choose] = useState(primary);
  const [search, filter] = useState("");
  useLayoutEffect(() => {
    if (!plot) return;
    const signal = info.signals.find(s => s.id === plot.id);
    if (signal) {
      choose(signal.scope);
      filter("");
    }
  }, [plot]);
  const { root, scopes } = useMemo(() => hierarchy(info.signals, hide), [info, hide]);
  const current = scopes.get(chosen) ?? scopes.get(primary) ?? root.values().next().value;
  const query = search.trim();
  const matches = useMemo(() => query ? findSignals(info.signals, query, hide) : undefined, [info, query, hide]);
  const signals = matches ? matches.slice(0, limit) : current?.signals ?? [];
  const selected = new Set(ids);
  function tree(children: Map<string, Scope>) {
    return [...children].map(([name, node]) => {
      const label = <button title={node.path} aria-pressed={!matches && node === current}
        onClick={() => { choose(node.path); filter(""); }}>{name || "(root)"}</button>;
      return node.children.size ? <details key={node.path} open={node.path === primary || primary.startsWith(node.path + ".")}>
        <summary><ChevronDown />{label}</summary>{tree(node.children)}
      </details> : <div className="scope-leaf" key={node.path}>{label}</div>;
    });
  }
  return <aside className="signal-tree">
    <section>
      <h3>Module Hierarchy</h3>
      <div className="scope-list">{tree(root)}</div>
    </section>
    <Splitter pane="hierarchy" />
    <section>
      <h3 title={matches ? undefined : current?.path}>
        <span>{matches ? "Signals · All modules" : "Signals · " + (current?.path || "root")}</span>
        <button disabled={!signals.some(s => !selected.has(s.id))}
          onClick={() => select([...new Set([...ids, ...signals.map(s => s.id)])])}>Add All</button>
      </h3>
      <input type="search" {...technicalInput} aria-label="Find signals" placeholder="Find signals in all modules…" value={search} onChange={e => filter(e.target.value)} />
      <label><input type="checkbox" checked={hide} onChange={e => setHide(e.target.checked)} />Hide parameters/constants</label>
      <div className="signal-list">
        {signals.map(s => <label key={s.id} title={signalLabel(s)}>
          <input type="checkbox" checked={selected.has(s.id)}
            onChange={e => select(e.target.checked ? [...ids, s.id] : ids.filter(id => id !== s.id))} />
          <span title={signalLabel(s)}>{matches ? signalLabel(s) : s.name}</span><small>{s.bit_width > 1 ? "[" + s.bit_width + "]" : s.unit}</small>
        </label>)}
        {matches && matches.length > limit && <small>{(matches.length - limit).toLocaleString()} more matches. Type more of the name.</small>}
        {!signals.length && <small>{matches ? "No matching signals in any module." : "No signals in this module."}</small>}
      </div>
    </section>
  </aside>;
});
