import { technicalInput } from "./desktopInput";
import { confirmAction } from "./confirmAction";
import { friendlyError } from "./friendlyError";
import { useContext, useEffect, useState } from "react";
import { ArrowDown, ArrowLeft, ArrowUp, Plus, X } from "lucide-react";
import type { PadPlacement, PadRole, PadringPlan, PadringGenerateResponse, PinEdge, ProjectManifest } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { edges } from "./floorplan";
import { scanProjectTop } from "./rtlTools";
import type { Undo } from "./undoStack";
import { UndoControls } from "./UndoControls";
import { PaneVisible } from "./Pane";
import { addPad, importRtlPorts, initialRing, movePad, onEdge, padCenters } from "./padringModel";

const roles: Record<PadRole, string> = {
  digital_in: "Digital In", digital_out: "Digital Out", digital_inout: "Digital Inout", analog_io: "Analog IO",
  vdd_core: "VDD Core", vss_core: "VSS Core", vdd_io: "VDD IO", vss_io: "VSS IO",
  avdd: "AVDD", avss: "AVSS", corner: "Corner", spacer: "Spacer",
};
const colors = { Digital: "#6baaff", Analog: "#54d7a4", Power: "#f3b95e", Corner: "#aa96ff", Spacer: "#677089" };
const sideName = (edge: PinEdge) => edge[0].toUpperCase() + edge.slice(1);
function color(role: PadRole) {
  if (role.startsWith("digital")) return colors.Digital;
  if (role === "analog_io") return colors.Analog;
  if (role === "spacer") return colors.Spacer;
  if (role === "corner") return colors.Corner;
  return colors.Power;
}

function RingDiagram({ plan }: { plan: PadringPlan }) {
  const { die_width_um: w, die_height_um: h, pad_ring_margin_um: m, pads = [] } = plan;
  if (!(m > 0 && 2 * m < Math.min(w, h))) return <p>Enter die dimensions and a positive margin that leaves room for the core.</p>;
  const scale = 320 / Math.max(w, h);
  const width = w * scale, height = h * scale, margin = m * scale;
  const corner = Math.min(margin, 32);
  return <div className="ring-diagram">
    <svg viewBox={[-30, -30, width + 60, height + 60].join(" ")} role="img" aria-label="Padring ring diagram">
      <rect width={width} height={height} fill="#151d30" stroke="#586782" />
      <rect x={margin} y={margin} width={width - margin * 2} height={height - margin * 2}
        fill="#142a30" stroke={colors.Analog} strokeDasharray="4 3" />
      <g textAnchor="middle" fill="#c9d5ec" fontSize="11">
        <text x={width / 2} y={height / 2 - 4}>CORE</text>
        <text x={width / 2} y={height / 2 + 13}>{+(w - 2 * m).toFixed(2)} × {+(h - 2 * m).toFixed(2)} µm</text>
        <text x={width / 2} y={-10}>N</text><text x={width / 2} y={height + 18}>S</text>
        <text x={-14} y={height / 2}>W</text><text x={width + 14} y={height / 2}>E</text>
      </g>
      {[0, width - corner].map(x => [0, height - corner].map(y =>
        <rect key={x + "-" + y} x={x} y={y} width={corner} height={corner} fill={colors.Corner} opacity=".75">
          <title>{plan.corner_cell || "PDK corner"}</title>
        </rect>))}
      {edges.map(edge => {
        const row = onEdge(pads, edge);
        if (!row.length) return null;
        const vertical = edge === "east" || edge === "west";
        const length = vertical ? height : width;
        const pitch = plan.pad_pitch_um && plan.pad_pitch_um > 0 ? plan.pad_pitch_um * scale : undefined;
        const size = Math.min((pitch || Infinity) * .84, (length - 2 * corner) / row.length * .84, 28, margin * .86);
        const centers = padCenters(length, row.length, corner, size, pitch);
        return row.map((p, i) => {
          const pos = centers[i];
          const x = vertical ? edge === "east" ? width - corner / 2 : corner / 2 : pos;
          const y = vertical ? height - pos : edge === "north" ? corner / 2 : height - corner / 2;
          return <g key={edge + i} transform={"translate(" + x + "," + y + ")"} data-role={p.role}>
            <title>{p.instance_name} · {roles[p.role]} {p.signal_name}</title>
            <rect x={-size / 2} y={-size / 2} width={size} height={size} rx={2} fill={color(p.role)} />
            {p.bondpad !== false && <circle r={size * .26} fill="#152039" stroke="white" />}
          </g>;
        });
      })}
    </svg>
    <div className="ade-row">{Object.entries(colors).map(([name, c]) => <span key={name} style={{ color: c }}>■ {name}</span>)} ○ Bondpad</div>
  </div>;
}

export function Padring({ project, client, undo, save, close, locked }: {
  project: ProjectManifest; client: OpenHighwayClient; undo: Undo;
  save: (ring: PadringPlan, removed?: string) => void; close: () => void; locked: boolean;
}) {
  const [edge, choose] = useState<PinEdge>("north");
  const [generating, pending] = useState(false);
  const [scanRequest, setScanRequest] = useState<ProjectManifest>();
  const scanning = !!scanRequest;
  const [summary, report] = useState("");
  const busy = generating || scanning;
  const [error, fail] = useState("");
  const [preview, show] = useState<{ project: ProjectManifest; data: PadringGenerateResponse; write: boolean }>();
  const visible = useContext(PaneVisible);
  const plan = initialRing(project);
  const pads = plan.pads ?? [];
  const row = onEdge(pads, edge);
  const result = preview?.project === project ? preview.data : undefined;
  function patch(fields: Partial<PadringPlan>, removed?: string) {
    fail("");
    report("");
    save({ ...plan, ...fields }, removed);
  }
  // Discard a pending result if another pane edits or locks the project, or this one is hidden.
  useEffect(() => {
    if (!scanRequest) return;
    if (locked || !visible || scanRequest !== project) { setScanRequest(undefined); return; }
    let active = true;
    async function importPorts() {
      try {
        const result = await scanProjectTop(client, project);
        if (!active) return;
        const next = importRtlPorts(pads, result.top_ports ?? []);
        const count = next.length - pads.length;
        if (count > 256 && !await confirmAction("Add " + count + " pads from RTL? Existing pads will be kept.")) return;
        if (!active) return;
        if (count) patch({ pads: next });
        report(count ? "Added " + count + " pads. Existing pads kept." : "All RTL signals are already mapped.");
      } catch (e) { if (active) fail(friendlyError(e)); }
      finally { if (active) setScanRequest(undefined); }
    }
    void importPorts();
    return () => { active = false; };
  }, [scanRequest, client, project, locked, visible]);

  async function generate(write_files: boolean) {
    pending(true);
    fail("");
    show(undefined);
    try {
      const data = await client.generatePadring({ project, padring: plan, write_files });
      show({ project, data, write: write_files });
    } catch (e) { fail(friendlyError(e)); }
    finally { pending(false); }
  }
  return <div className="floorplan ade padring">
    <div className="ade-row">
      <button onClick={close}><ArrowLeft />Macro Placement</button>
      <h3>Full-Chip I/O Padring</h3>
      <button className="purple" disabled={locked || busy || !plan.enabled}
        title="Append unmapped top-level signals and preserve existing pads"
        onClick={() => { fail(""); report(""); setScanRequest(project); }}>Import RTL Ports</button>
      <UndoControls {...undo} />
      <label className="push"><input type="checkbox" checked={!!plan.enabled} disabled={locked || busy}
        onChange={e => patch({ enabled: e.target.checked })} />Enable Full-Chip Padring</label>
    </div>
    {!plan.enabled && <small>Enable Full-Chip Padring above to edit pads and generate files.</small>}
    {scanning && <small role="status">Scanning RTL ports…</small>}
    {summary && <small role="status">{summary}</small>}
    {error && <div role="alert" className="red">{error}</div>}
    <div className="ring-grid">
      <div className="ade-card">
        <div className="ade-row"><b>Die &amp; core</b><small className="push">{pads.length} pads · µm</small></div>
        <RingDiagram plan={plan} />
      </div>
      <div className="ade-card">
        <fieldset disabled={locked || busy || !plan.enabled} className="ade-fields">
          {([["die_width_um", "Die Width"], ["die_height_um", "Die Height"], ["pad_ring_margin_um", "Pad Ring Margin"],
            ["pad_pitch_um", "Pad Pitch"]] as const).map(([key, label]) =>
            <label key={key}>{label} (µm)<input type="number" step="any" min={0} value={plan[key] || ""}
              placeholder={key === "pad_pitch_um" ? "PDK default" : "Required"}
              onChange={e => patch({ [key]: !e.target.value && key === "pad_pitch_um" ? null : +e.target.value })} /></label>)}
        </fieldset>
        <div className="ade-row">{edges.map(side => <button key={side} aria-pressed={edge === side}
          onClick={() => choose(side)}>{sideName(side)} · {onEdge(pads, side).length}</button>)}</div>
        <fieldset className="ring-list" disabled={locked || busy || !plan.enabled}>
          {row.map((p, i) => {
            const edit = (fields: Partial<PadPlacement>) => patch({ pads: pads.map(v => v === p ? { ...v, ...fields } : v) });
            return <div className="ade-card" key={i} style={{ borderLeftColor: color(p.role) }}>
              <div className="ade-fields">
                <label>Instance<input {...technicalInput} value={p.instance_name} onChange={e => edit({ instance_name: e.target.value })} /></label>
                <label>Role<select value={p.role} onChange={e => edit({ role: e.target.value as PadRole })}>
                  {Object.entries(roles).map(([key, value]) => <option key={key} value={key}>{value}</option>)}
                </select></label>
                <label>Signal<input {...technicalInput} value={p.signal_name ?? ""} onChange={e => edit({ signal_name: e.target.value || null })} /></label>
                <label>Cell Override<input {...technicalInput} placeholder="PDK default" value={p.cell_name ?? ""} onChange={e => edit({ cell_name: e.target.value || null })} /></label>
              </div>
              <div className="ade-row">
                <label><input type="checkbox" checked={p.bondpad !== false} onChange={e => edit({ bondpad: e.target.checked })} />Bondpad</label>
                <select aria-label="Pad edge" value={edge} onChange={e => {
                  const side = e.target.value as PinEdge;
                  patch({ pads: movePad(pads, p, side) });
                  choose(side);
                }}>{edges.map(side => <option key={side} value={side}>{sideName(side)}</option>)}</select>
                <button className="push" aria-label="Move pad up" disabled={!i} onClick={() => patch({ pads: movePad(pads, p, edge, i - 1) })}><ArrowUp /></button>
                <button aria-label="Move pad down" disabled={i === row.length - 1} onClick={() => patch({ pads: movePad(pads, p, edge, i + 1) })}><ArrowDown /></button>
                <button aria-label="Remove pad" onClick={() => patch({ pads: movePad(pads, p) }, "Removed pad " + p.instance_name)}><X /></button>
              </div>
            </div>;
          })}
          <button onClick={() => patch({ pads: addPad(pads, edge) })}><Plus />Add Pad</button>
        </fieldset>
      </div>
    </div>
    <div className="ade-row actions">
      <button disabled={!plan.enabled || busy} onClick={() => void generate(false)}>Validate &amp; Preview</button>
      <button className="primary" disabled={!plan.enabled || locked || busy || result?.valid === false}
        onClick={() => void generate(true)}>Generate Padring Files</button>
      {generating && "Checking padring…"}
    </div>
    {result && <div className="ade-card">
      <b role="status" className={result.valid ? "green" : "red"}>
        {result.valid ? preview?.write ? "Generated" : "Valid preview" : "Invalid padring"} · {result.pad_count} pads
      </b>
      {result.issues.map((issue, i) => <div key={i} className={issue.severity === "error" ? "red" : "amber"}>
        {issue.code} · {issue.instance_name} {issue.message}
      </div>)}
      {Object.entries(result.files).map(([file, content]) => <details key={file} open={!file.endsWith(".json")}>
        <summary>{file}</summary><pre>{content}</pre>
      </details>)}
    </div>}
  </div>;
}
