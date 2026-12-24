import { useEffect, useId, useRef, useState } from "react";
import { ArrowDown, ArrowUp, RefreshCw, X } from "lucide-react";
import type {
  FloorplanPlan, FloorplanValidationResponse, IoPinGroup, MacroInstancePlacement, MacroLefInfo, PinEdge, ProjectManifest,
} from "./contracts/protocol";
import { edges, editorPlan, orient, orientations, parseRect, patchPlan, reorder, snap, transform, type Rect } from "./floorplan";
import { FloorplanCanvas } from "./FloorplanCanvas";
import type { OpenHighwayClient } from "./transport/client";
import "./floorplan.css";

type Props = {
  client: OpenHighwayClient;
  project: ProjectManifest;
  update: (project: ProjectManifest) => void;
  locked: boolean;
};

function useValidation(client: OpenHighwayClient, project: ProjectManifest) {
  const [result, setResult] = useState<FloorplanValidationResponse>();
  const [error, fail] = useState("");
  useEffect(() => {
    let active = true;
    fail("");
    setResult(undefined);
    const timer = setTimeout(() => {
      client.validateFloorplan({ project }).then(
        value => { if (active) setResult(value); },
        e => { if (active) fail(String(e)); },
      );
    }, 200);
    return () => { active = false; clearTimeout(timer); };
  }, [client, project]);
  return { result, error };
}

function ValidationBar({ result, error }: ReturnType<typeof useValidation>) {
  const issues = result?.issues ?? [];
  const errors = issues.filter(i => i.severity === "error").length;
  const warnings = issues.filter(i => i.severity === "warning").length;
  return <div className="fp-validation" role="status">
    {error ? <span className="red">{error}</span> : !result ? "Validating…" : <>
      <strong>Macro coverage · {result.macro_coverage_pct == null ? "—" : result.macro_coverage_pct.toFixed(1) + "%"}</strong>
      <span className={errors ? "red" : "green"}>{errors} errors</span>
      <span className={warnings ? "amber" : "muted"}>{warnings} warnings</span>
      {issues.map((issue, i) => <span key={i} title={issue.message}
        className={issue.severity === "error" ? "red" : "amber"}>{issue.code} {issue.instance_name}</span>)}
    </>}
  </div>;
}

function NumberField({ name, value, change, min }: {
  name: string; value: number; change: (n: number) => void; min?: number;
}) {
  const [draft, setDraft] = useState<string>();
  return <label>{name}<input type="number" step="any" min={min} required value={draft ?? value}
    onChange={e => {
      setDraft(e.target.value);
      if (e.target.validity.valid) change(e.target.valueAsNumber);
    }} onBlur={() => setDraft(undefined)} /></label>;
}

function Bounds({ plan, patch }: { plan: ReturnType<typeof editorPlan>; patch: (p: Partial<FloorplanPlan>) => void }) {
  const [die, setDie] = useState(plan.die_area_um.join(" "));
  const [core, setCore] = useState(plan.core_area_um.join(" "));
  const d = parseRect(die), c = parseRect(core);
  const valid = d && c && d[0] <= c[0] && d[1] <= c[1] && d[2] >= c[2] && d[3] >= c[3];
  return <form onSubmit={e => {
    e.preventDefault();
    if (valid) patch({ die_area_um: d, core_area_um: c });
  }}>
    <h3>Die & core</h3>
    <small>Enter lower-left and upper-right coordinates in µm (X₀ Y₀ X₁ Y₁).</small>
    <label>Die area<input value={die} onChange={e => setDie(e.target.value)} /></label>
    <label>Core area<input value={core} onChange={e => setCore(e.target.value)} /></label>
    {!valid && <small className="red">Use positive dimensions with the core inside the die.</small>}
    <button disabled={!valid}>Apply bounds</button>
    <NumberField name="Snap grid (µm)" min={0.000001} value={plan.snap_grid_um} change={snap_grid_um => patch({ snap_grid_um })} />
  </form>;
}

function PinEditor({ groups, save }: { groups: IoPinGroup[]; save: (groups: IoPinGroup[]) => void }) {
  const [edge, setEdge] = useState<PinEdge>("north");
  const [input, edit] = useState("");
  const [spacing, setSpacing] = useState(1);
  const first = groups.findIndex(g => g.edge === edge);
  function replace(i: number, next: IoPinGroup) {
    save(groups.flatMap((g, j) => i !== j ? [g] : next.patterns.length ? [next] : []));
  }
  return <>
    <h3>IO pin order</h3>
    <div className="fp-row">{edges.map(e => <button key={e} aria-pressed={e === edge}
      onClick={() => setEdge(e)}>{e[0].toUpperCase() + e.slice(1)}</button>)}</div>
    <form onSubmit={e => {
      e.preventDefault();
      const pattern = input.trim();
      if (!pattern) return;
      if (first < 0) save([...groups, { edge, patterns: [pattern], spacing_multiplier: spacing }]);
      else replace(first, { ...groups[first], patterns: [...groups[first].patterns, pattern] });
      edit("");
    }}>
      <label>Port or pattern<input placeholder="clk or data_.*" value={input} onChange={e => edit(e.target.value)} /></label>
      <button disabled={!input.trim()}>+ Assign to {edge}</button>
    </form>
    {first < 0 && <NumberField name="Spacing multiplier" min={0.01} value={spacing} change={setSpacing} />}
    {groups.map((g, i) => g.edge === edge && <div className="fp-group" key={i}>
      <NumberField name="Spacing multiplier" min={0.01} value={g.spacing_multiplier ?? 1}
        change={spacing_multiplier => replace(i, { ...g, spacing_multiplier })} />
      {g.patterns.map((pattern, j) => <div className="fp-row" key={j}>
        <code>{pattern}</code>
        <button aria-label={"Move " + pattern + " up"} disabled={!j} onClick={() => replace(i, reorder(g, j, -1))}><ArrowUp /></button>
        <button aria-label={"Move " + pattern + " down"} disabled={j === g.patterns.length - 1}
          onClick={() => replace(i, reorder(g, j, 1))}><ArrowDown /></button>
        <button aria-label={"Remove " + pattern} onClick={() => replace(i, { ...g, patterns: g.patterns.filter((_, k) => k !== j) })}><X /></button>
      </div>)}
    </div>)}
  </>;
}

function Inspector({ instances, selected, select, change, remove }: {
  instances: MacroInstancePlacement[];
  selected: number;
  select: (i: number) => void;
  change: (patch: Partial<MacroInstancePlacement>) => void;
  remove: () => void;
}) {
  const p = instances[selected];
  const [name, edit] = useState(p?.instance_name ?? "");
  if (!p) return <small>Place a macro from the library to edit its instance.</small>;
  function unique(value: string) {
    return !!value.trim() && !instances.some((m, i) => i !== selected && m.instance_name === value.trim());
  }
  const valid = unique(name);
  return <>
    <label>Instance<select value={selected} onChange={e => select(+e.target.value)}>
      {instances.map((m, i) => <option key={i} value={i}>{m.instance_name} · {m.macro_name}</option>)}
    </select></label>
    <label className="fp-lock"><input type="checkbox" checked={!!p.locked}
      onChange={e => change({ locked: e.target.checked })} /> Lock placement</label>
    <fieldset disabled={p.locked} className="fp-group">
      <label>RTL instance name<input value={name} aria-invalid={!valid} onChange={e => {
        const next = e.target.value;
        edit(next);
        if (unique(next))
          change({ instance_name: next.trim() });
      }} onBlur={() => edit(p.instance_name)} /></label>
      {!valid && <small className="red">Enter a unique name.</small>}
      <div className="fp-pair">
        <NumberField name="X (µm)" value={p.x_um} change={x_um => change({ x_um })} />
        <NumberField name="Y (µm)" value={p.y_um} change={y_um => change({ y_um })} />
      </div>
      <label>Orientation<select value={p.orientation} onChange={e => change({ orientation: e.target.value })}>
        {orientations.map(o => <option key={o}>{o}</option>)}
      </select></label>
      <div className="fp-row">
        {(["r", "h", "v"] as const).map(key => <button key={key} onClick={() => change({ orientation: orient(p.orientation, key) })}>
          {key === "r" ? "Rotate R" : "Flip " + key.toUpperCase()}
        </button>)}
      </div>
      <h3>Halo · µm</h3>
      <div className="fp-pair">{["Left", "Bottom", "Right", "Top"].map((side, i) =>
        <NumberField key={i} name={"Halo " + side} min={0} value={p.halo_um?.[i] ?? 0} change={value => {
          const halo: Rect = [...(p.halo_um ?? [0, 0, 0, 0])];
          halo[i] = value;
          change({ halo_um: halo.some(Boolean) ? halo : null });
        }} />)}</div>
      <button className="red" onClick={remove}>Remove instance</button>
    </fieldset>
  </>;
}

const panels = ["Library", "Inspector", "IO pins", "Bounds"] as const;

export function FloorplanEditor({ client, project, update, locked }: Props) {
  const editor = useRef<HTMLDivElement>(null);
  const [panel, show] = useState<typeof panels[number]>("Library");
  const [selected, select] = useState(0);
  const [paths, setPaths] = useState<string[]>([]);
  const [lef, setLef] = useState("");
  const [gds, setGds] = useState("");
  const [lib, setLib] = useState("");
  const [abstracts, setAbstracts] = useState(new Map<string, MacroLefInfo | string>());
  const [revision, refresh] = useState(0);
  const [treeError, fail] = useState("");
  const listId = useId();
  const validation = useValidation(client, project);
  const plan = editorPlan(project);
  const instances = plan.macro_placements;
  const current = instances[selected];
  const draft = abstracts.get(lef);
  const library = new Map<string, MacroLefInfo>();
  for (const macro of project.macros) {
    const info = abstracts.get(macro.lef_path);
    if (info && typeof info !== "string") library.set(macro.name, info);
  }

  useEffect(() => {
    let active = true;
    fail("");
    client.listWorkspaceTree().then(files => {
      if (active) setPaths(files.filter(f => !f.is_dir && /\.(lef|gds|gdsii|lib)$/i.test(f.path)).map(f => f.path));
    }, e => { if (active) fail(String(e)); });
    return () => { active = false; };
  }, [client, revision]);

  useEffect(() => {
    let active = true;
    const timer = setTimeout(() => {
      const needed = new Set(project.macros.map(m => m.lef_path));
      if (/\.lef$/i.test(lef)) needed.add(lef);
      for (const lef_path of needed) {
        if (abstracts.has(lef_path)) continue;
        client.inspectMacroLef({ lef_path }).then(info => {
          if (active) setAbstracts(prev => new Map(prev).set(lef_path, info));
        }, e => {
          if (active) setAbstracts(prev => new Map(prev).set(lef_path, String(e)));
        });
      }
    }, 100);
    return () => { active = false; clearTimeout(timer); };
  }, [client, project.macros, lef, revision]);

  function patch(changes: Partial<FloorplanPlan>) {
    update({ ...project, floorplan: patchPlan(project, changes) });
  }
  function move(index: number, p: MacroInstancePlacement) {
    patch({ macro_placements: instances.map((m, i) => i === index ? p : m) });
  }
  function place(name: string, info: MacroLefInfo) {
    const [x, y, right, top] = plan.core_area_um;
    const { width, height } = transform(info, "N");
    let n = 0;
    while (instances.some(m => m.instance_name === "u_" + name + n)) n++;
    const p = { macro_name: name, instance_name: "u_" + name + n, orientation: "N",
      x_um: snap((x + right - width) / 2, plan.snap_grid_um),
      y_um: snap((y + top - height) / 2, plan.snap_grid_um) };
    patch({ macro_placements: [...instances, p] });
    editor.current?.focus({ preventScroll: true });
    select(instances.length);
    show("Inspector");
  }
  function pick(label: string, suffix: string, value: string, set: (path: string) => void) {
    const id = listId + suffix;
    return <label>{label}<input list={id} value={value} placeholder={"Workspace path · ." + suffix}
      onChange={e => set(e.target.value)} autoComplete="off" spellCheck={false} />
      <datalist id={id}>{paths.filter(path => path.toLowerCase().endsWith("." + suffix)
        || (suffix === "gds" && /\.gdsii$/i.test(path))).map(path => <option key={path} value={path} />)}</datalist>
    </label>;
  }
  const duplicate = draft && typeof draft !== "string" && project.macros.some(m => m.name === draft.macro_name);

  return <div className="floorplan" ref={editor} tabIndex={-1} onKeyDown={e => {
    if (locked || !current || current.locked || e.ctrlKey || e.metaKey || e.altKey || e.repeat ||
      (e.target as Element).closest("input,select,textarea")) return;
    const key = e.key.toLowerCase();
    if (key === "r" || key === "h" || key === "v") {
      e.preventDefault();
      move(selected, { ...current, orientation: orient(current.orientation, key) });
    }
  }}>
    <div className="fp-stage">
      <div className="fp-legend"><span>µm · Snap {plan.snap_grid_um}</span>
        <span className="green">┄ Core</span><span className="amber">■ IO</span>
        <span>{instances.length} {instances.length === 1 ? "instance" : "instances"}</span>
        {current && <code className="purple">{current.instance_name} · {current.orientation}{current.locked && " · Locked"}</code>}</div>
      <FloorplanCanvas {...{ plan, library, selected, locked, move }} issues={validation.result?.issues ?? []}
        select={i => { select(i); show("Inspector"); }} />
    </div>
    <div className="fp-sidebar">
      <div className="fp-tabs">{panels.map(p => <button key={p} aria-pressed={panel === p} onClick={() => show(p)}>{p}</button>)}</div>
      <fieldset className="fp-body" key={panel} disabled={locked}>
        {panel === "Library" && <>
          <h3>Macro library<button className="push" title="Refresh workspace and LEFs"
            onClick={() => { setAbstracts(new Map()); refresh(r => r + 1); }}><RefreshCw /></button></h3>
          {project.macros.map((m, i) => {
            const info = library.get(m.name);
            const used = instances.some(p => p.macro_name === m.name);
            return <div className="fp-card" key={i}>
              <div className="fp-row"><code title={m.lef_path}>{m.name}</code>
                <button className="red" disabled={used} title={used ? "Remove its instances first" : "Remove macro"}
                  aria-label={"Remove " + m.name} onClick={() => update({ ...project, macros: project.macros.filter(v => v !== m) })}><X /></button></div>
              {info ? <small>{info.width_um} × {info.height_um} µm · {info.pins.length} pins</small>
                : <small className="amber">{String(abstracts.get(m.lef_path) ?? "Reading LEF…")}</small>}
              <button className="purple" disabled={!info} onClick={() => info && place(m.name, info)}>+ Place Instance</button>
            </div>;
          })}
          {treeError && <small className="amber">{treeError}</small>}
          {pick("LEF abstract", "lef", lef, setLef)}
          {typeof draft === "string" ? <small className="red">{draft}</small> : draft &&
            <small className={duplicate ? "amber" : "green"}>{draft.macro_name} · {draft.width_um} × {draft.height_um} µm
              {duplicate && " · Already in library"}</small>}
          {pick("GDS layout", "gds", gds, setGds)}
          {pick("Liberty (optional)", "lib", lib, setLib)}
          <button className="purple" disabled={!draft || typeof draft === "string" || !!duplicate || !/\.gds(ii)?$/i.test(gds) || (!!lib && !/\.lib$/i.test(lib))}
            onClick={() => {
              if (!draft || typeof draft === "string") return;
              update({ ...project, macros: [...project.macros, { name: draft.macro_name, lef_path: lef, gds_path: gds, lib_path: lib || null }] });
              setLef(""); setGds(""); setLib("");
            }}>+ Add Macro</button>
          {!project.floorplan?.die_area_um && <small>Review die and core in Bounds before placing. The first placement saves these dimensions.</small>}
        </>}
        {panel === "Inspector" && <Inspector key={selected} {...{ instances, selected, select }}
          change={fields => move(selected, { ...current, ...fields })}
          remove={() => { patch({ macro_placements: instances.filter((_, i) => i !== selected) }); select(0); show("Library"); }} />}
        {panel === "IO pins" && <PinEditor groups={plan.io_pin_groups} save={io_pin_groups => patch({ io_pin_groups })} />}
        {panel === "Bounds" && <Bounds {...{ plan, patch }} />}
      </fieldset>
    </div>
    <ValidationBar {...validation} />
  </div>;
}
