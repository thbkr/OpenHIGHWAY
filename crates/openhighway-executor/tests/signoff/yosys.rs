//! Tells whether the tests with the real Yosys can run here. The tests of `openhighway-rtl` use this file, too.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// The oldest version that all of these tests were seen to pass with. Up to 0.62, `equiv_simple` stops at state
/// machines with an asynchronous reset whose codes the synthesis has changed. Some distributions still have 0.33.
const OLDEST: [u32; 2] = [0, 64];
/// With `1`, these tests fail where they would be skipped otherwise. CI sets it.
const REQUIRED: &str = "OPENHIGHWAY_REQUIRE_REAL_YOSYS";

/// Whether there is a Yosys that is new enough. If not, the caller has nothing to do, unless the tests are required:
/// then this panics.
pub fn has_real_yosys() -> bool {
    static PROBLEM: OnceLock<Option<String>> = OnceLock::new();
    let is_required = std::env::var(REQUIRED).is_ok_and(|value| value == "1");
    let problem = PROBLEM.get_or_init(|| {
        let problem = problem_of(&run(&["-V"]), || run(&["-p", "help select"])).err();
        if let Some(problem) = problem.as_ref().filter(|_| !is_required) {
            // Unlike `eprintln`, this is shown for tests that pass.
            let _ = writeln!(
                std::io::stderr(),
                "Skipped the tests with the real Yosys: {problem}. Set {REQUIRED}=1 to make them fail instead."
            );
        }
        problem
    });
    if let Some(problem) = problem {
        assert!(!is_required, "{REQUIRED}=1, but {problem}");
    }
    problem.is_none()
}

/// What Yosys prints. None if there is none.
fn run(arguments: &[&str]) -> Option<String> {
    let mut yosys = Command::new("yosys");
    let output = yosys.args(arguments).stdin(Stdio::null()).output().ok()?;
    let found = output.status.success();
    found.then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn problem_of(
    version: &Option<String>,
    about_select: impl FnOnce() -> Option<String>,
) -> Result<(), String> {
    let text = version.as_ref().ok_or("there is no Yosys in the PATH")?;
    let [major, minor] = OLDEST;
    let needed = format!("at least {major}.{minor} is needed");
    let found = version_of(text).ok_or_else(|| {
        format!(
            "the version of Yosys is not clear from '{}', and {needed}",
            text.trim()
        )
    })?;
    if found < OLDEST {
        return Err(format!("Yosys is {}.{}, and {needed}", found[0], found[1]));
    }
    match about_select().is_some_and(|help| help.contains("-list-mod")) {
        true => Ok(()),
        false => Err("the 'select' command of Yosys has no '-list-mod'".into()),
    }
}

/// `Yosys 0.72+ (git sha1 …)` or `Yosys 0.9`.
fn version_of(text: &str) -> Option<[u32; 2]> {
    let version = text.trim().strip_prefix("Yosys ")?;
    let mut numbers = version.split(|c: char| !c.is_ascii_digit());
    let mut next = || numbers.next()?.parse().ok();
    Some([next()?, next()?])
}

#[test]
fn old_or_missing_tools_are_noticed() {
    let select = |option: &str| Some(format!("    select [ {option} ] <selection>\n"));
    let judge = |version: Option<&str>, option| {
        let version = version.map(String::from);
        problem_of(&version, || select(option))
    };
    for version in [
        "Yosys 0.64 (git sha1 0123abcde)",
        "Yosys 0.72+\n",
        "Yosys 1.0",
    ] {
        assert_eq!(judge(Some(version), "-list-mod"), Ok(()), "{version}");
    }
    for (version, option, problem) in [
        (None, "-list-mod", "there is no Yosys in the PATH"),
        (
            Some("Yosys 0.33 (git sha1 2584903a060)"),
            "-list-mod",
            "Yosys is 0.33, and at least 0.64 is needed",
        ),
        (
            Some("Yosys 0.62 (git sha1 0123abcde, g++ 14.3.0)"),
            "-list-mod",
            "Yosys is 0.62, and at least 0.64 is needed",
        ),
        (
            Some("Yosys 0.9+932"),
            "-list-mod",
            "Yosys is 0.9, and at least 0.64 is needed",
        ),
        (
            Some("Yosys (custom)\n"),
            "-list-mod",
            "the version of Yosys is not clear from 'Yosys (custom)', and at least 0.64 is needed",
        ),
        (
            Some("Yosys 0.64"),
            "-list",
            "the 'select' command of Yosys has no '-list-mod'",
        ),
    ] {
        assert_eq!(judge(version, option), Err(problem.into()));
    }
}
