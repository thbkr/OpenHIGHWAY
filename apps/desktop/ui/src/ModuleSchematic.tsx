import { RefreshCw } from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";
import type { ModuleSchematicNode, ModuleSchematicResponse, NetlistSummary } from "./contracts/protocol";
import { technicalInput } from "./desktopInput";
import { friendlyError } from "./friendlyError";
import { layoutModule, netsOf } from "./moduleLayout";
import { Facts, gateButton, Inspector, ProbeButtons, SchematicCanvas, type SchematicProbes } from "./SchematicCanvas";
import { shortCell, shorten, type SchematicView } from "./schematicModel";
import { GateSymbol } from "./schematicSymbols";
import type { OpenHighwayClient } from "./transport/client";

const isPort = (node: ModuleSchematicNode) => node.symbol === "port_in" || node.symbol === "port_out";

function NodeInspector({ data, id, select, probes, openModule }: {
  data: ModuleSchematicResponse; id?: string; select: (id?: string) => void; probes: SchematicProbes; openModule?: (name: string) => void;
}) {
  const node = data.nodes.find(item => item.id === id);
  const nets = useMemo(() => netsOf(data.nodes, data.edges), [data]);
  const names = new Map(data.nodes.map(item => [item.id, item.instance_name]));
  const other = (to: string) => <button key={to} onClick={() => select(to)}>{names.get(to)}</button>;
  return <Inspector title="Cell Inspector" selected={node?.id} clear={() => select(undefined)}>
    {!node ? <small>Click a gate to see its connections and to open its source or its place in the layout.</small> : <>
      <strong>{node.instance_name}</strong>
      <small>{isPort(node) ? (node.symbol === "port_in" ? "Input port of " : "Output port of ") + data.module_name : node.cell_type}</small>
      <ProbeButtons name={node.instance_name} bounds={node.layout_bounds_um} document={data.layout_document}
        file={node.rtl_file} line={node.rtl_line} probes={probes}>
        {openModule && <button onClick={() => openModule(node.cell_type)}>Open module</button>}
      </ProbeButtons>
      <dl className="connections">
        {nets.flatMap(net => net.sinks.filter(sink => sink.id === node.id).map(sink => <div key={"in" + net.key + sink.pin}>
          <dt>{sink.pin} ← <code>{net.name}</code></dt><dd>{other(net.from)}</dd>
        </div>))}
        {nets.filter(net => net.from === node.id).map(net => <div key={"out" + net.key}>
          <dt>{net.pin} → <code>{net.name}</code></dt><dd>{net.sinks.slice(0, 12).map(sink => other(sink.id))}
            {net.sinks.length > 12 && <small>and {net.sinks.length - 12} more</small>}</dd>
        </div>)}
      </dl>
      <Facts items={{ Pins: node.ports?.join(", "),
        Placement: node.layout_bounds_um && node.layout_bounds_um.slice(0, 2).map(n => n.toFixed(1)).join(", ") + " µm" }} />
    </>}
  </Inspector>;
}

export function ModuleSchematic({ client, projectId, revision, view, change, probes }: {
  client: OpenHighwayClient;
  projectId: string;
  revision?: string;
  view: SchematicView;
  change: (next: SchematicView) => void;
  probes: SchematicProbes;
}) {
  const [summary, setSummary] = useState<NetlistSummary>();
  const [data, setData] = useState<ModuleSchematicResponse>();
  const [error, fail] = useState("");
  const [retry, refresh] = useState(0);
  const [clock, showClock] = useState(false);
  const [query, search] = useState(view.focus ?? "");
  const list = useId();
  useEffect(() => {
    let active = true;
    // The module list only adds choices. Without it, the top module is still there.
    client.getNetlistSummary(projectId).then(result => { if (active) setSummary(result); }, () => {});
    return () => { active = false; };
  }, [client, projectId, revision, retry]);
  const { module: name, focus } = view;
  useEffect(() => {
    let active = true;
    fail("");
    client.getModuleSchematic({ project_id: projectId, module_name: name, focus_instance: focus }).then(
      result => { if (active) setData(result); },
      e => { if (active) { setData(undefined); fail(friendlyError(e)); } },
    );
    return () => { active = false; };
  }, [client, projectId, revision, name, focus, retry]);
  const drawing = useMemo(() => data && layoutModule(data.nodes, data.edges, clock), [data, clock]);
  const top = summary?.top_module || (!name ? data?.module_name : undefined);
  const modules = [...new Set([top, name, ...(summary?.modules.map(m => m.module_name) ?? [])])].filter((m): m is string => !!m);
  const go = (next: Partial<SchematicView>) => change({ ...view, node: undefined, ...next });
  function open(module?: string) {
    search("");
    go({ module: module === top ? undefined : module, focus: undefined });
  }
  const cells = data?.nodes.filter(node => !isPort(node)).length ?? 0;
  const linked = new Set(drawing?.nets.filter(net => net.driver === view.node || net.loads.includes(view.node ?? "")).map(net => net.key));
  return <section className="schematic module" aria-label="Module Schematic">
    <form className="strip schematic-form" onSubmit={e => { e.preventDefault(); go({ focus: query.trim() || undefined, node: query.trim() || undefined }); }}>
      <label>Module<select aria-label="Module" value={name ?? top ?? ""} onChange={e => open(e.target.value)}>
        {!modules.length && <option value="">Top module</option>}
        {modules.map(module => <option key={module} value={module}>{module}{module === top ? " (top)" : ""}</option>)}
      </select></label>
      <input {...technicalInput} type="search" list={list} aria-label="Focus instance" placeholder="Focus instance…" value={query}
        onChange={e => {
          search(e.target.value);
          if (!e.target.value && focus) go({ focus: undefined });
        }} />
      <datalist id={list}>{data?.nodes.filter(node => !isPort(node)).map(node => <option key={node.id} value={node.instance_name} />)}</datalist>
      <button disabled={!query.trim()}>Focus</button>
      {focus && <button type="button" onClick={() => { search(""); go({ focus: undefined }); }}>Whole module</button>}
      <button type="button" title="Read the netlist again" onClick={() => refresh(n => n + 1)}><RefreshCw />Refresh</button>
      {data && !!cells && <small className={data.truncated ? "amber push" : "push"} title={data.netlist_path ?? undefined}>
        {data.truncated ? `${cells} of ${data.total_cells.toLocaleString("en-US")} cells` : cells + (cells === 1 ? " cell" : " cells")}
      </small>}
    </form>
    {!!data?.warnings?.length && !!data.nodes.length && <div className="pdk-notice amber" role="status">{data.warnings.join(" ")}</div>}
    {error ? <div className="layout-message" role="alert">{error}</div>
      : !data || !drawing ? <p role="status" className="empty">Reading module schematic…</p>
      : !data.nodes.length ? <div className="layout-message" role="status">No gates to draw.
        {data.warnings?.map((text, i) => <small className="amber" key={i}>{text}</small>)}</div>
      : <SchematicCanvas label={"Gates of " + data.module_name} extent={[-8, -8, drawing.width + 16, drawing.height + 16]} focus={view.node}
        tools={<>
          <strong>{data.module_name}</strong>
          {focus && <small>Around {focus}</small>}
          {!!drawing.clocks && <label><input type="checkbox" checked={clock} onChange={e => showClock(e.target.checked)} />
            Clock nets ({drawing.clocks})</label>}
        </>}>
        {drawing.nets.map(net => <g key={net.key} className={"module-net" + (net.clock ? " clock" : "") + (linked.has(net.key) ? " linked" : "")}>
          <title>{net.name}</title>
          <path className="wire" d={net.d} /><path className="reach" d={net.d} />
          {net.joints.map(([x, y], i) => <circle key={i} cx={x} cy={y} r="2.4" />)}
        </g>)}
        {drawing.gates.map(({ node, x, y, pins }) => <g key={node.id} data-id={node.id} transform={`translate(${x} ${y})`} className="stage-node"
          {...gateButton((isPort(node) ? "Port " : "Cell ") + node.instance_name, view.node === node.id,
            () => change({ ...view, node: node.id }))}>
          <title>{node.instance_name + "\n" + node.cell_type}</title>
          <rect className="hit" x="-56" y={-pins.height / 2 - 4} width="112" height={pins.height + 37} rx="6" />
          <GateSymbol kind={node.symbol} pins={pins} />
          <text y={pins.height / 2 + 14} className="name">{shorten(node.instance_name, 16)}</text>
          {!isPort(node) && <text y={pins.height / 2 + 27} className="cell">{shorten(shortCell(node.cell_type), 17)}</text>}
        </g>)}
      </SchematicCanvas>}
    {!!data?.nodes.length && !error && <NodeInspector data={data} id={view.node} probes={probes} select={node => change({ ...view, node })}
      openModule={modules.includes(data.nodes.find(node => node.id === view.node && node.symbol === "macro")?.cell_type ?? "") ? open : undefined} />}
  </section>;
}
