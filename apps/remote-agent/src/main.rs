//! OpenHIGHWAY Rootless Remote Agent (`openhighway-agent`).
//!
//! Deployed as a single static binary to lab Linux servers over SSH (no `sudo` or Docker required).
//! Speaks line-delimited JSON-RPC over stdin/stdout so the local desktop client executes heavy
//! ORFS / LibreLane / ngspice jobs on the lab server while rendering locally on the laptop GPU/iGPU.
//!
//! TODO(Claude): Extend protocol with streaming `exec`, file sync, Apptainer wrapper, and Slurm srun hooks.

use openhighway_hw_probe::{probe_hardware, DevicePreference};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum AgentRequest {
    Ping,
    ProbeHost,
    Shutdown,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum AgentResponse {
    Ok { payload: serde_json::Value },
    Err { message: String },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<AgentRequest>(&line) {
            Ok(AgentRequest::Ping) => AgentResponse::Ok {
                payload: serde_json::json!({ "agent": "openhighway-agent", "version": env!("CARGO_PKG_VERSION") }),
            },
            Ok(AgentRequest::ProbeHost) => {
                let profile = probe_hardware(DevicePreference::ForceCpu);
                AgentResponse::Ok {
                    payload: serde_json::to_value(profile)?,
                }
            }
            Ok(AgentRequest::Shutdown) => {
                let out = serde_json::to_string(&AgentResponse::Ok {
                    payload: serde_json::json!({ "bye": true }),
                })?;
                stdout.write_all(out.as_bytes()).await?;
                stdout.write_all(b"\n").await?;
                stdout.flush().await?;
                break;
            }
            Err(e) => AgentResponse::Err {
                message: format!("invalid agent request: {}", e),
            },
        };

        let out = serde_json::to_string(&resp)?;
        stdout.write_all(out.as_bytes()).await?;
        stdout.write_all(b"\n").await?;
        stdout.flush().await?;
    }

    Ok(())
}
