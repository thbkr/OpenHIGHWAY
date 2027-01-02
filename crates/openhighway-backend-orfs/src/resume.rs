//! Runs that start in the middle of the flow.
//!
//! The stages before are kept as they are. If the run changes something that they were made with, such as a
//! setting or, for an ECO, the result that it starts from, the original is put aside in the directory
//! `resume` of the project. The next run that starts at the beginning puts it back, so that it repeats what is
//! needed and nothing of the ECO is left.

use openhighway_backend_common::{ECO_PROCS, read_if_exists, work_dir};
use openhighway_core::{CoreError, LogSeverity, ProjectManifest, Result};
use openhighway_executor::{ExecContext, Resume};
use openhighway_workspace::Workspace;
use std::collections::BTreeMap;
use std::time::SystemTime;

use crate::config::CONFIG_MK;
use crate::exec::{backend_error, make, make_args_for, results_path, write_files};

/// What each stage leaves to the next one, without the extension.
const RESULTS: [(&str, &str); 6] = [
    ("synth", "1_synth"),
    ("floorplan", "2_floorplan"),
    ("place", "3_place"),
    ("cts", "4_cts"),
    ("route", "5_route"),
    ("finish", "6_final"),
];

/// The first stage that is not what the settings say, and where the results are.
const MARKER: &str = "resume/from";

/// Puts back what was put aside.
const RESTORE: &str = r#"
work=$1; results=$2
for file in "$work"/resume/settings/*; do
  if [ -f "$file" ]; then mv -f "$file" "$work/" || exit 1; fi
done
for file in "$work"/resume/results/*; do
  if [ -f "$file" ]; then mv -f "$file" "$results/" || exit 1; fi
done
"#;

/// Gets the results for the stage after `$3`, without the changes of an earlier ECO, and prints what is wrong
/// with them. The rest are the results of the stages before that, and after `--`, of those that follow.
const FIND_START: &str = r#"
work=$1; results=$2; name=$3; shift 3
for end in odb sdc; do
  if [ -f "$work/resume/results/$name.$end" ]; then
    mv -f "$work/resume/results/$name.$end" "$results/" || exit 1
  fi
done
if [ ! -s "$results/$name.odb" ] || [ ! -s "$results/$name.sdc" ]; then echo "openhighway-missing:$name"; fi
while [ $# -gt 0 ] && [ "$1" != -- ]; do
  if [ "$results/$1.odb" -nt "$results/$name.odb" ]; then echo "openhighway-newer:$1"; fi
  shift
done
if [ $# -gt 0 ]; then shift; fi
for later in "$@"; do rm -f "$work/resume/results/$later.odb" "$work/resume/results/$later.sdc"; done
"#;

/// Puts files of `$1` aside, unless there is an older version already.
const KEEP_SETTINGS: &str = r#"
work=$1; kept=$work/resume/settings; shift
mkdir -p "$kept" || exit 1
for name in "$@"; do
  if [ -f "$work/$name" ] && [ ! -f "$kept/$name" ]; then
    cp -p "$work/$name" "$kept/.new" && mv -f "$kept/.new" "$kept/$name" || exit 1
  fi
done
"#;

/// Forgets an earlier run that had the settings of the stages before.
const FORGET: &str = r#"
if [ -z "$(ls -A "$1/resume/settings" 2>/dev/null)" ]; then rm -rf "$1/resume"; fi
"#;

/// Copies the result `$3` for the ECO, with the constraints `$4` if there are any.
const COPY_RESULT: &str = r#"
work=$1; results=$2; name=$3; eco=$work/resume/eco
rm -rf "$eco" && mkdir -p "$eco" "$work/resume/results" &&
cp -p "$results/$name.odb" "$eco/" && cp "${4:-$results/$name.sdc}" "$eco/$name.sdc"
"#;

/// Puts the result aside and the changed one in its place.
const REPLACE_RESULT: &str = r#"
work=$1; results=$2; name=$3; eco=$work/resume/eco
for end in odb sdc; do
  cp -p "$results/$name.$end" "$eco/old.$end" || exit 1
done
for end in odb sdc; do
  mv -f "$eco/old.$end" "$work/resume/results/$name.$end" || exit 1
done
for end in sdc odb; do
  mv -f "$eco/new.$end" "$results/$name.$end" || exit 1
done
rm -rf "$eco"
"#;

/// Goes after [`ECO_PROCS`]. The script of ORFS for opening a result knows how to load the libraries, constraints
/// and parasitics.
const MAKE_CHANGE: &str = r#"
source $::env(SCRIPTS_DIR)/open.tcl
if {[info exists ::env(DONT_USE_CELLS)] && $::env(DONT_USE_CELLS) ne ""} {
  set_dont_use $::env(DONT_USE_CELLS)
}
if {$::env(OPENHIGHWAY_ECO) ne ""} {
  set openhighway::legalize detailed_placement
  if {[info commands detailed_placement_helper] ne ""} {
    set openhighway::legalize detailed_placement_helper
  }
  openhighway::change $::env(OPENHIGHWAY_ECO) $::env(OPENHIGHWAY_STAGE) $openhighway::legalize
}
report_worst_slack -max
report_worst_slack -min
write_sdc -no_timestamp $::env(OPENHIGHWAY_OUT).sdc
write_db $::env(OPENHIGHWAY_OUT).odb
"#;

fn index_of(stage: &str) -> Result<usize> {
    let index = RESULTS.iter().position(|(id, _)| *id == stage);
    index.ok_or_else(|| CoreError::Config(format!("ORFS has no stage '{stage}'")))
}

/// Name of the result that a run starts from.
fn start_of(resume: &Resume) -> Result<&'static str> {
    Ok(RESULTS[index_of(&resume.after)?].1)
}

/// The number that the names of the results of a stage begin with.
pub(crate) fn number_of(stage: &str) -> Result<usize> {
    Ok(index_of(stage)? + 1)
}

fn missing(project: &ProjectManifest, resume: &Resume, name: &str) -> CoreError {
    CoreError::Config(format!(
        "'{}' cannot start: there is no result of '{}' for {} ({name}.odb and {name}.sdc in {}). Run the flow to '{}' first",
        resume.from,
        resume.after,
        project.pdk,
        results_path(project),
        resume.after
    ))
}

fn outdated(resume: &Resume, newer: &str) -> CoreError {
    let stage = RESULTS.iter().find(|(_, name)| *name == newer);
    let stage = stage.map_or(newer, |(id, _)| id);
    CoreError::Config(format!(
        "'{}' cannot start: the result of '{}' is older than that of '{stage}'. Run the flow to '{}' first",
        resume.from, resume.after, resume.after
    ))
}

/// Looks for the results that a run starts from. Returns when they were made.
pub(crate) fn check(
    project: &ProjectManifest,
    workspace: &Workspace,
    resume: &Resume,
) -> Result<SystemTime> {
    let dir = results_path(project);
    let modified = |name: &str, end: &str| {
        let file = workspace.locate(&format!("{dir}/{name}.{end}")).ok()?;
        let metadata = file.metadata().ok()?;
        let exists = metadata.is_file() && metadata.len() > 0;
        metadata.modified().ok().filter(|_| exists)
    };
    let index = index_of(&resume.after)?;
    let name = RESULTS[index].1;
    let made = modified(name, "odb").filter(|_| modified(name, "sdc").is_some());
    let made = made.ok_or_else(|| missing(project, resume, name))?;
    for (_, earlier) in &RESULTS[..index] {
        if modified(earlier, "odb").is_some_and(|time| time > made) {
            return Err(outdated(resume, earlier));
        }
    }
    Ok(made)
}

/// Runs a script without output. The first argument is the run directory.
async fn sh(ctx: &ExecContext, script: &str, args: &[&str], what: &str) -> Result<Vec<String>> {
    let work = work_dir(&ctx.project);
    let fixed = ["-c", script, "resume", &work];
    let args = fixed.iter().chain(args).map(|arg| arg.to_string());
    let args = args.collect();
    let (output, lines) = ctx.exec_capture("sh", args).await?;
    match output.exit_code {
        0 => Ok(lines),
        code => Err(backend_error(format!("{what} (exit code {code})"))),
    }
}

/// The stage and the directory of [`MARKER`].
async fn marker(ctx: &ExecContext) -> Result<Option<(String, String)>> {
    let path = format!("{}/{MARKER}", work_dir(&ctx.project));
    let text = read_if_exists(ctx, &path).await?;
    let marker = text
        .as_deref()
        .and_then(|text| text.trim().split_once('\n'));
    Ok(marker.map(|(stage, dir)| (stage.into(), dir.into())))
}

/// Discards the results of a stage and of all that follow.
async fn clean_from(ctx: &ExecContext, stage: &str) -> Result<()> {
    let stages = &RESULTS[index_of(stage)?..];
    let goals: Vec<String> = stages.iter().map(|(id, _)| format!("clean_{id}")).collect();
    let goals: Vec<&str> = goals.iter().map(String::as_str).collect();
    make(ctx, &goals).await
}

/// For a run from the beginning: forgets what earlier ones have changed that started in the middle.
pub(crate) async fn undo(ctx: &ExecContext) -> Result<()> {
    let Some((stage, results)) = marker(ctx).await? else {
        return Ok(());
    };
    let text = format!(
        "An earlier run started from '{stage}' with changes that are not part of the project, discarding its results"
    );
    ctx.log(LogSeverity::Info, text).await;
    let problem = "the results before the ECO could not be restored";
    sh(ctx, RESTORE, &[&results], problem).await?;
    clean_from(ctx, &stage).await?;
    // Last, so that all this is repeated if it is interrupted.
    let remove = r#"rm -rf "$1/resume""#;
    sh(
        ctx,
        remove,
        &[],
        "the copies of the ECO could not be deleted",
    )
    .await?;
    Ok(())
}

/// Finds the results that a run starts from, and undoes an earlier ECO of the same stage.
pub(crate) async fn find_start(ctx: &ExecContext, resume: &Resume) -> Result<()> {
    let (results, index) = (results_path(&ctx.project), index_of(&resume.after)?);
    let name = RESULTS[index].1;
    let names = |stages: &[(&str, &'static str)]| -> Vec<&'static str> {
        stages.iter().map(|(_, name)| *name).collect()
    };
    let mut args = vec![results.as_str(), name];
    args.extend(names(&RESULTS[..index]));
    args.push("--");
    args.extend(names(&RESULTS[index + 1..]));
    let problem = format!("the result of '{}' could not be restored", resume.after);
    let lines = sh(ctx, FIND_START, &args, &problem).await?;
    if lines
        .iter()
        .any(|line| line.starts_with("openhighway-missing:"))
    {
        return Err(missing(&ctx.project, resume, name));
    }
    let mut newer = lines.iter();
    match newer.find_map(|line| line.strip_prefix("openhighway-newer:")) {
        Some(newer) => Err(outdated(resume, newer)),
        None => Ok(()),
    }
}

/// Prepares the results that a run starts from. `outdated` are generated files with their names, paths and new
/// contents. The earlier stages were made with other settings if there are any.
pub(crate) async fn start(
    ctx: &ExecContext,
    resume: &Resume,
    outdated: Vec<(String, String, String)>,
) -> Result<()> {
    let marked = marker(ctx).await?;
    let is_plain = !resume.has_eco() && outdated.is_empty();
    if !outdated.is_empty() {
        mark(ctx, resume).await?;
        let names: Vec<&str> = outdated.iter().map(|(name, ..)| name.as_str()).collect();
        let problem = "the settings of the earlier stages could not be kept";
        sh(ctx, KEEP_SETTINGS, &names, problem).await?;
        write_files(ctx, outdated).await?;
    }
    // Before anything is deleted, because the commands of the user may fail.
    if resume.has_eco() {
        make_eco(ctx, resume).await?;
    }
    if marked.is_some() || resume.has_eco() {
        mark(ctx, resume).await?;
    }
    let text = format!(
        "Starting from the result of '{}'. The stages up to it are not repeated",
        resume.after
    );
    ctx.log(LogSeverity::Info, text).await;
    clean_from(ctx, &resume.from).await?;
    if resume.has_eco() {
        let (results, name) = (results_path(&ctx.project), start_of(resume)?);
        let problem = "the result of the ECO could not be saved";
        sh(ctx, REPLACE_RESULT, &[&results, name], problem).await?;
    }
    if let Some((stage, _)) = marked
        && is_plain
        && index_of(&stage)? >= index_of(&resume.from)?
    {
        // Nothing is left of the earlier run, unless it had other settings.
        let problem = "the copies of the ECO could not be deleted";
        sh(ctx, FORGET, &[], problem).await?;
    }
    Ok(())
}

/// Writes [`MARKER`].
async fn mark(ctx: &ExecContext, resume: &Resume) -> Result<()> {
    let first = match marker(ctx).await? {
        Some((stage, _)) if index_of(&stage)? < index_of(&resume.from)? => stage,
        _ => resume.from.clone(),
    };
    let path = format!("{}/{MARKER}", work_dir(&ctx.project));
    let text = format!("{first}\n{}\n", results_path(&ctx.project));
    ctx.runtime.write_text_file(&path, &text).await
}

/// Makes the changed version of the result that a run starts from.
async fn make_eco(ctx: &ExecContext, resume: &Resume) -> Result<()> {
    let (work, results) = (work_dir(&ctx.project), results_path(&ctx.project));
    let name = start_of(resume)?;
    let sdc = resume.eco_sdc.as_deref().unwrap_or_default();
    let text = match (&resume.eco_tcl, &resume.eco_sdc) {
        (Some(_), None) => format!("ECO: changing the result of '{}'", resume.after),
        (tcl, _) => format!(
            "ECO: changing the result of '{}'{} with the constraints of {sdc}",
            resume.after,
            if tcl.is_some() { " and going on" } else { "" }
        ),
    };
    ctx.log(LogSeverity::Info, text).await;
    let problem = format!("the result of '{}' could not be copied", resume.after);
    sh(ctx, COPY_RESULT, &[&results, name, sdc], &problem).await?;

    let dir = format!("{work}/resume/eco");
    let script = format!("{dir}/run.tcl");
    let text = format!("# Generated by OpenHIGHWAY{ECO_PROCS}{MAKE_CHANGE}");
    ctx.runtime.write_text_file(&script, &text).await?;
    let mut commands = String::new();
    if let Some(tcl) = &resume.eco_tcl {
        commands = format!("{dir}/eco.tcl");
        ctx.runtime.write_text_file(&commands, tcl).await?;
    }
    // Only make knows the variables that the scripts of ORFS need. They look for the constraints beside the
    // database, or among the results.
    let rule = format!(
        "openhighway-eco: ; RESULTS_DIR={dir} ODB_FILE={dir}/{name}.odb GUI_TIMING=1 OPENHIGHWAY_STAGE={} \
         OPENHIGHWAY_ECO={commands} OPENHIGHWAY_OUT={dir}/new $(OPENROAD_CMD) {script}",
        resume.after
    );
    let goals = ["--eval", &rule, "openhighway-eco"];
    let args = make_args_for(ctx, &format!("{work}/{CONFIG_MK}"), &goals);
    let output = ctx.exec("sh", args, BTreeMap::new()).await?;
    if output.exit_code != 0 {
        return Err(backend_error(format!(
            "the ECO failed with exit code {}, so '{}' did not start",
            output.exit_code, resume.from
        )));
    }
    Ok(())
}
