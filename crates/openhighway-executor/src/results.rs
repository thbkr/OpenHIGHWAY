//! Finds results that are on the server of a project only.

use openhighway_core::{CoreError, Result};
use openhighway_runtime::ExecutionRuntime;
use std::collections::BTreeMap;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use crate::script::Script;

/// The newest file that matches one of the patterns, relative to the workspace. `*` stands for any part of a name.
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
