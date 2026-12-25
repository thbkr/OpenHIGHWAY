//! The queue of a Slurm cluster, with stand-ins for the commands of Slurm.
#![cfg(unix)]

use openhighway_core::*;
use openhighway_executor::RunManager;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const SINFO: &str = r#"
echo "sinfo $*" >> calls
echo 'sinfo: warning: something odd' >&2
echo 'eda*|up|12|7/3/2/12|448/192/128/768|7-00:00:00'
echo 'gpu|down|1|0/0/1/1|0/0/64/64|infinite'
"#;
const SQUEUE: &str = r#"
echo "squeue $*" >> calls
echo '4242|openhighway-1f-7-1|alice|eda|RUNNING|1:02:03|2-00:00:00|1|16|node07'
echo '4300_[1-9]|a|b & c|bob|gpu|PENDING|0:00|UNLIMITED|2|128|(Resources)'
"#;
/// Knows some jobs, like the real one if it is asked for one.
const QUEUE_OF_CANCEL: &str = r#"
case "$*" in
  "-h -j 4242 -o %T" | "-h -j 4242_3 -o %T") echo RUNNING ;;
  *-j\ 99*) echo 'slurm_load_jobs error: Invalid job id specified' >&2; exit 1 ;;
  "-h -j 7 -o %T") echo PENDING ;;
esac
"#;
const SCONTROL: &str = "echo 'BootTime = now'\necho 'ClusterName             = lab'\n";
const SCANCEL: &str = r#"
echo "scancel $*" >> calls
[ "$1" != 7 ] && exit
echo 'scancel: error: Kill job error on job id 7: Access/permission denied' >&2
exit 1
"#;

struct Cluster(PathBuf);

impl Drop for Cluster {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Cluster {
    fn new(tools: &[(&str, &str)]) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        let name = format!("openhighway-slurm-{}-{count}", std::process::id());
        let root = std::env::temp_dir().join(name);
        std::fs::create_dir_all(root.join("tools/bin")).unwrap();
        for (name, script) in tools {
            let path = root.join("tools/bin").join(name);
            let calls = root.display();
            std::fs::write(&path, format!("#!/bin/sh\ncd '{calls}'\n{script}")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self(root)
    }

    fn manager(&self) -> RunManager {
        RunManager::new(self.0.clone(), [])
    }

    fn target(&self) -> ExecutionTargetConfig {
        ExecutionTargetConfig::Local {
            tool_root: Some(self.0.join("tools").to_str().unwrap().into()),
        }
    }

    async fn status(&self, user_only: bool) -> SlurmClusterStatus {
        let target = self.target();
        let request = SlurmStatusRequest { target, user_only };
        self.manager().slurm_status(request).await
    }

    async fn cancel(&self, job_id: &str) -> Result<SlurmCancelResponse> {
        let request = SlurmCancelRequest {
            target: self.target(),
            job_id: job_id.into(),
        };
        self.manager().cancel_slurm_job(request).await
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.0.join("calls")).unwrap_or_default()
    }
}

fn user() -> String {
    let output = std::process::Command::new("id").arg("-un").output();
    String::from_utf8(output.unwrap().stdout)
        .unwrap()
        .trim()
        .into()
}

#[tokio::test]
async fn shows_partitions_and_jobs() {
    let cluster = Cluster::new(&[("sinfo", SINFO), ("squeue", SQUEUE), ("scontrol", SCONTROL)]);
    let status = cluster.status(true).await;
    assert!(status.available, "{}", status.detail);
    assert_eq!(status.cluster_name.as_deref(), Some("lab"));
    assert!(!status.host.is_empty());
    assert_eq!(
        status.detail,
        format!("2 partitions and 2 jobs of {}", user())
    );
    let partitions: Vec<_> = status.partitions.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(partitions, ["eda", "gpu"]);
    assert_eq!(status.partitions[1].state, "down");
    let [first, second] = &status.jobs[..] else {
        panic!("{:?}", status.jobs)
    };
    assert_eq!(
        (first.job_id.as_str(), first.is_openhighway),
        ("4242", true)
    );
    assert_eq!((second.name.as_str(), second.cpus), ("a|b & c", 128));
    assert_eq!(
        cluster.calls(),
        format!(
            "sinfo -h -o %P|%a|%D|%F|%C|%l\n\
             squeue -h -u {} -o %i|%j|%u|%P|%T|%M|%l|%D|%C|%R\n",
            user()
        )
    );

    let status = cluster.status(false).await;
    assert_eq!(status.detail, "2 partitions and 2 jobs");
    assert!(
        cluster
            .calls()
            .ends_with("squeue -h -o %i|%j|%u|%P|%T|%M|%l|%D|%C|%R\n")
    );
}

#[tokio::test]
async fn long_queues_are_shortened() {
    let squeue = "yes '1|other|bob|eda|PENDING|0:00|1:00|1|1|(Priority)' | head -n 2500\n\
                  echo '2|openhighway-1|bob|eda|PENDING|0:00|1:00|1|1|(Priority)'";
    let cluster = Cluster::new(&[("sinfo", SINFO), ("squeue", squeue), ("scontrol", "exit 1")]);
    let status = cluster.status(false).await;
    assert_eq!(status.jobs.len(), 2000);
    assert_eq!(status.jobs[0].job_id, "2");
    assert_eq!(
        status.detail,
        "2 partitions and 2501 jobs, of which 2000 are listed"
    );
    assert_eq!(status.cluster_name, None);
}

#[tokio::test]
async fn a_missing_cluster_is_no_failure() {
    let status = Cluster::new(&[]).status(true).await;
    // Unless this computer has a cluster of its own.
    if !status.available {
        assert!(status.partitions.is_empty() && status.jobs.is_empty());
        assert!(!status.detail.is_empty());
    }

    let down = "echo 'slurm_load_partitions: Unable to contact slurm controller' >&2; exit 1";
    let cluster = Cluster::new(&[("sinfo", down), ("squeue", SQUEUE)]);
    let status = cluster.status(true).await;
    assert!(!status.available);
    assert_eq!(
        status.detail,
        "slurm_load_partitions: Unable to contact slurm controller"
    );
    assert_eq!(cluster.calls(), "");

    let docker = ExecutionTargetConfig::Docker {
        image: "openroad/orfs".into(),
        mounts: vec![],
    };
    let manager = cluster.manager();
    let status = manager.slurm_status(SlurmStatusRequest {
        target: docker.clone(),
        user_only: true,
    });
    let status = status.await;
    assert!(!status.available && status.detail.contains("containers"));
    let request = SlurmCancelRequest {
        target: docker,
        job_id: "1".into(),
    };
    let response = manager.cancel_slurm_job(request).await.unwrap();
    assert!(!response.cancelled && response.detail.contains("containers"));

    let unreachable = ExecutionTargetConfig::SshRemote {
        host: "-invalid".into(),
        port: 22,
        user: String::new(),
        remote_workdir: String::new(),
        apptainer_image: None,
        slurm_partition: None,
    };
    let request = SlurmStatusRequest {
        target: unreachable,
        user_only: true,
    };
    let status = manager.slurm_status(request).await;
    assert_eq!(
        (status.available, status.host.as_str()),
        (false, "-invalid")
    );
    assert!(
        status.detail.contains("invalid SSH host"),
        "{}",
        status.detail
    );
}

#[tokio::test]
async fn cancels_jobs() {
    let cluster = Cluster::new(&[("scancel", SCANCEL), ("squeue", QUEUE_OF_CANCEL)]);
    for id in ["4242", "4242_3", "4242.0"] {
        let response = cluster.cancel(id).await.unwrap();
        assert_eq!((response.job_id.as_str(), response.cancelled), (id, true));
        assert!(response.detail.contains(id));
    }
    assert_eq!(
        cluster.calls(),
        "scancel 4242\nscancel 4242_3\nscancel 4242.0\n"
    );
    let response = cluster.cancel("7").await.unwrap();
    assert!(!response.cancelled);
    assert!(
        response.detail.contains("permission denied"),
        "{}",
        response.detail
    );
    // The real command succeeds for jobs that ended or never existed.
    for id in ["8", "99"] {
        let response = cluster.cancel(id).await.unwrap();
        assert!(!response.cancelled);
        assert!(
            response.detail.contains("not in the queue"),
            "{}",
            response.detail
        );
    }

    // Nothing runs for anything else.
    for id in [
        "",
        "1; touch hacked",
        "$(touch hacked)",
        "--user=bob",
        "1 2",
        "4300_[1-9]",
    ] {
        let error = cluster.cancel(id).await.unwrap_err();
        assert!(matches!(error, CoreError::Config(_)), "{id:?}: {error}");
    }
    assert_eq!(cluster.calls().lines().count(), 6);
    assert!(!cluster.0.join("hacked").exists());
}

#[tokio::test]
async fn closing_the_application_ends_a_query() {
    let cluster = Cluster::new(&[("sinfo", "exec sleep 60"), ("squeue", SQUEUE)]);
    let manager = cluster.manager();
    let request = SlurmStatusRequest {
        target: cluster.target(),
        user_only: true,
    };
    let start = Instant::now();
    let stop = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        manager.shutdown().await;
    };
    let (status, ()) = tokio::join!(manager.slurm_status(request), stop);
    assert!(!status.available);
    assert!(start.elapsed() < Duration::from_secs(20));
}
