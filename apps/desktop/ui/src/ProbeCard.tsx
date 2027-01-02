import { useEffect, useState } from "react";
import type { AnalogOpReport, SchematicProbeTarget } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { circuitMismatch, probeDevice } from "./schematicProbes";

const metrics = [
  ["gm_us", "gm", "µS"], ["id_ua", "Id", "µA"], ["vgs_v", "Vgs", "V"],
  ["vds_v", "Vds", "V"], ["vth_v", "Vth", "V"], ["headroom_v", "Headroom", "V"],
] as const;

export function ProbeCard({ path, client, projectId, target, plotNet, close }: {
  path: string; client: OpenHighwayClient; projectId: string; target: SchematicProbeTarget;
  plotNet: (name: string, corner?: string) => void; close: () => void;
}) {
  const [report, setReport] = useState<AnalogOpReport | null>();
  useEffect(() => {
    setReport(undefined);
    let live = true;
    client.getAnalogOpReport({ project_id: projectId }).then(
      data => { if (live) setReport(data); }, () => { if (live) setReport(null); });
    return () => { live = false; };
  }, [client, projectId, target]);
  const mismatch = report && circuitMismatch(report, path);
  const device = report && !mismatch && probeDevice(report.devices, target);
  return <div className="ade ade-card probe-card" role="dialog" aria-label={"Probe " + target.name}
    onPointerDown={e => e.stopPropagation()}>
    <div className="ade-row">
      <strong>{target.kind === "device" ? ".op" : "Net"} · {target.name}</strong>
      <button className="push" aria-label="Close probe" onClick={close}>×</button>
    </div>
    {target.kind === "net" ?
      <button disabled={report === undefined} onClick={() => { close(); plotNet(target.name, mismatch ? undefined : report?.corner); }}>Plot v({target.name}) in Waveforms</button>
      : mismatch ? <small role="status" className="amber">{mismatch}</small> : device ? <>
        <small>{device.instance} · {device.model} · {report?.corner}</small>
        <div className="ade-row">Region <span className={"ade-badge " + device.region}>{device.region.replaceAll("_", " ")}</span></div>
        <div className="ade-stats">{metrics.map(([key, label, unit]) => {
          const value = device[key];
          return value != null && <div key={key}>{label}<code>{Number(value.toPrecision(4))} {unit}</code></div>;
        })}</div>
      </> : report === undefined ? "Reading operating point…" : report?.devices.length
        ? "No matching device in the latest operating point." : "Run OP analysis to inspect device bias"}
  </div>;
}
