import { technicalInput } from "./desktopInput";
import { confirmAction } from "./confirmAction";
import { streamLayout } from "./layoutFormats";
import { friendlyError } from "./friendlyError";
import { FileBrowse } from "./FileBrowse";
import { fileSlots } from "./filePick";
import { attachMacro, removeMacro } from "./signoffModel";
import { importMacro, macroDirectory, type ImportedViews } from "./macroImport";
import { LastDigitalPackage, PackageMacro, ProjectPath } from "./PackageMacro";
import { BoundsSync } from "./BoundsSync";
import { CoreNotice } from "./CoreNotice";
import { lazy, Suspense, useContext, useEffect, useEffectEvent, useId, useRef, useState } from "react";
import { ArrowDown, ArrowUp, RefreshCw, X } from "lucide-react";
import type {
  FloorplanPlan, FloorplanValidationResponse, IoPinGroup, MacroInstancePlacement, MacroLefInfo, MacroPowerConfig, PinEdge, ProjectManifest, RtlMacroInstance,
} from "./contracts/protocol";
import {
  applyBounds, availableInstances, coreFor, detectedPower, edges, editorPlan, insetCore, layoutSources, normalizeFloorplan, orient, orientationKey, orientations, ownLayout,
  parseRect, patchPlan, projectBounds, reorder, seedPower, snap, transform, type Rect,
} from "./floorplan";
import { scanProjectTop } from "./rtlTools";
import { FloorplanCanvas } from "./FloorplanCanvas";
import { useUndo } from "./undoStack";
import { UndoControls } from "./UndoControls";
import type { OpenHighwayClient } from "./transport/client";
import "./floorplan.css";

const Padring = lazy(async () => ({ default: (await import("./Padring")).Padring }));

type Props = {
  client: OpenHighwayClient;
  project: ProjectManifest;
  update: (project: ProjectManifest) => void;
  locked: boolean;
  documents: string[];
  /** This project has a run of its own. */
  hasRuns: boolean;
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
        e => { if (active) fail(friendlyError(e)); },
      );
    }, 200);
    return () => { active = false; clearTimeout(timer); };
  }, [client, project]);
  return { result, error };
}

function ValidationBar({ result, error }: ReturnType<typeof useValidation>) {
  const priority = (code: string) => /unknown_macro_instance|rotat|pdn|psm.?0069/i.test(code);
  const issues = [...(result?.issues ?? [])].sort((a, b) => Number(priority(b.code)) - Number(priority(a.code)));
  const errors = issues.filter(i => i.severity === "error").length;
  const warnings = issues.filter(i => i.severity === "warning").length;
  return <div className="fp-validation" role="status">
    {error ? <span className="red">{error}</span> : !result ? "Validating…" : <>
      <strong>Macro coverage · {result.macro_coverage_pct == null ? "—" : result.macro_coverage_pct.toFixed(1) + "%"}</strong>
      <span className={errors ? "red" : "green"}>{errors} errors</span>
      <span className={warnings ? "amber" : "muted"}>{warnings} warnings</span>
      {issues.map((issue, i) => <span key={i} title={issue.message} data-code={issue.code}
        className={issue.severity === "error" ? "red" : "amber"}>
        {issue.code === "macro_missing_power_pins"
          ? <>{issue.instance_name && issue.instance_name + " · "}Set VDD and GND pins in Library</>
          : <><b>{issue.code} {issue.instance_name}</b> · {issue.message}</>}
      </span>)}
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

function Bounds({ explicit, plan, client, documents, suggested, locked, patch, apply }: Pick<Props, "client" | "documents" | "locked"> & {
  explicit: ReturnType<typeof projectBounds>;
  /** Latest layout of this project. Empty until it has run. */
  suggested: string;
  plan: ReturnType<typeof editorPlan>;
  patch: (p: Partial<FloorplanPlan>) => void;
  apply: (die?: Rect, core?: Rect) => void;
}) {
  const [die, setDie] = useState<string>();
  const [core, setCore] = useState<string>();
  const [chosen, choose] = useState<string>();
  const [request, load] = useState("");
  const [error, fail] = useState("");
  const path = chosen ?? suggested;
  const listId = useId();
  const current = { die: plan.die_area_um, core: plan.core_area_um };
  const [before, setBefore] = useState(current);
  const outerText = die ?? explicit.die?.join(" ") ?? "";
  const d = parseRect(outerText);
  const c = core === undefined ? die !== undefined && d ? coreFor(d, current) : explicit.core : parseRect(core);
  const auto = !outerText.trim();
  const valid = auto || (d && (!c ? !core?.trim() : d[0] <= c[0] && d[1] <= c[1] && d[2] >= c[2] && d[3] >= c[3]));

  function commit(outer?: Rect, inner?: Rect) {
    setBefore(current);
    apply(outer, inner);
    setDie(undefined);
    setCore(undefined);
    fail("");
  }

  // Apply to the latest project, including edits made in the other split pane.
  const imported = useEffectEvent((bounds: Rect) => {
    const rect = parseRect(bounds);
    if (!rect) throw new Error("This layout has no usable die bounds.");
    if (!locked) commit(rect, insetCore(rect));
  });
  useEffect(() => {
    if (!request) return;
    let active = true;
    client.describeLayout(request).then(info => {
      if (active) imported(info.bounds_um);
    }).catch(e => { if (active) fail(friendlyError(e)); })
      .finally(() => { if (active) load(""); });
    return () => { active = false; };
  }, [request, client]);

  return <form onSubmit={e => {
    e.preventDefault();
    if (valid && !request) commit(d, auto ? undefined : c);
  }}>
    <h3>Die & core</h3>
    <label>Layout document<input {...technicalInput} list={listId} value={path} title={path} disabled={!!request}
      placeholder="Workspace DEF, GDS or OASIS path" onChange={e => { choose(e.target.value); fail(""); }} /></label>
    <datalist id={listId}>{documents.map(doc => <option key={doc} value={doc} />)}</datalist>
    <button type="button" className="purple" disabled={!!request || !path.trim()}
      onClick={() => { fail(""); load(path.trim()); }}>{request ? "Reading layout…" : "Import Bounds from Layout"}</button>
    {error && <small className="red" role="alert">{error}</small>}
    <small>Import sets the die and a 5% core inset. Coordinates are in µm (X₀ Y₀ X₁ Y₁).</small>
    <label>Die area<input {...technicalInput} disabled={!!request} placeholder="Automatic" value={outerText} onChange={e => setDie(e.target.value)} /></label>
    <label>Core area<input {...technicalInput} disabled={!!request || auto} placeholder="Automatic" value={auto ? "" : core ?? c?.join(" ") ?? ""} onChange={e => setCore(e.target.value)} /></label>
    <CoreNotice before={die === undefined ? before : current} now={{ die: d, core: c }} />
    {!valid && <small className="red">Use positive dimensions with the core inside the die.</small>}
    <button disabled={!valid || !!request}>Apply bounds</button>
    <button type="button" disabled={!!request} onClick={() => commit()}>Clear bounds · Use Core Utilization</button>
    <NumberField name="Snap grid (µm)" min={0.000001} value={plan.snap_grid_um} change={snap_grid_um => patch({ snap_grid_um })} />
  </form>;
}

function PowerPins({ power, change }: {
  power?: MacroPowerConfig | null;
  change: (power: MacroPowerConfig) => void;
}) {
  const pins = power ?? { vdd_pin: "", gnd_pin: "", connect_pdn: true };
  return <>
    <div className="fp-pair">
      <label>VDD Pin<input {...technicalInput} value={pins.vdd_pin}
        onChange={e => change({ ...pins, vdd_pin: e.target.value })} /></label>
      <label>GND Pin<input {...technicalInput} value={pins.gnd_pin}
        onChange={e => change({ ...pins, gnd_pin: e.target.value })} /></label>
    </div>
    <label className="fp-lock"><input type="checkbox" checked={pins.connect_pdn !== false}
      onChange={e => change({ ...pins, connect_pdn: e.target.checked })} /> Auto-connect PDN</label>
  </>;
}

function PinEditor({ groups, save }: { groups: IoPinGroup[]; save: (groups: IoPinGroup[], removed?: string) => void }) {
  const [edge, setEdge] = useState<PinEdge>("north");
  const [input, edit] = useState("");
  const [spacing, setSpacing] = useState(1);
  const first = groups.findIndex(g => g.edge === edge);
  function replace(i: number, next: IoPinGroup, removed?: string) {
    save(groups.flatMap((g, j) => i !== j ? [g] : next.patterns.length ? [next] : []), removed);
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
      <label>Port or pattern<input {...technicalInput} placeholder="clk or data_.*" value={input} onChange={e => edit(e.target.value)} /></label>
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
        <button aria-label={"Remove " + pattern} onClick={() => replace(i, { ...g, patterns: g.patterns.filter((_, k) => k !== j) }, "Removed " + pattern + " from " + edge)}><X /></button>
      </div>)}
    </div>)}
  </>;
}

function Inspector({ instances, detected, selected, select, change, remove }: {
  detected: RtlMacroInstance[];
  instances: MacroInstancePlacement[];
  selected: number;
  select: (i: number) => void;
  change: (patch: Partial<MacroInstancePlacement>) => void;
  remove: () => void;
}) {
  const listId = useId();
  const p = instances[selected];
  const [draft, edit] = useState<string>();
  const name = draft ?? p?.instance_name ?? "";
  if (!p) return <small>Place a macro from the library to edit its instance.</small>;
  function unique(value: string) {
    return !!value.trim() && !instances.some((m, i) => i !== selected && m.instance_name === value.trim());
  }
  const valid = unique(name);
  const choices = availableInstances(p.macro_name, detected, instances, selected);
  return <>
    <label>Instance<select value={selected} onChange={e => select(+e.target.value)}>
      {instances.map((m, i) => <option key={i} value={i}>{m.instance_name} · {m.macro_name}</option>)}
    </select></label>
    <label className="fp-lock"><input type="checkbox" checked={!!p.locked}
      onChange={e => change({ locked: e.target.checked })} /> Lock placement</label>
    <fieldset disabled={p.locked} className="fp-group">
      <label>RTL instance name<input {...technicalInput} list={listId} autoComplete="off" value={name} aria-invalid={!valid} onChange={e => {
        const next = e.target.value;
        edit(next);
        if (unique(next))
          change({ instance_name: next.trim() });
      }} onBlur={() => edit(undefined)} /></label>
      <datalist id={listId}>{choices.map(value => <option key={value} value={value} />)}</datalist>
      {!valid ? <small className="red">Enter a unique name.</small> : !choices.includes(name) &&
        <small className="amber">No matching RTL instance detected. Verify this name before running the flow.</small>}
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

export function FloorplanEditor({ client, project, update, locked, documents, hasRuns }: Props) {
  const editor = useRef<HTMLDivElement>(null);
  const [ring, showRing] = useState(false);
  const [panel, show] = useState<typeof panels[number]>("Library");
  const [selected, select] = useState(0);
  const [paths, setPaths] = useState<string[]>([]);
  const [editing, editViews] = useState<string>();
  const [lef, setLef] = useState("");
  const [gds, setGds] = useState("");
  const [lib, setLib] = useState("");
  const [abstracts, setAbstracts] = useState(new Map<string, MacroLefInfo | string>());
  const [revision, refresh] = useState(0);
  const [treeError, fail] = useState("");
  const listId = useId();
  const validation = useValidation(client, project);
  const undo = useUndo(project, update, locked, client, fail);
  const picked = useRef<ImportedViews[]>([]);
  const [detected, setDetected] = useState<RtlMacroInstance[]>();
  const [scanError, setScanError] = useState("");
  const { lastPackage: pack } = useContext(LastDigitalPackage);
  const projectPath = useContext(ProjectPath);
  const [attaching, setAttaching] = useState(false);
  const [attachError, setAttachError] = useState("");
  async function attachPackage() {
    if (!pack || locked || attaching) return;
    setAttachError("");
    setAttaching(true);
    try {
      const name = pack.result.macro_reference.name;
      const previous = project.macros.find(m => m.name === name);
      const confirm = () => confirmAction("Replace the project views for " + name + "? The previous files will be kept for Undo.");
      if (previous && !await confirm()) return;
      const versions: ImportedViews[] = [];
      const result = await importMacro(client, pack, projectPath, previous ? async () => true : confirm, v => versions.push(v));
      if (!previous) undo.replaceViews(attachMacro(project, result, true), versions);
      else {
        const stub = result.blackbox_verilog_path;
        const oldStub = previous.lef_path.replace(/\.lef$/i, ".bb.v");
        const source_files = stub ? [...new Set([...project.source_files.filter(p => p !== oldStub), stub])] : project.source_files;
        const macros = project.macros.map(m => m === previous ? result.macro_reference : m);
        undo.replaceViews({ ...project, source_files, macros }, versions);
      }
      refresh(r => r + 1);
    } catch (e) {
      setAttachError(friendlyError(e));
    } finally {
      setAttaching(false);
    }
  }
  const hasMacros = project.macros.length > 0;
  useEffect(() => {
    setDetected(undefined);
    setScanError("");
    if (!hasMacros) return;
    let active = true;
    scanProjectTop(client, project, revision > 0).then(report => {
      if (active) setDetected(report.macro_instances ?? []);
    }, e => {
      if (active) {
        setScanError(friendlyError(e));
        setDetected([]);
      }
    });
    return () => { active = false; };
  }, [client, project.id, project.top_module, project.source_files, hasMacros, revision]);

  const plan = editorPlan(project);
  const layouts = layoutSources(documents, paths);
  const suggested = ownLayout(documents, project.id, hasRuns);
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
      if (active) setPaths(files.filter(f => !f.is_dir && /\.(lef|gds|gdsii|oas|oasis|mag|lib(?:\.gz)?|def)$/i.test(f.path)).map(f => f.path));
    }, e => { if (active) fail(friendlyError(e)); });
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
          if (active) setAbstracts(prev => new Map(prev).set(lef_path, friendlyError(e)));
        });
      }
    }, 100);
    return () => { active = false; clearTimeout(timer); };
  }, [client, project.macros, lef, revision]);

  // Detected power pins fill in on their own, so they are not an undo step.
  useEffect(() => {
    if (locked) return;
    const macros = seedPower(project.macros, abstracts);
    if (macros.some((m, i) => m !== project.macros[i])) update({ ...project, macros });
  }, [abstracts, project, locked, update]);

  function patch(changes: Partial<FloorplanPlan>, removed?: string, held = false) {
    undo.edit({ ...project, floorplan: patchPlan(project, changes) }, removed, held);
  }
  function move(index: number, p: MacroInstancePlacement, held = false) {
    patch({ macro_placements: instances.map((m, i) => i === index ? p : m) }, undefined, held);
  }
  function place(name: string, info: MacroLefInfo) {
    const [x, y, right, top] = plan.core_area_um;
    const { width, height } = transform(info, "N");
    let [instance_name] = availableInstances(name, detected ?? [], instances);
    if (!instance_name) {
      let n = 0;
      do { instance_name = "u_" + name + n++; } while (instances.some(m => m.instance_name === instance_name));
    }
    const p = { macro_name: name, instance_name, orientation: "N",
      x_um: snap((x + right - width) / 2, plan.snap_grid_um),
      y_um: snap((y + top - height) / 2, plan.snap_grid_um) };
    patch({ macro_placements: [...instances, p] });
    editor.current?.focus({ preventScroll: true });
    select(instances.length);
    show("Inspector");
  }
  function pick(label: string, suffix: "lef" | "gds" | "lib", value: string, set: (path: string) => void) {
    const id = listId + suffix;
    return <div><label>{label}<input {...technicalInput} list={id} value={value} placeholder={suffix === "gds" ? "GDS or OASIS path" : "Workspace path · ." + suffix}
      onChange={e => set(e.target.value)} autoComplete="off" /></label>
      <FileBrowse client={client} slot={{ ...fileSlots[suffix], versionOnConflict: !!editing,
        folder: editing ? macroDirectory(projectPath, editing) : fileSlots[suffix].folder,
        onVersion: views => picked.current.push(views) }} apply={([file]) => set(file)} />
      <datalist id={id}>{paths.filter(path => path.toLowerCase().endsWith("." + suffix)
        || (suffix === "lib" && /\.lib\.gz$/i.test(path))
        || (suffix === "gds" && streamLayout.test(path))).map(path => <option key={path} value={path} />)}</datalist>
    </div>;
  }
  function resetViews() {
    picked.current = [];
    editViews(undefined);
    setLef(""); setGds(""); setLib("");
  }
  const existing = project.macros.find(m => m.name === editing);
  const unchangedLef = !!existing && existing.lef_path === lef;
  const duplicate = draft && typeof draft !== "string" && project.macros.some(m => m.name === draft.macro_name);

  if (ring) return <Suspense fallback="Loading padring…">
    <Padring {...{ project, client, locked, undo }} close={() => showRing(false)}
      save={(padring, removed) => undo.edit({ ...project, floorplan: normalizeFloorplan(patchPlan(project, { padring })) }, removed)} />
  </Suspense>;
  return <div className="floorplan" ref={editor} tabIndex={-1} onKeyDown={e => {
    if (locked || !current || current.locked || e.ctrlKey || e.metaKey || e.altKey ||
      (e.target as Element).closest("input,select,textarea,[contenteditable]")) return;
    const transformKey = orientationKey(e);
    const key = e.key.toLowerCase();
    const step = e.shiftKey ? 10 : 1;
    const dx = key === "arrowleft" ? -step : key === "arrowright" ? step : 0;
    const dy = key === "arrowdown" ? -step : key === "arrowup" ? step : 0;
    if (dx || dy) {
      e.preventDefault();
      // Holding an arrow key keeps nudging. Undo takes the whole move back.
      move(selected, { ...current, x_um: current.x_um + dx, y_um: current.y_um + dy }, e.repeat);
    } else if (transformKey) {
      e.preventDefault();
      move(selected, { ...current, orientation: orient(current.orientation, transformKey) });
    }
  }}>
    <div className="fp-stage">
      <div className="fp-legend"><button className="purple" onClick={() => showRing(true)}>I/O Padring</button>
        <UndoControls {...undo} />
        <span>µm · Snap {plan.snap_grid_um}</span>
        <span className="green">┄ Core</span><span className="amber">■ IO</span>
        <span>{instances.length} {instances.length === 1 ? "instance" : "instances"}</span>
        {current && <code className="purple">{current.instance_name} · {current.orientation}{current.locked && " · Locked"}</code>}
        <BoundsSync project={project} disabled={locked} apply={undo.edit} /></div>
      <FloorplanCanvas {...{ plan, library, selected, locked, move }} issues={validation.result?.issues ?? []}
        select={i => { select(i); show("Inspector"); }} />
    </div>
    <div className="fp-sidebar">
      <div className="fp-tabs">{panels.map(p => <button key={p} aria-pressed={panel === p} onClick={() => show(p)}>{p}</button>)}</div>
      <fieldset className="fp-body" key={panel} disabled={locked}>
        {panel === "Library" && <>
          {project.domain !== "digital" && <PackageMacro {...{ client, project, locked }} update={undo.edit} />}
          <h3>Macro library<button className="push" title="Refresh workspace and LEFs"
            onClick={() => { setAbstracts(new Map()); refresh(r => r + 1); }}><RefreshCw /></button></h3>
          {!projectBounds(project).die && suggested &&
            <button className="purple" title={suggested} onClick={() => show("Bounds")}>
              Use {suggested.split(/[\\/]/).pop()} in Bounds
            </button>}
          {pack && pack.pdk === project.pdk && pack.result.macro_reference.name !== project.top_module &&
            <button className="purple" disabled={locked || attaching} onClick={attachPackage}>
              {project.macros.some(m => m.name === pack.result.macro_reference.name) ? "Update" : "+ Attach"} {pack.result.macro_name}
            </button>}
          {attachError && <small role="alert" className="amber">{attachError}</small>}
          {hasMacros && !detected && <small role="status">Scanning RTL instances…</small>}
          {scanError && <small className="amber" role="alert">RTL scan failed. Enter names manually. {scanError}</small>}
          {project.macros.map((m, i) => {
            const info = library.get(m.name);
            const used = instances.some(p => p.macro_name === m.name);
            return <div className="fp-card" key={i}>
              <div className="fp-row"><code title={m.lef_path}>{m.name}</code>
                {m.kind && <span className={"digital-badge " + ({ digital: "blue", analog: "purple", memory: "green" })[m.kind]}>
                  {m.kind[0].toUpperCase() + m.kind.slice(1)}
                </span>}
                <button className="red" disabled={used} title={used ? "Remove its instances first" : "Remove macro"}
                  aria-label={"Remove " + m.name} onClick={() => undo.edit(removeMacro(project, m), "Removed macro " + m.name)}><X /></button></div>
              {info ? <small>{info.width_um} × {info.height_um} µm · {info.pins.length} pins</small>
                : <small className="amber">{String(abstracts.get(m.lef_path) ?? "Reading LEF…")}</small>}
              <button title={[m.lef_path, m.gds_path, m.lib_path].filter(Boolean).join("\n")} onClick={() => {
                picked.current = [];
                editViews(m.name);
                setLef(m.lef_path); setGds(m.gds_path); setLib(m.lib_path ?? "");
              }}>Edit views · {m.name}</button>
              <PowerPins power={m.power} change={power => undo.edit({
                ...project, macros: project.macros.map((macro, index) => index === i ? { ...macro, power } : macro),
              })} />
              <button className="purple" disabled={!info || !detected} onClick={() => info && place(m.name, info)}>+ Place Instance</button>
            </div>;
          })}
          {treeError && <small className="amber">{treeError}</small>}
          {editing && <h3>Editing {editing}<button onClick={resetViews}>Cancel</button></h3>}
          {pick("LEF abstract", "lef", lef, setLef)}
          {typeof draft === "string" ? <small className="red">{draft}</small> : draft &&
            <small className={duplicate ? "amber" : "green"}>{draft.macro_name} · {draft.width_um} × {draft.height_um} µm
              {editing ? draft.macro_name !== editing && " · Choose a LEF for " + editing : duplicate && " · Already in library"}</small>}
          {pick("GDS layout", "gds", gds, setGds)}
          {pick("Liberty (optional)", "lib", lib, setLib)}
          <button className="purple" disabled={(!unchangedLef && (!draft || typeof draft === "string" ||
            (editing ? !existing || draft.macro_name !== editing : !!duplicate))) || !streamLayout.test(gds) || (!!lib && !/\.lib(?:\.gz)?$/i.test(lib))}
            onClick={() => {
              const views = { lef_path: lef, gds_path: gds, lib_path: lib || null };
              if (existing) {
                const macros = project.macros.map(m => m === existing ? { ...m, ...views } : m);
                const versions = picked.current.filter(v => v.paths.some(path => Object.values(views).includes(path)));
                undo.replaceViews({ ...project, macros }, versions);
              } else if (!editing && draft && typeof draft !== "string") {
                const macro = { name: draft.macro_name, ...views, power: detectedPower(draft) };
                undo.edit({ ...project, macros: [...project.macros, macro] });
              }
              resetViews();
            }}>{editing ? "Update views" : "+ Add Macro"}</button>
          {!project.floorplan?.die_area_um && <small>Review die and core in Bounds before placing. The first placement saves these dimensions.</small>}
        </>}
        {panel === "Inspector" && <Inspector key={selected} detected={detected ?? []} {...{ instances, selected, select }}
          change={fields => move(selected, { ...current, ...fields })}
          remove={() => { patch({ macro_placements: instances.filter((_, i) => i !== selected) }, "Removed " + current.instance_name); select(0); show("Library"); }} />}
        {panel === "IO pins" && <PinEditor groups={plan.io_pin_groups} save={(io_pin_groups, removed) => patch({ io_pin_groups }, removed)} />}
        {panel === "Bounds" && <Bounds explicit={projectBounds(project)} {...{ plan, patch, client, locked, suggested }} documents={layouts}
          apply={(die, core) => undo.edit(applyBounds(project, die, core))} />}
      </fieldset>
    </div>
    <ValidationBar {...validation} />
  </div>;
}
