//! Shows the queue of a Slurm cluster, and cancels jobs in it. The commands of Slurm run on the lab
//! server of the project, or on this computer if it is a login node.

use openhighway_core::{
    CoreError, ExecutionTargetConfig, Result, SlurmCancelRequest, SlurmCancelResponse,
    SlurmClusterStatus, SlurmJobInfo, SlurmPartitionInfo, SlurmStatusRequest,
};
use openhighway_runtime::build_runtime;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use crate::script::{Finished, IMAGES, Script, TOOL_MISSING, tool_root};

/// Enough to install the agent on a server. Slurm itself gives up earlier if its controller is down.
const TIMEOUT: Duration = Duration::from_secs(90);
/// Large clusters have tens of thousands of jobs, and nobody reads them all.
const MAX_JOBS: usize = 2000;
/// The remote agent gives its jobs names that begin with this.
const OWN_JOBS: &str = "openhighway";

/// `$1` is `own` for jobs of this user only. Numbers of 1024 and more are shortened by Slurm.
const STATUS: &str = r#"
say "host:$(uname -n)"
has sinfo && has squeue || exit 93
# A format of the user's own would replace this one.
unset SQUEUE_FORMAT2
user=$(id -un)
if [ "$1" = own ]; then set -- -u "$user"; else set --; fi
partitions=$(sinfo -h -o "%P|%a|%D|%F|%C|%l") || exit 1
jobs=$(squeue -h "$@" -o "%i|%j|%u|%P|%T|%M|%l|%D|%C|%R") || exit 1
printf '%s\n' "$partitions" | sed "s/^/${SCRIPT_MARK}partition:/"
printf '%s\n' "$jobs" | sed "s/^/${SCRIPT_MARK}job:/"
say "user:$user"
if has scontrol; then
  say "cluster:$(scontrol show config 2>/dev/null | sed -n 's/^ClusterName *= *//p')"
fi
"#;

/// `scancel` does not complain about jobs that do not exist, so the queue is asked for the job before.
const CANCEL: &str = r#"
has scancel && has squeue || exit 93
state=$(squeue -h -j "${1%%.*}" -o %T)
scancel "$1" || exit 1
[ -n "$state" ] && exit
say unknown
exit 1
"#;

/// Asks Slurm for its partitions and jobs. Without Slurm, or if it cannot be reached, `available` is
/// false and `detail` says why.
pub(crate) async fn status(
    request: &SlurmStatusRequest,
    root: PathBuf,
    cancel: &CancellationToken,
) -> SlurmClusterStatus {
    let whose = if request.user_only { "own" } else { "all" };
    let result = run(&request.target, STATUS, whose, root, cancel).await;
    let value = |name| {
        let value = result.as_ref().ok()?.value(name)?.trim();
        (!value.is_empty()).then(|| value.to_string())
    };
    let mut status = SlurmClusterStatus {
        available: false,
        cluster_name: value("cluster"),
        host: match &request.target {
            ExecutionTargetConfig::SshRemote { host, .. } => host.trim().into(),
            ExecutionTargetConfig::Docker { .. } => "docker".into(),
            ExecutionTargetConfig::Local { .. } => {
                value("host").unwrap_or_else(|| "localhost".into())
            }
        },
        checked_at: chrono::Utc::now(),
        partitions: Vec::new(),
        jobs: Vec::new(),
        detail: String::new(),
    };
    let finished = match &result {
        Ok(finished) if finished.exit_code == 0 => finished,
        failed => {
            status.detail = failure(failed, "sinfo and squeue");
            return status;
        }
    };
    status.available = true;
    status.partitions = finished.values("partition").filter_map(partition).collect();
    status.jobs = finished.values("job").filter_map(job).collect();
    let total = status.jobs.len();
    if total > MAX_JOBS {
        // Our own ones are never left out.
        status.jobs.sort_by_key(|job| !job.is_openhighway);
        status.jobs.truncate(MAX_JOBS);
    }
    let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    status.detail = format!(
        "{} and {}",
        count(status.partitions.len(), "partition"),
        count(total, "job")
    );
    if let Some(user) = value("user").filter(|_| request.user_only) {
        status.detail += &format!(" of {user}");
    }
    if total > MAX_JOBS {
        status.detail += &format!(", of which {MAX_JOBS} are listed");
    }
    status
}

/// Cancels a job. Fails only if this is not the ID of a job.
pub(crate) async fn cancel(
    request: &SlurmCancelRequest,
    root: PathBuf,
    cancel: &CancellationToken,
) -> Result<SlurmCancelResponse> {
    let job_id = &request.job_id;
    check_job_id(job_id)?;
    let result = run(&request.target, CANCEL, job_id, root, cancel).await;
    let (cancelled, detail) = match &result {
        // It may still have something to say.
        Ok(finished) if finished.exit_code == 0 => match finished.output.trim() {
            "" => (true, format!("Slurm was told to cancel job {job_id}")),
            _ => (true, finished.last_line().to_string()),
        },
        Ok(finished) if finished.value("unknown").is_some() => {
            let text = format!("Job {job_id} is not in the queue. It may have ended already.");
            (false, text)
        }
        failed => (false, failure(failed, "scancel and squeue")),
    };
    Ok(SlurmCancelResponse {
        job_id: job_id.clone(),
        cancelled,
        detail,
    })
}

async fn run(
    target: &ExecutionTargetConfig,
    code: &str,
    arg: &str,
    root: PathBuf,
    cancel: &CancellationToken,
) -> Result<Finished> {
    let mut target = target.clone();
    match &mut target {
        ExecutionTargetConfig::Docker { .. } => {
            return Err(CoreError::Config(
                "Tools of this target run in containers on this computer, not in a cluster".into(),
            ));
        }
        // These commands belong to the login node, and need no directory of the project.
        ExecutionTargetConfig::SshRemote {
            remote_workdir,
            apptainer_image,
            slurm_partition,
            ..
        } => {
            *remote_workdir = "~".into();
            (*apptainer_image, *slurm_partition) = (None, None);
        }
        ExecutionTargetConfig::Local { .. } => {}
    }
    let runtime = build_runtime(&target, root, IMAGES);
    let script = Script {
        code,
        args: vec![arg.into()],
        env: BTreeMap::new(),
        timeout: TIMEOUT,
    };
    script.run(&*runtime, tool_root(&target), cancel).await
}

/// Why a script did not do its job.
fn failure(result: &Result<Finished>, tools: &str) -> String {
    match result {
        Err(CoreError::Config(message)) => message.clone(),
        Err(e) => format!("Slurm could not be reached: {e}"),
        Ok(finished) if finished.exit_code == TOOL_MISSING => {
            format!("Slurm is not installed there: {tools} not found")
        }
        Ok(finished) => finished.last_line().into(),
    }
}

/// `123`, `123_4` for a task of an array, or `123.0` for a step.
fn check_job_id(job_id: &str) -> Result<()> {
    let is_number = |text: &str| {
        (1..=10).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    let (job, step) = match job_id.split_once('.') {
        Some((job, step)) => (job, Some(step)),
        None => (job_id, None),
    };
    let (job, task) = match job.split_once('_') {
        Some((job, task)) => (job, Some(task)),
        None => (job, None),
    };
    if is_number(job) && [task, step].into_iter().flatten().all(is_number) {
        return Ok(());
    }
    // Waiting tasks of an array share a line, such as `123_[5-10]`.
    let hint = match task.is_some_and(|task| task.starts_with('[')) && is_number(job) {
        true => format!("; '{job}' cancels all tasks of that array"),
        false => String::new(),
    };
    Err(CoreError::Config(format!(
        "'{}' is not a job ID such as 123, 123_4, or 123.0{hint}",
        job_id.escape_debug()
    )))
}

/// A line of `sinfo` with `%P|%a|%D|%F|%C|%l`.
fn partition(line: &str) -> Option<SlurmPartitionInfo> {
    let fields: Vec<&str> = line.split('|').map(str::trim).collect();
    let [name, state, total, nodes, cpus, limit] = fields[..] else {
        return None;
    };
    // Allocated, idle, other, and total.
    let split = |text: &str| -> [u32; 4] {
        let mut numbers = text.split('/').map(number);
        std::array::from_fn(|_| numbers.next().unwrap_or(0))
    };
    let ([nodes_allocated, nodes_idle, ..], [_, cpus_idle, _, cpus_total]) =
        (split(nodes), split(cpus));
    Some(SlurmPartitionInfo {
        // The default partition is marked.
        name: name.trim_end_matches('*').into(),
        state: state.into(),
        nodes_total: number(total),
        nodes_idle,
        nodes_allocated,
        cpus_total,
        cpus_idle,
        max_time: time_limit(limit),
    })
}

/// A line of `squeue` with `%i|%j|%u|%P|%T|%M|%l|%D|%C|%R`.
fn job(line: &str) -> Option<SlurmJobInfo> {
    let (job_id, rest) = line.split_once('|')?;
    // Users choose the name, so it may contain anything.
    let mut fields = rest.rsplitn(9, '|').map(str::trim);
    let mut next = || fields.next();
    let (reason, cpus, nodes, limit, elapsed) = (next()?, next()?, next()?, next()?, next()?);
    let (state, partition, user, name) = (next()?, next()?, next()?, next()?);
    let prefix = name.get(..OWN_JOBS.len());
    Some(SlurmJobInfo {
        job_id: job_id.trim().into(),
        name: name.into(),
        user: user.into(),
        partition: partition.into(),
        state: state.into(),
        elapsed: elapsed.into(),
        time_limit: time_limit(limit),
        nodes: number(nodes),
        cpus: number(cpus),
        reason_or_nodelist: reason.into(),
        is_openhighway: prefix.is_some_and(|prefix| prefix.eq_ignore_ascii_case(OWN_JOBS)),
    })
}

fn time_limit(text: &str) -> Option<String> {
    let is_known = !["", "n/a", "NOT_SET", "INVALID"].contains(&text);
    is_known.then(|| text.into())
}

/// `12`, or `2K` for 2048. Of a range such as `2-4`, the first number.
fn number(text: &str) -> u32 {
    let text = text.split('-').next().unwrap_or("").trim();
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let factor = match text[digits.len()..].to_ascii_uppercase().as_str() {
        "" => 1.0,
        "K" => 1024.0,
        "M" => 1024.0 * 1024.0,
        _ => return 0,
    };
    digits.parse::<f64>().map_or(0, |n| (n * factor) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_partitions() {
        let info = partition("batch*|up|12|7/3/2/12|448/192/128/768|7-00:00:00").unwrap();
        assert_eq!((info.name.as_str(), info.state.as_str()), ("batch", "up"));
        assert_eq!(
            [info.nodes_total, info.nodes_allocated, info.nodes_idle],
            [12, 7, 3]
        );
        assert_eq!([info.cpus_total, info.cpus_idle], [768, 192]);
        assert_eq!(info.max_time.as_deref(), Some("7-00:00:00"));

        let info = partition("eda|drain|2K|1K/1024/0/2K|64K/0/64K/128K|infinite").unwrap();
        assert_eq!([info.nodes_total, info.nodes_allocated], [2048, 1024]);
        assert_eq!([info.cpus_total, info.cpus_idle], [131_072, 0]);
        assert_eq!(info.max_time.as_deref(), Some("infinite"));
        let info = partition("empty|up|0|0/0/0/0|0/0/0/0|n/a").unwrap();
        assert_eq!((info.nodes_total, info.max_time), (0, None));
        assert!(partition("").is_none());
        assert!(partition("a|b|c").is_none());
    }

    #[test]
    fn reads_jobs() {
        let info = job("4242|openhighway-1f-7-1|alice|eda|RUNNING|1:02:03|2-00:00:00|1|16|node07")
            .unwrap();
        assert_eq!(
            [&info.job_id, &info.name, &info.user, &info.partition],
            ["4242", "openhighway-1f-7-1", "alice", "eda"]
        );
        assert_eq!([&info.state, &info.elapsed], ["RUNNING", "1:02:03"]);
        assert_eq!(info.time_limit.as_deref(), Some("2-00:00:00"));
        assert_eq!((info.nodes, info.cpus), (1, 16));
        assert_eq!(info.reason_or_nodelist, "node07");
        assert!(info.is_openhighway);

        let info =
            job("77_[3-9%2]|a|b openhighway|bob|gpu|PENDING|0:00|UNLIMITED|2-4|1K|(Resources)")
                .unwrap();
        assert_eq!(info.job_id, "77_[3-9%2]");
        assert_eq!(
            (info.name.as_str(), info.user.as_str()),
            ("a|b openhighway", "bob")
        );
        assert_eq!((info.nodes, info.cpus), (2, 1024));
        assert_eq!(info.reason_or_nodelist, "(Resources)");
        assert!(!info.is_openhighway);
        assert!(
            job("1|OpenHIGHWAY_run|a|p|RUNNING|1|1|1|1|n")
                .unwrap()
                .is_openhighway
        );
        assert!(!job("1|größe|a|p|RUNNING|1|1|1|1|n").unwrap().is_openhighway);
        assert!(job("").is_none());
        assert!(job("1|name|user").is_none());
    }

    #[test]
    fn only_ids_of_jobs_are_accepted() {
        for id in ["1", "4242", "4242_7", "4242.0", "4242_7.1", "4294967295"] {
            check_job_id(id).unwrap();
        }
        for id in [
            "",
            " 1",
            "1 ",
            "1\n",
            "-1",
            "--user=bob",
            "1;id",
            "1$(id)",
            "1`id`",
            "1 2",
            "1,2",
            "1|2",
            "1&",
            "1*",
            "a",
            "1a",
            "1_",
            "_1",
            "1.",
            ".1",
            "1.batch",
            "1_2_3",
            "1.2.3",
            "1.2_3",
            "1+1",
            "1/2",
            "１",
            "12345678901",
        ] {
            let error = check_job_id(id).unwrap_err();
            assert!(matches!(error, CoreError::Config(_)), "{id:?}");
        }
        let error = check_job_id("77_[3-9%2]").unwrap_err().to_string();
        assert!(error.contains("'77' cancels all tasks"), "{error}");
        assert!(
            !check_job_id("a_[1]")
                .unwrap_err()
                .to_string()
                .contains("cancels")
        );
    }
}
