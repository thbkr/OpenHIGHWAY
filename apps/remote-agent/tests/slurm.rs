//! The Slurm queue of a lab server, end to end: `RunManager`, the SSH runtime, and the real agent binary
//! with stand-ins for `ssh` and the commands of Slurm.
//!
//! This is a test binary of its own, because the installed `ssh` is replaced for the whole process.
#![cfg(target_os = "linux")]

use openhighway_core::{CoreError, ExecutionTargetConfig, SlurmCancelRequest, SlurmStatusRequest};
use openhighway_executor::RunManager;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

const QUEUE: &str = "\
4242|openhighway-1f-7-1|student|eda|RUNNING|5:00|1:00:00|1|8|node01
4243|other|student|eda|PENDING|0:00|1:00:00|1|8|(Priority)
";

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn target(host: &str) -> ExecutionTargetConfig {
    ExecutionTargetConfig::SshRemote {
        host: host.into(),
        port: 22,
        user: "student".into(),
        // Those of the project, which the queue has nothing to do with.
        remote_workdir: "~/work".into(),
        apptainer_image: Some("tools.sif".into()),
        slurm_partition: Some("eda".into()),
    }
}

#[test]
fn shows_the_queue_of_a_server_and_cancels_jobs() {
    let name = format!("openhighway-slurm-lab-{}", std::process::id());
    let dir = Dir(std::env::temp_dir().join(name));
    let home = dir.0.join("home");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::create_dir_all(dir.0.join("local")).unwrap();
    let tests_bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/bin");
    symlink(tests_bin.join("fake-ssh.sh"), dir.0.join("ssh")).unwrap();
    for tool in ["sinfo", "squeue", "scancel", "srun"] {
        symlink(tests_bin.join(tool), home.join("bin").join(tool)).unwrap();
    }
    std::fs::write(home.join("queue"), QUEUE).unwrap();
    let path = std::env::var("PATH").unwrap();
    // SAFETY: this is the only test of the process, and no other thread was started yet.
    unsafe {
        std::env::set_var("PATH", format!("{}:{path}", dir.0.display()));
        std::env::set_var(
            "OPENHIGHWAY_AGENT_BIN",
            env!("CARGO_BIN_EXE_openhighway-agent"),
        );
    }
    let launches = || std::fs::read_to_string(home.join("launches")).unwrap();
    let work = async {
        let manager = RunManager::new(dir.0.join("local"), []);
        let request = |host| SlurmStatusRequest {
            target: target(host),
            user_only: false,
        };
        let status = manager.slurm_status(request("lab")).await;
        assert!(status.available, "{}", status.detail);
        assert_eq!(status.host, "lab");
        assert_eq!(status.partitions[0].cpus_idle, 48);
        let jobs: Vec<_> = status
            .jobs
            .iter()
            .map(|job| (job.job_id.as_str(), job.is_openhighway))
            .collect();
        assert_eq!(jobs, [("4242", true), ("4243", false)]);

        let request_cancel = |job_id: &str| SlurmCancelRequest {
            target: target("lab"),
            job_id: job_id.into(),
        };
        let response = manager.cancel_slurm_job(request_cancel("4242")).await;
        assert!(response.unwrap().cancelled);
        let response = manager.cancel_slurm_job(request_cancel("5")).await;
        assert!(!response.unwrap().cancelled);
        let error = manager.cancel_slurm_job(request_cancel("$(id)")).await;
        assert!(matches!(error, Err(CoreError::Config(_))));
        let calls = launches();
        assert!(
            calls.contains("scancel 4242\n") && !calls.contains("id)"),
            "{calls}"
        );
        // All of that runs on the login node.
        assert!(!calls.contains("srun"), "{calls}");
        assert!(!home.join("work").exists());

        let status = manager.slurm_status(request("unreachable")).await;
        assert!(!status.available);
        assert!(
            status.detail.contains("Connection refused"),
            "{}",
            status.detail
        );
    };
    tokio::runtime::Runtime::new().unwrap().block_on(work);
}
