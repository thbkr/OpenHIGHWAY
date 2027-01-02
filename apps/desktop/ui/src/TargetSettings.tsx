import { technicalInput } from "./desktopInput";
import { useState } from "react";
import { friendlyError } from "./friendlyError";
import type { OpenHighwayClient } from "./transport/client";
import { Box, Server } from "lucide-react";
import { ModalClose, useDialog } from "./Modal";
import type { ExecutionTargetConfig } from "./contracts/protocol";

export type ConfigurableTarget = Exclude<ExecutionTargetConfig, { kind: "local" }>;

export function validMount(line: string) {
  return /^(?:[a-zA-Z]:[\\/])?[^:]+:\/[^:]*(?::(?:ro|rw))?$/.test(line);
}

export function TargetSettings({
  client, backendId,
  target,
  apply,
  close,
}: {
  client: OpenHighwayClient;
  backendId: string;
  target: ConfigurableTarget;
  apply: (target: ConfigurableTarget) => void;
  close: () => void;
}) {
  const dialog = useDialog(close);
  const [image, setImage] = useState(target.kind === "docker" ? target.image : "");
  const recommended = backendId === "orfs" ? "openroad/orfs:latest" : "hpretl/iic-osic-tools:latest";
  const [message, report] = useState("");
  const [testing, test] = useState(false);
  async function check(config: ConfigurableTarget) {
    test(true);
    try {
      const doctor = await client.runDoctor(config, backendId);
      const ssh = doctor.checks.find(c => c.id === "env.ssh_connection");
      report(ssh ? [ssh.status === "ok" ? "SSH connection succeeded" : ssh.label, ssh.detail, ssh.hint].filter(Boolean).join(" · ") :
        doctor.ready ? "SSH connection succeeded." : doctor.checks.filter(c => c.status === "error").map(c => c.detail).join(" ") || "SSH target is not ready.");
    } catch (e) { report(friendlyError(e)); }
    finally { test(false); }
  }

  return (
    <dialog {...dialog} className="target-settings" aria-labelledby="target-title">
      <form onChange={() => report("")}
        onSubmit={(e) => {
          e.preventDefault();
          const data = new FormData(e.currentTarget);
          const value = (key: string) => String(data.get(key) ?? "").trim();
          if (target.kind === "docker") {
            const mounts = value("mounts").split("\n").map(line => line.trim()).filter(Boolean);
            if (!mounts.every(validMount)) return report("Invalid mount. Use host:container[:ro|rw] with an absolute container path.");
            apply({ kind: "docker", image: value("image"), mounts });
          } else {
            const submitter = (e.nativeEvent as SubmitEvent).submitter;
            const submit = submitter?.id === "test-ssh" ? check : apply;
            void submit({
              kind: "ssh_remote",
              host: value("host"),
              port: Number(value("port")),
              user: value("user"),
              remote_workdir: value("remote_workdir"),
              apptainer_image: value("apptainer_image") || null,
              slurm_partition: value("slurm_partition") || null,
            });
          }
        }}
      >
        <fieldset disabled={testing} style={{ display: "contents" }}>
        {target.kind === "ssh_remote" ? (
          <>
            <h2 id="target-title">
              <Server /> Lab SSH Server
              <ModalClose close={close} />
            </h2>
            <div className="ssh-address">
              <label>
                Host
                <input {...technicalInput}
                  name="host"
                  defaultValue={target.host}
                  placeholder="lab.example.org"
                  pattern="[^\s\-]\S*"
                  required
                />
              </label>
              <label>
                Port
                <input {...technicalInput} name="port" type="number" defaultValue={target.port} min={1} max={65535} required />
              </label>
            </div>
            <label>
              User
              <input {...technicalInput}
                name="user"
                defaultValue={target.user}
                placeholder="Optional — uses ~/.ssh/config"
                pattern="[^\s\-]\S*"
              />
            </label>
            <label>
              Remote work directory
              <input {...technicalInput} name="remote_workdir" defaultValue={target.remote_workdir} pattern=".*\S.*" required />
            </label>
            <label>
              Apptainer image
              <input {...technicalInput}
                name="apptainer_image"
                defaultValue={target.apptainer_image ?? ""}
                placeholder="Optional path or docker://openroad/orfs"
              />
            </label>
            <label>
              Slurm partition
              <input {...technicalInput}
                name="slurm_partition"
                defaultValue={target.slurm_partition ?? ""}
                placeholder="Optional partition name"
              />
            </label>
          </>
        ) : (
          <>
            <h2 id="target-title">
              <Box /> Docker
              <ModalClose close={close} />
            </h2>
            <label>
              Image
              <input {...technicalInput}
                name="image"
                value={image} onChange={e => setImage(e.target.value)}
                placeholder="Auto-detect (openroad/orfs or hpretl/iic-osic-tools)"
              />
            </label>
            {image.trim() && image.trim() !== recommended && <small className="amber">
              Recommended for {backendId} · <button type="button" className="purple" onClick={() => setImage(recommended)}>
                Use {recommended}
              </button>
            </small>}
            <small>Leave blank to use an installed image for the selected backend.</small>
            <label>
              Mounts
              <textarea {...technicalInput}
                name="mounts"
                rows={5}
                defaultValue={target.mounts.join("\n")}
                placeholder="/data/pdks:/pdks:ro"
              />
            </label>
            <small>One bind mount per line · host:container[:ro|rw]</small>
          </>
        )}
        </fieldset>
        {message && <p role="status">{message}</p>}
        <div className="actions">
          <button className="cancel" type="button" onClick={close}>
            Cancel
          </button>
          <button className="primary" disabled={testing}>Apply target</button>
          {target.kind === "ssh_remote" && <button id="test-ssh" disabled={testing}>
            {testing ? "Testing…" : "Test SSH Connection"}
          </button>}
        </div>
      </form>
    </dialog>
  );
}
