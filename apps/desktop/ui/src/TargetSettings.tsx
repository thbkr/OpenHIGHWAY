import { useEffect, useRef } from "react";
import { Box, Server } from "lucide-react";
import { ModalClose } from "./Modal";
import type { ExecutionTargetConfig } from "./contracts/protocol";

export type ConfigurableTarget = Exclude<ExecutionTargetConfig, { kind: "local" }>;

export function TargetSettings({
  target,
  apply,
  close,
}: {
  target: ConfigurableTarget;
  apply: (target: ConfigurableTarget) => void;
  close: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const element = dialog.current!;
    element.showModal();
    return () => element.close();
  }, []);

  return (
    <dialog ref={dialog} className="target-settings" aria-labelledby="target-title" onCancel={close}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          const data = new FormData(e.currentTarget);
          const value = (key: string) => String(data.get(key) ?? "").trim();
          if (target.kind === "docker") {
            apply({
              kind: "docker",
              image: value("image"),
              mounts: value("mounts")
                .split("\n")
                .map((line) => line.trim())
                .filter(Boolean),
            });
          } else {
            apply({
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
        {target.kind === "ssh_remote" ? (
          <>
            <h2 id="target-title">
              <Server /> Lab SSH Server
              <ModalClose close={close} />
            </h2>
            <div className="ssh-address">
              <label>
                Host
                <input
                  name="host"
                  defaultValue={target.host}
                  placeholder="lab.example.org"
                  pattern="[^\s\-]\S*"
                  required
                />
              </label>
              <label>
                Port
                <input name="port" type="number" defaultValue={target.port} min={1} max={65535} required />
              </label>
            </div>
            <label>
              User
              <input
                name="user"
                defaultValue={target.user}
                placeholder="Use SSH config"
                pattern="[^\s\-]\S*"
              />
            </label>
            <label>
              Remote work directory
              <input name="remote_workdir" defaultValue={target.remote_workdir} pattern=".*\S.*" required />
            </label>
            <label>
              Apptainer image
              <input
                name="apptainer_image"
                defaultValue={target.apptainer_image ?? ""}
                placeholder="Optional path or docker://openroad/orfs"
              />
            </label>
            <label>
              Slurm partition
              <input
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
              <input
                name="image"
                defaultValue={target.image}
                placeholder="Auto-detect (openroad/orfs or hpretl/iic-osic-tools)"
              />
            </label>
            <small>Leave blank to use an installed image for the selected backend.</small>
            <label>
              Mounts
              <textarea
                name="mounts"
                rows={5}
                defaultValue={target.mounts.join("\n")}
                placeholder="/data/pdks:/pdks:ro"
              />
            </label>
            <small>One bind mount per line · host:container[:options]</small>
          </>
        )}
        <div className="actions">
          <button className="cancel" type="button" onClick={close}>
            Cancel
          </button>
          <button className="primary">Apply target</button>
        </div>
      </form>
    </dialog>
  );
}
