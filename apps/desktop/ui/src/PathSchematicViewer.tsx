import { RefreshCw } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { PathSchematicsResponse, TimingPathSchematic } from "./contracts/protocol";
import { friendlyError } from "./friendlyError";
import { Facts, gateButton, Inspector, ProbeButtons, SchematicCanvas, type SchematicProbes } from "./SchematicCanvas";
import { layoutPath, matchPath, ns, shortCell, shorten, stagesPerRow, stageWidth, type SchematicView } from "./schematicModel";
import { GateSymbol } from "./schematicSymbols";
import type { OpenHighwayClient } from "./transport/client";

// The design report lists 10 setup and 5 hold paths.
const maxPaths = 15;
const share = (value: number) => +value.toFixed(1) + "%";
const level = (path: TimingPathSchematic) => path.slack_ns < 0 ? "red" : "amber";

function PathSheet({ path, selected, select }: {
  path: TimingPathSchematic; selected?: number; select: (stage: number) => void;
}) {
  const [pane, setPane] = useState({ width: 900, height: 420 });
  const [wrap, setWrap] = useState(true);
  const count = path.nodes.length;
  const columns = wrap ? stagesPerRow(count, pane.width, pane.height) : count;
  const { stages, wires, bounds } = useMemo(() => layoutPath(path, columns), [path, columns]);
  return <SchematicCanvas label="Critical path schematic" extent={bounds} focus={selected == null ? undefined : String(selected)}
    resized={(width, height) => setPane(old => old.width === width && old.height === height ? old : { width, height })}
    tools={<>
      <span className={"digital-badge " + (path.slack_ns < 0 ? "red" : "green")}>{path.slack_ns < 0 ? "Violated" : "Met"}</span>
      <span>Slack <b className={path.slack_ns < 0 ? "red" : "green"}>{ns(path.slack_ns, true)}</b></span>
      <span>Data path <b>{ns(path.data_path_delay_ns)}</b></span>
      <label><input type="checkbox" checked={wrap} onChange={e => setWrap(e.target.checked)} />Wrap rows</label>
    </>}>
    {wires.map(({ from, d, x, y, room, wraps }) => {
      const edge = path.edges[from];
      const text = shorten(edge.net_name, Math.floor(room / 7.1));
      const length = edge.manhattan_um != null && edge.manhattan_um.toFixed(0) + " µm";
      // The wire between two rows has more room to the side than below it.
      const [dx, dy] = wraps ? [64, y + 10] : [0, y + 27];
      return <g key={from} className="path-net" data-net={edge.net_name}>
        <title>{[edge.net_name, "Net delay " + ns(edge.net_delay_ns), edge.fanout != null && "Fanout " + edge.fanout,
          edge.cap_pf != null && "Load " + edge.cap_pf + " pF", edge.slew_ns != null && "Slew " + ns(edge.slew_ns),
          edge.manhattan_um != null && "Length " + edge.manhattan_um + " µm"].filter(Boolean).join("\n")}</title>
        <path className="wire" d={d} />
        <text x={x} y={y - 6} className="net-name">{text}</text>
        <text x={wraps ? x - 30 : x} y={y + 14} className="net-delay">{ns(edge.net_delay_ns, true)}</text>
        {length && <text x={x + dx + (edge.fanout == null ? 0 : 25)} y={dy + 4} className="net-delay">{length}</text>}
        {edge.fanout != null && <g className={edge.fanout > 15 ? "fanout high" : "fanout"} transform={`translate(${x + dx - (length ? 22 : 0)} ${dy})`}>
          <rect x="-21" y="-7" width="42" height="14" rx="7" /><text y="3.5">FO {edge.fanout}</text>
        </g>}
      </g>;
    })}
    {stages.map(({ stage, x, y, pins }) => {
      const name = `Stage ${stage.index + 1} · ${stage.instance_name}`;
      const end = stage.index === path.nodes.at(-1)?.index && !stage.cell_delay_ns;
      const bar = Math.min(1, Math.max(0, stage.delay_share_pct / 100));
      return <g key={stage.index} data-id={stage.index} transform={`translate(${x} ${y})`}
        className={"stage-node" + (stage.is_bottleneck ? " bottleneck " + level(path) : "")}
        {...gateButton(name + (stage.is_bottleneck ? " · Bottleneck" : ""), selected === stage.index, () => select(stage.index))}>
        <title>{stage.instance_name + "\n" + stage.cell_type}</title>
        <rect className="hit" x="-56" y="-44" width="112" height="128" rx="7" />
        {stage.is_bottleneck && <g className="tag" transform="translate(0 -53)">
          <rect x="-41" y="-8" width="82" height="16" rx="8" /><text y="4">Bottleneck</text>
        </g>}
        <text y="-31" className="name">{shorten(stage.instance_name, Math.floor((stageWidth - 6) / 7.3))}</text>
        <GateSymbol kind={stage.symbol} pins={pins} active={[stage.input_pin, stage.output_pin]} />
        <text y="39" className="cell">{shorten(shortCell(stage.cell_type), 17)}</text>
        <text y="55" className="delay">{end ? "Endpoint" : ns(stage.cell_delay_ns, true)}</text>
        <text y="69" className="arrival">{ns(stage.arrival_ns)}</text>
        <rect className="track" x="-38" y="75" width="44" height="4" rx="2" />
        <rect className="share" x="-38" y="75" width={44 * bar} height="4" rx="2" />
        <text x="10" y="80" className="percent">{share(stage.delay_share_pct)}</text>
      </g>;
    })}
  </SchematicCanvas>;
}

function StageInspector({ path, index, probes, close }: {
  path: TimingPathSchematic; index?: number; probes: SchematicProbes; close: () => void;
}) {
  const stage = path.nodes.find(node => node.index === index);
  const net = path.edges.find(edge => edge.from_index === index);
  const report = path.report_file;
  const openReport = report && <button title={report + (path.report_line ? ":" + path.report_line : "")}
    onClick={() => probes.jump({ path: report, line: path.report_line, generated: true })}>Open report</button>;
  return <Inspector title="Stage Inspector" selected={stage?.index} clear={close}>
    {stage ? <>
      <strong>{stage.instance_name}</strong>
      <small>Stage {stage.index + 1} of {path.nodes.length} · {stage.cell_type}</small>
      {stage.is_bottleneck && <span className={"digital-badge " + level(path)}>Bottleneck · {share(stage.delay_share_pct)} of the path</span>}
      <ProbeButtons name={stage.instance_name} bounds={stage.layout_bounds_um} document={path.layout_document}
        file={stage.rtl_file} line={stage.rtl_line} probes={probes}>{openReport}</ProbeButtons>
      <Facts items={{
        "Input pin": stage.input_pin, "Output pin": stage.output_pin, Transition: stage.transition,
        "Cell delay": ns(stage.cell_delay_ns, true), "Net delay": ns(stage.net_delay_ns, true), Arrival: ns(stage.arrival_ns),
        Slew: stage.slew_ns != null && ns(stage.slew_ns), Load: stage.cap_pf != null && +stage.cap_pf.toFixed(4) + " pF",
        Fanout: stage.fanout, "Delay share": share(stage.delay_share_pct),
        "Output net": net?.net_name, "Net length": net?.manhattan_um != null && net.manhattan_um + " µm",
        Placement: stage.layout_bounds_um && stage.layout_bounds_um.slice(0, 2).map(n => n.toFixed(1)).join(", ") + " µm",
        RTL: stage.rtl_file && stage.rtl_file.split("/").pop() + (stage.rtl_line ? ":" + stage.rtl_line : ""),
      }} />
    </> : <>
      <small>Click a gate to see its timing and to open its source or its place in the layout.</small>
      <Facts items={{ Startpoint: path.startpoint, Endpoint: path.endpoint, "Clock group": path.clock_group, Corner: path.corner,
        Arrival: path.arrival_ns != null && ns(path.arrival_ns), Required: path.required_ns != null && ns(path.required_ns) }} />
      {openReport && <div className="schematic-probes">{openReport}</div>}
    </>}
  </Inspector>;
}

export function PathSchematicViewer({ client, projectId, runId, revision, view, change, probes }: {
  client: OpenHighwayClient;
  projectId: string;
  /** The earlier run whose archived paths to show. */
  runId?: string;
  /** Changes with every new result of the project. */
  revision?: string;
  view: SchematicView;
  change: (next: SchematicView) => void;
  probes: SchematicProbes;
}) {
  const [result, setResult] = useState<PathSchematicsResponse>();
  const [error, fail] = useState("");
  const [retry, refresh] = useState(0);
  useEffect(() => {
    let active = true;
    fail("");
    setResult(undefined);
    client.getPathSchematics({ project_id: projectId, run_id: runId, max_paths: maxPaths }).then(
      data => { if (active) setResult(data); },
      e => { if (active) fail(friendlyError(e)); },
    );
    return () => { active = false; };
  }, [client, projectId, runId, revision, retry]);
  const wanted = view.path && result && matchPath(result.paths, view.path);
  const path = wanted ?? result?.paths[0];
  const reload = <button title="Read the timing report again" onClick={() => refresh(n => n + 1)}><RefreshCw />Refresh</button>;
  if (error) return <div className="layout-message" role="alert">{error}<p>{reload}</p></div>;
  if (!result) return <p role="status" className="empty">Reading timing paths…</p>;
  const warnings = result.warnings?.map((text, i) => <small className="amber" key={i}>{text}</small>);
  if (!path) return <div className="layout-message" role="status">No timing paths yet.
    {warnings?.length ? warnings : <small>Run the flow to signoff to see its critical paths.</small>}<p>{reload}</p></div>;
  return <section className="schematic" aria-label="Critical Path Schematic">
    <div className="schematic-list">
      <div className="schematic-list-head"><b>{result.paths.length} paths</b>{result.stage && <small>{result.stage}</small>}{reload}</div>
      {view.path && !wanted && <small className="amber" role="status">
        {view.path.startpoint} → {view.path.endpoint} is not in this timing report. Showing its most critical path.
      </small>}
      {warnings}
      <div role="group" aria-label="Timing paths">{result.paths.map(item => <button key={item.path_id} aria-pressed={item === path}
        onClick={() => change({ ...view, stage: undefined,
          path: { path_type: item.path_type, startpoint: item.startpoint, endpoint: item.endpoint, rank: item.rank } })}>
        <span className={"path-kind " + (item.path_type === "hold" ? "cyan" : "purple")}>{item.path_type}</span>
        <b>#{item.rank}</b>
        <code className={item.slack_ns < 0 ? "red" : "green"}>{ns(item.slack_ns, true)}</code>
        <span className="path-ends">{item.startpoint} → {item.endpoint}</span>
        <small>{[item.corner, item.logic_levels + " levels"].filter(Boolean).join(" · ")}</small>
      </button>)}</div>
    </div>
    {path.nodes.length ? <PathSheet key={path.path_id} path={path} selected={view.stage} select={stage => change({ ...view, stage })} />
      : <div className="layout-message" role="status">{path.startpoint} → {path.endpoint}
        <p>The stages of this path are not available. {runId ? "Return to the latest run to see its schematic." : "Run signoff again to write a detailed timing report."}</p>
      </div>}
    <StageInspector path={path} index={view.stage} probes={probes} close={() => change({ ...view, stage: undefined })} />
  </section>;
}
