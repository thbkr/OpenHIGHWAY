//! Finds files that a flow left in the work directory of a project.

use openhighway_core::{CoreError, LecTargetStage, Result};
use openhighway_runtime::ExecutionRuntime;
use openhighway_workspace::portable_path;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use crate::script::Script;

/// Where LibreLane puts the results of a project.
pub(crate) const LIBRELANE_RUN: &str = "runs/openhighway";

/// Where the netlist of a stage may be, relative to the workspace. `*` stands for any part of a name.
pub(crate) fn netlists(stage: LecTargetStage, work: &str, top: &str) -> Vec<String> {
    let orfs = format!("{work}/results/*/{top}/*");
    let librelane = format!("{work}/{LIBRELANE_RUN}");
    match stage {
        LecTargetStage::PostSynth => vec![
            format!("{orfs}/1_synth.v"),
            format!("{orfs}/1_2_yosys.v"),
            format!("{librelane}/*-yosys-synthesis*/{top}.nl.v"),
        ],
        LecTargetStage::PostPnr => vec![
            format!("{orfs}/6_final.v"),
            format!("{librelane}/final/nl/{top}.nl.v"),
        ],
    }
}

/// The newest file that matches one of the patterns. All paths are relative to the workspace.
pub(crate) fn newest(workspace_root: &Path, patterns: &[String]) -> Option<String> {
    let files = patterns.iter().flat_map(|p| matches(workspace_root, p));
    let files = files.filter_map(|file| {
        // Interrupted tools leave empty files.
        let metadata = workspace_root.join(&file).metadata().ok()?;
        let has_content = metadata.len() > 0;
        Some((metadata.modified().ok()?, file)).filter(|_| has_content)
    });
    Some(files.max()?.1)
}

/// All files that match a pattern, sorted. All paths are relative to the workspace.
pub(crate) fn matches(workspace_root: &Path, pattern: &str) -> Vec<String> {
    let mut found = vec![workspace_root.to_path_buf()];
    for part in pattern.split('/') {
        if !part.contains('*') {
            found.iter_mut().for_each(|path| path.push(part));
            continue;
        }
        let entries = found.iter().filter_map(|dir| dir.read_dir().ok());
        let entries = entries.flat_map(|entries| entries.flatten());
        let entries = entries.filter(|e| is_match(&e.file_name().to_string_lossy(), part));
        found = entries.map(|entry| entry.path()).collect::<Vec<PathBuf>>();
    }
    let files = found.iter().filter(|path| path.is_file());
    let files = files.filter_map(|path| path.strip_prefix(workspace_root).ok());
    let mut files: Vec<String> = files.map(portable_path).collect();
    files.sort();
    files
}

fn is_match(name: &str, pattern: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return name == pattern;
    };
    let Some(name) = name.strip_prefix(start) else {
        return false;
    };
    // Each part at its first occurrence, and the last one at the end.
    let ends = name.char_indices().map(|(i, _)| i).chain([name.len()]);
    ends.into_iter().any(|i| is_match(&name[i..], rest))
}

/// Like [`newest`], for results that are on a server only.
pub(crate) async fn newest_on_target(
    runtime: &dyn ExecutionRuntime,
    patterns: &[String],
    cancel: &CancellationToken,
) -> Result<Option<String>> {
    let script = Script {
        code: r#"file=$(ls -1td -- $FILES 2>/dev/null | head -n 1)
if [ -s "$file" ]; then say "file:$file"; fi"#,
        args: vec![],
        env: BTreeMap::from([("FILES".into(), patterns.join(" "))]),
        timeout: Duration::from_secs(60),
    };
    let finished = script.run(runtime, "", cancel).await?;
    match finished.exit_code {
        0 => Ok(finished.value("file").map(String::from)),
        code => Err(CoreError::Runtime(format!(
            "the results could not be listed (exit code {code}): {}",
            finished.last_line()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_patterns() {
        for (name, pattern) in [
            ("a.v", "a.v"),
            ("base", "*"),
            ("06-yosys-synthesis", "*-yosys-synthesis*"),
            ("06-yosys-synthesis-1", "*-yosys-synthesis*"),
            ("a-b-b", "a*-b"),
        ] {
            assert!(is_match(name, pattern), "{name} {pattern}");
        }
        for (name, pattern) in [("a.v", "b.v"), ("a-b-c", "a*-b"), ("yosys", "*-yosys*")] {
            assert!(!is_match(name, pattern), "{name} {pattern}");
        }
    }

    #[test]
    fn the_newest_netlist_counts() {
        let root = tempfile_dir("results");
        let write = |path: &str, age: u64, text: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            let time = std::time::SystemTime::now() - Duration::from_secs(age);
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(time).unwrap();
        };
        let find = |stage| newest(&root, &netlists(stage, ".openhighway-work/p", "top"));
        assert_eq!(find(LecTargetStage::PostSynth), None);
        let orfs = ".openhighway-work/p/results/sky130hd/top/base/1_2_yosys.v";
        let librelane = ".openhighway-work/p/runs/openhighway/06-yosys-synthesis/top.nl.v";
        write(orfs, 100, "module");
        write(librelane, 200, "module");
        write(
            ".openhighway-work/p/results/sky130hd/other/base/1_2_yosys.v",
            0,
            "module",
        );
        write(
            ".openhighway-work/p/results/nangate45/top/base/1_2_yosys.v",
            0,
            "",
        );
        assert_eq!(find(LecTargetStage::PostSynth).as_deref(), Some(orfs));
        write(librelane, 50, "module");
        assert_eq!(find(LecTargetStage::PostSynth).as_deref(), Some(librelane));
        assert_eq!(find(LecTargetStage::PostPnr), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn tempfile_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("openhighway-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}
