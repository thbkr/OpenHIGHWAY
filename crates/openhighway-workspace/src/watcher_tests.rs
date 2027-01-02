use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use crate::WorkspaceWatcher;
use crate::tests::Fixture;
use crate::watcher::is_ignored;

/// Longer than a change may take to be noticed, even if the computer is busy.
const TIMEOUT: Duration = Duration::from_secs(20);
/// Longer than changes that belong together are collected.
const QUIET: Duration = Duration::from_millis(600);

struct Changes {
    received: Receiver<Vec<String>>,
    /// Dropped first, so that nobody sends any more.
    _watcher: WorkspaceWatcher,
}

impl Changes {
    fn of(root: &Path) -> Self {
        let (sender, received) = channel();
        let on_change = move |paths| {
            let _ = sender.send(paths);
        };
        let _watcher = WorkspaceWatcher::start(root.to_path_buf(), on_change).unwrap();
        Self { received, _watcher }
    }

    /// Watches the workspace, and waits until it does.
    fn ready(fixture: &Fixture) -> Self {
        let changes = Self::of(&fixture.root);
        changes.wait_until_ready(fixture);
        changes
    }

    fn wait_until_ready(&self, fixture: &Fixture) {
        let start = Instant::now();
        while start.elapsed() < TIMEOUT {
            fixture.put("ready.txt", "");
            if self.received.recv_timeout(QUIET).is_ok() {
                self.rest();
                return;
            }
        }
        panic!("nothing is reported");
    }

    /// Everything until nothing has happened for a while.
    fn rest(&self) -> Vec<String> {
        let batches = std::iter::from_fn(|| self.received.recv_timeout(QUIET).ok());
        let mut paths: Vec<String> = batches.flatten().collect();
        paths.sort();
        paths.dedup();
        paths
    }

    /// Everything until a path is among it, and what comes right after that.
    fn until(&self, path: &str) -> Vec<String> {
        let start = Instant::now();
        let mut paths = Vec::new();
        while !paths.iter().any(|p| p == path) {
            let left = TIMEOUT.saturating_sub(start.elapsed());
            match self.received.recv_timeout(left) {
                Ok(batch) => paths.extend(batch),
                Err(_) => panic!("{path} is not reported, only {paths:?}"),
            }
        }
        paths.extend(self.rest());
        paths.sort();
        paths.dedup();
        paths
    }
}

#[test]
fn reports_what_programs_save() {
    let fixture = Fixture::new();
    fixture.put("rtl/top.sv", "module top; endmodule");
    let changes = Changes::ready(&fixture);

    // In place, as most editors do.
    fixture.put("rtl/top.sv", "module top(input a); endmodule");
    assert_eq!(changes.until("rtl/top.sv"), ["rtl/top.sv"]);

    // Next to it, as others do. Nobody wants to know about the other file.
    let path = |name: &str| fixture.root.join(name);
    fixture.put("rtl/top.sv.tmp", "module top(input b); endmodule");
    std::fs::rename(path("rtl/top.sv.tmp"), path("rtl/top.sv")).unwrap();
    assert_eq!(changes.until("rtl/top.sv"), ["rtl/top.sv"]);

    // With a name that says nothing, as `sed -i` does.
    fixture.put("rtl/sedAbC123", "module top(input c); endmodule");
    std::fs::rename(path("rtl/sedAbC123"), path("rtl/top.sv")).unwrap();
    assert_eq!(changes.until("rtl/top.sv"), ["rtl/top.sv"]);

    std::fs::remove_file(path("rtl/top.sv")).unwrap();
    assert_eq!(changes.until("rtl/top.sv"), ["rtl/top.sv"]);
}

#[test]
fn reports_projects_and_files_that_come_and_go() {
    let fixture = Fixture::new();
    fixture.put("chip.ohw", "{}");
    fixture.put("blocks/alu/alu.ohw", "{}");
    let changes = Changes::ready(&fixture);
    let path = |name: &str| fixture.root.join(name);
    for project in ["chip.ohw", "blocks/alu/alu.ohw"] {
        fixture.put(project, "{\"name\": \"in place\"}");
        assert_eq!(changes.until(project), [project]);
        let other = format!("{project}.tmp");
        fixture.put(&other, "{\"name\": \"at once\"}");
        std::fs::rename(path(&other), path(project)).unwrap();
        assert_eq!(changes.until(project), [project]);
        std::fs::remove_file(path(project)).unwrap();
        assert_eq!(changes.until(project), [project]);
        // The same name again, as after a checkout of another branch.
        fixture.put(project, "{}");
        assert_eq!(changes.until(project), [project]);
    }
    fixture.put("blocks/alu/new.sdc", "");
    assert_eq!(changes.until("blocks/alu/new.sdc"), ["blocks/alu/new.sdc"]);
    std::fs::remove_dir_all(path("blocks/alu")).unwrap();
    let gone = changes.until("blocks/alu");
    assert!(gone.contains(&"blocks/alu".into()), "{gone:?}");
}

/// A busy computer may stop any thread for longer than changes are collected. That splits the changes of a round,
/// or adds a late one of another file. So only most rounds have to go well, but none may break the rule that a
/// report comes after the changes were collected for their full time.
#[test]
fn reports_a_save_once_and_soon() {
    const COLLECTED: Duration = Duration::from_millis(150);
    const GOOD_ROUNDS: usize = 5;
    const ROUNDS: usize = 2 * GOOD_ROUNDS;
    // Each round has its own file, so that a late report cannot be taken for one of the next round.
    let file = |round: usize| format!("analog/ota{round}.sch");
    let fixture = Fixture::new();
    for round in 0..ROUNDS {
        fixture.put(&file(round), "v {}");
    }
    let changes = Changes::ready(&fixture);
    let (mut good, mut others) = (Vec::new(), Vec::new());
    for round in 0..ROUNDS {
        let file = file(round);
        let start = Instant::now();
        for step in 0..20 {
            fixture.put(&file, &format!("v {{}} {step}"));
        }
        let (mut reports, mut is_alone, mut last) = (0, true, Duration::ZERO);
        loop {
            let wait = if reports == 0 { TIMEOUT } else { QUIET };
            let Ok(paths) = changes.received.recv_timeout(wait) else {
                break;
            };
            if paths.contains(&file) {
                (reports, last) = (reports + 1, start.elapsed());
                is_alone &= paths.len() == 1;
            }
        }
        assert!(reports > 0, "{file} is not reported");
        // The time of another file may have begun earlier.
        let least = COLLECTED * reports;
        assert!(
            !is_alone || last >= least,
            "{reports} reports after {last:?}"
        );
        match reports == 1 && is_alone {
            true => good.push(last),
            false => others.push((reports, last)),
        }
        if good.len() == GOOD_ROUNDS {
            break;
        }
    }
    assert_eq!(good.len(), GOOD_ROUNDS, "reported more often: {others:?}");
    // Much sooner than the results of a run, which are collected for a second.
    let fastest = good.iter().min().unwrap();
    assert!(*fastest < Duration::from_millis(500), "{good:?}");
}

#[test]
fn does_not_wait_for_the_end_of_many_changes() {
    let fixture = Fixture::new();
    let changes = Changes::ready(&fixture);
    let start = Instant::now();
    let mut reported = 0;
    while start.elapsed() < Duration::from_secs(2) {
        fixture.put("capture.csv", &format!("{:?}", start.elapsed()));
        reported += changes.received.try_iter().count();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!((3..=14).contains(&reported), "{reported}");
}

#[test]
fn collects_the_results_of_a_run_for_longer() {
    let fixture = Fixture::new();
    fixture.put(".openhighway-work/p/results/1_synth.v", "");
    let changes = Changes::ready(&fixture);
    let start = Instant::now();
    let mut reported = 0;
    while start.elapsed() < Duration::from_secs(3) {
        fixture.put(".openhighway-work/p/results/1_synth.v", "x");
        reported += changes.received.try_iter().count();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!((1..=4).contains(&reported), "{reported}");

    // The files of the user do not wait.
    fixture.put(".openhighway-work/p/results/1_synth.v", "y");
    fixture.put("top.sv", "");
    let saved = Instant::now();
    while !(changes.received.recv_timeout(TIMEOUT).unwrap()).contains(&"top.sv".into()) {}
    assert!(saved.elapsed() < Duration::from_millis(900));
}

#[test]
fn ignores_tools_logs_and_temporary_files() {
    let fixture = Fixture::new();
    let ignored = [
        ".git/index",
        ".git/refs/heads/main",
        "ip/core/.git/HEAD",
        "ui/node_modules/x/index.js",
        "sim/target/debug/x",
        ".venv/bin/python",
        ".openhighway-work/.scripts/1.sh",
        ".openhighway-work/p/logs/1_synth.log",
        ".openhighway-work/p/logs/run-1/log.jsonl",
        ".openhighway-work/p/schematic-cache/1.svg",
        ".openhighway-work/p/objects/yosys.log",
        "rtl/.openhighway-12-3.tmp",
        "rtl/.top.sv.swp",
        "rtl/top.sv~",
        "rtl/.#top.sv",
        "rtl/#top.sv#",
        ".goutputstream-ABCDEF",
    ];
    // Some are there from the beginning, others get their directory later.
    for path in ignored.iter().step_by(2) {
        fixture.put(path, "");
    }
    fixture.put("rtl/top.sv", "");
    fixture.put(".openhighway-work/p/results/final.def", "");
    let changes = Changes::ready(&fixture);
    for path in ignored {
        fixture.put(path, "changed");
        assert!(is_ignored(Path::new(path)), "{path}");
    }
    fixture.put(".openhighway-work/p/results/final.def", "changed");
    fixture.put("rtl/top.sv", "changed");
    let expected = [".openhighway-work/p/results/final.def", "rtl/top.sv"];
    let paths = changes.until(expected[0]);
    let is_known = |path: &&String| {
        // Of directories that are new, the ones around the files are reported.
        !fixture.root.join(path).is_dir()
    };
    let files: Vec<&String> = paths.iter().filter(is_known).collect();
    assert_eq!(files, expected);

    // Reading is no change.
    std::fs::read(fixture.root.join("rtl/top.sv")).unwrap();
    std::fs::read_dir(fixture.root.join("rtl")).unwrap().count();
    assert_eq!(changes.rest(), [""; 0]);
    for path in ["target.sv", "rtl/git/a.v", "logs/a.log", "a.tmp.v", "tmp"] {
        assert!(!is_ignored(Path::new(path)), "{path}");
    }
}

#[test]
fn follows_directories() {
    let fixture = Fixture::new();
    fixture.put("old/deep/a.v", "");
    let changes = Changes::ready(&fixture);
    let path = |name: &str| fixture.root.join(name);

    // Everything in a new directory is new.
    fixture.put("new/deep/b.v", "");
    let paths = changes.until("new/deep/b.v");
    assert_eq!(paths, ["new", "new/deep", "new/deep/b.v"]);
    fixture.put("new/deep/b.v", "changed");
    assert_eq!(changes.until("new/deep/b.v"), ["new/deep/b.v"]);

    // It is not mistaken for the old one after it was moved.
    std::fs::rename(path("old"), path("moved")).unwrap();
    let paths = changes.until("moved/deep/a.v");
    assert!(paths.contains(&"old".into()), "{paths:?}");
    fixture.put("moved/deep/a.v", "changed");
    assert_eq!(changes.until("moved/deep/a.v"), ["moved/deep/a.v"]);

    // Also if another one gets the name.
    fixture.put("old/deep/c.v", "");
    changes.until("old/deep/c.v");
    fixture.put("old/deep/c.v", "changed");
    assert_eq!(changes.until("old/deep/c.v"), ["old/deep/c.v"]);

    std::fs::remove_dir_all(path("moved")).unwrap();
    let paths = changes.until("moved");
    assert!(paths.contains(&"moved/deep/a.v".into()), "{paths:?}");
}

#[test]
fn survives_a_workspace_that_comes_and_goes() {
    let fixture = Fixture::new();
    std::fs::remove_dir_all(&fixture.root).unwrap();
    let changes = Changes::of(&fixture.root);
    assert_eq!(changes.rest(), [""; 0]);

    fixture.put("rtl/top.sv", "");
    changes.until("rtl/top.sv");
    fixture.put("rtl/top.sv", "changed");
    assert_eq!(changes.until("rtl/top.sv"), ["rtl/top.sv"]);

    std::fs::remove_dir_all(&fixture.root).unwrap();
    changes.until("rtl/top.sv");
    fixture.put("rtl/top.sv", "");
    changes.until("rtl/top.sv");

    // Another directory gets the name, without a moment in between.
    let other = fixture.root.with_file_name("other");
    std::fs::create_dir_all(other.join("rtl")).unwrap();
    std::fs::write(other.join("rtl/other.sv"), "").unwrap();
    std::fs::rename(&fixture.root, fixture.root.with_file_name("old")).unwrap();
    std::fs::rename(&other, &fixture.root).unwrap();
    changes.until("rtl/other.sv");
    fixture.put("rtl/other.sv", "changed");
    assert_eq!(changes.until("rtl/other.sv"), ["rtl/other.sv"]);
    // The old one does not matter any more.
    std::fs::write(fixture.root.with_file_name("old/rtl/top.sv"), "x").unwrap();
    assert_eq!(changes.rest(), [""; 0]);
}

#[test]
fn is_silent_after_it_was_dropped() {
    let fixture = Fixture::new();
    let changes = Changes::ready(&fixture);
    let Changes { received, _watcher } = changes;
    assert_eq!(_watcher.root(), fixture.root);
    fixture.put("late.v", "");
    let start = Instant::now();
    drop(_watcher);
    // Nothing keeps the thread, so that it was not given up.
    assert!(start.elapsed() < Duration::from_secs(5));
    // The other end is gone, too.
    assert!(received.recv_timeout(TIMEOUT).is_err());
}

/// As if macOS had asked the user whether the application may see the folder, and nobody had answered yet.
#[test]
fn does_not_wait_for_a_thread_that_is_stuck() {
    let fixture = Fixture::new();
    let (sender, received) = channel();
    let (answer, question) = channel::<()>();
    let on_change = move |paths: Vec<String>| {
        let _ = sender.send(paths);
        let _ = question.recv();
    };
    let watcher = WorkspaceWatcher::start(fixture.root.clone(), on_change).unwrap();
    let start = Instant::now();
    while received.recv_timeout(QUIET).is_err() {
        assert!(start.elapsed() < TIMEOUT, "nothing is reported");
        fixture.put("a.v", "");
    }
    // The thread does not go on before there is an answer.
    fixture.put("b.v", "");
    let start = Instant::now();
    drop(watcher);
    let waited = start.elapsed();
    assert!(waited >= Duration::from_millis(250), "{waited:?}");
    assert!(waited < Duration::from_secs(5), "{waited:?}");

    // The next workspace works meanwhile.
    let other = Fixture::new();
    let changes = Changes::ready(&other);
    other.put("c.v", "");
    changes.until("c.v");
    // Later, the thread ends without another report.
    answer.send(()).unwrap();
    assert!(received.recv_timeout(TIMEOUT).is_err());
}

#[test]
fn can_be_dropped_by_itself() {
    let fixture = Fixture::new();
    let slot = std::sync::Arc::new(std::sync::Mutex::new(None::<WorkspaceWatcher>));
    let (sender, received) = channel();
    let own = std::sync::Arc::clone(&slot);
    let on_change = move |_| {
        drop(own.lock().unwrap().take());
        let _ = sender.send(());
    };
    let watcher = WorkspaceWatcher::start(fixture.root.clone(), on_change).unwrap();
    *slot.lock().unwrap() = Some(watcher);
    let start = Instant::now();
    while start.elapsed() < TIMEOUT {
        fixture.put("a.v", "");
        if received.recv_timeout(QUIET).is_ok() {
            // Ends the thread, which then drops the sender.
            assert!(received.recv_timeout(TIMEOUT).is_err());
            return;
        }
    }
    panic!("nothing is reported");
}

#[cfg(unix)]
#[test]
fn does_not_follow_links() {
    let fixture = Fixture::new();
    let outside = fixture.root.with_file_name("outside");
    std::os::unix::fs::symlink(&outside, fixture.root.join("link")).unwrap();
    let changes = Changes::ready(&fixture);
    std::fs::write(outside.join("secret.txt"), "changed").unwrap();
    assert_eq!(changes.rest(), [""; 0]);

    // Names that cannot be opened are not reported, and stop nothing.
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::OsStr::from_bytes(b"\xff.v");
    // Not every file system allows them.
    let _ = std::fs::write(fixture.root.join(name), "");
    fixture.put("a.v", "");
    assert_eq!(changes.until("a.v"), ["a.v"]);
}
