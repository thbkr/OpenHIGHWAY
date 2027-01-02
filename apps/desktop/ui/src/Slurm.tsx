import { confirmAction } from "./confirmAction";
import { useState } from "react";
import { RefreshCw, Server } from "lucide-react";
import type { ExecutionTargetConfig, SlurmClusterStatus } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { Modal } from "./Modal";

const active = /^(RUNNING|PENDING|CONFIGURING|SUSPENDED|RESIZING|REQUEUED|R|PD|CF|S)$/i;

export function Slurm({ target, client }: { target: ExecutionTargetConfig; client: OpenHighwayClient }) {
  const [visible, show] = useState(false);
  const [mine, filter] = useState(true);
  const [status, update] = useState<SlurmClusterStatus>();
  const [busy, pending] = useState(false);
  const [error, fail] = useState("");
  const [detail, notify] = useState("");

  async function refresh(user_only: boolean, job_id?: string) {
    pending(true);
    fail("");
    notify("");
    try {
      if (job_id) {
        const response = await client.cancelSlurmJob({ target, job_id });
        if (!response.cancelled) throw new Error(response.detail || "Cancellation failed.");
        notify(response.detail);
      }
      update(await client.getSlurmStatus({ target, user_only }));
    } catch (e) { fail(String(e)); update(undefined); }
    finally { pending(false); }
  }
  return <>
    <button className="edit-target slurm-button" title="Lab HPC / Slurm Cockpit" aria-label="Slurm Cockpit"
      onClick={() => { show(true); if (!busy) void refresh(mine); }}><Server /><span>Slurm</span></button>
    {visible && <Modal title="Lab HPC / Slurm Cockpit" close={() => show(false)}>
      <div className="ade lab-panel cluster">
        <div className="ade-row">
          <button disabled={busy} onClick={() => void refresh(mine)}><RefreshCw />Refresh Cluster</button>
          <label><input type="checkbox" checked={mine} disabled={busy} onChange={e => {
            filter(e.target.checked);
            void refresh(e.target.checked);
          }} />My Jobs Only</label>
          <code className="push">{target.kind === "ssh_remote" ? target.host : "Local"}</code>
        </div>
        {busy && <span role="status">Checking cluster…</span>}
        {error && <span role="alert" className="red">{error}</span>}
        {detail && <span className="green">{detail}</span>}
        {status && <div className={status.available ? "muted" : "amber"}>
          {status.available ? status.cluster_name : "Slurm unavailable"} · {status.host} · {new Date(status.checked_at).toLocaleTimeString()} · {status.detail}
        </div>}
        {status?.available && <>
          <h3>Partitions &amp; Resources</h3>
          <div className="table-wrap"><table aria-label="Partitions & Resources">
            <thead><tr><th>Partition</th><th>State</th><th>Nodes Idle/Total</th><th>CPUs Idle/Total</th><th>Max Time</th></tr></thead>
            <tbody>{status.partitions?.map(p => <tr key={p.name}>
              <td data-label="Partition">{p.name}</td><td data-label="State">{p.state}</td>
              <td data-label="Nodes Idle/Total">{p.nodes_idle} / {p.nodes_total}</td>
              <td data-label="CPUs Idle/Total">{p.cpus_idle} / {p.cpus_total}</td><td data-label="Max Time">{p.max_time ?? "—"}</td>
            </tr>)}</tbody>
          </table></div>
          <h3>Slurm Jobs Queue <small>Highlighted rows are OpenHIGHWAY jobs</small></h3>
          <div className="table-wrap"><table aria-label="Slurm Jobs Queue">
            <thead><tr><th>Job ID</th><th>Name</th><th>User</th><th>Partition</th><th>State</th><th>Elapsed</th><th>Nodes/CPUs</th><th>Reason/Nodes</th><th /></tr></thead>
            <tbody>{status.jobs?.map(j => <tr className={j.is_openhighway ? "current" : ""} key={j.job_id}>
              <td data-label="Job ID">{j.job_id}</td><td data-label="Name">{j.name}</td><td data-label="User">{j.user}</td>
              <td data-label="Partition">{j.partition}</td><td data-label="State">{j.state}</td>
              <td data-label="Elapsed" title={j.time_limit ?? ""}>{j.elapsed}</td>
              <td data-label="Nodes/CPUs">{j.nodes} / {j.cpus}</td><td data-label="Reason/Nodes">{j.reason_or_nodelist}</td>
              <td>{active.test(j.state) && <button className="red push" disabled={busy}
                onClick={async () => {
                  if (await confirmAction("Cancel Slurm job " + j.job_id + " (" + j.name + ") on " + status.host + "?"))
                    void refresh(mine, j.job_id);
                }}>Cancel</button>}</td>
            </tr>)}</tbody>
          </table></div>
          {!status.jobs?.length && <small>No jobs in this queue.</small>}
        </>}
      </div>
    </Modal>}
  </>;
}
