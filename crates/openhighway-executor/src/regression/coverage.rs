//! Reads the coverage that Verilator writes, and adds it up for each file of the design.

use openhighway_core::{CoverageSummary, FileCoverageEntry};
use std::collections::{BTreeMap, BTreeSet};

/// What tests have covered of the design.
pub(super) struct Coverage {
    files: BTreeMap<String, File>,
}

/// Lines and toggles, and whether some test has reached them in any instance of the module.
#[derive(Default)]
struct File {
    lines: BTreeMap<u32, bool>,
    /// Lines with a branch that was taken, even if that branch has no lines of its own.
    reached: BTreeSet<u32>,
    /// By line, column, and signal with its bit and direction.
    toggles: BTreeMap<(u32, u32, String), bool>,
}

/// Path as everybody but Verilator writes it.
fn plain(path: &str) -> &str {
    path.trim_start_matches("./")
}

/// `100` if there is nothing to cover.
fn percent(hit: u32, total: u32) -> f64 {
    match total {
        0 => 100.0,
        _ => 100.0 * f64::from(hit) / f64::from(total),
    }
}

/// Lines such as `3-5,8`.
fn lines(ranges: &str) -> impl Iterator<Item = u32> {
    ranges.split(',').flat_map(|range| {
        let (first, last) = range.split_once('-').unwrap_or((range, range));
        let bounds = first.trim().parse().ok().zip(last.trim().parse().ok());
        bounds
            .map(|(first, last)| first..=last)
            .into_iter()
            .flatten()
    })
}

impl Coverage {
    /// Everything outside of `files` is left out, such as testbenches.
    pub(super) fn new<'a>(files: impl IntoIterator<Item = &'a String>) -> Self {
        let files = files.into_iter();
        let files = files.map(|file| (plain(file).to_string(), File::default()));
        Self {
            files: files.collect(),
        }
    }

    /// Adds what a file of Verilator tells. Each of its lines is `C '<keys>' <count>`, and each key is
    /// `\x01<name>\x02<value>`.
    pub(super) fn add(&mut self, data: &str) {
        for line in data.lines() {
            let point = line.strip_prefix("C '");
            let Some((keys, count)) = point.and_then(|point| point.rsplit_once("' ")) else {
                continue;
            };
            let key = |name: &str| {
                let mut keys = keys.split('\x01').filter_map(|key| key.split_once('\x02'));
                keys.find_map(|(n, value)| (n == name).then_some(value))
            };
            let Some(file) = key("f").and_then(|file| self.files.get_mut(plain(file))) else {
                continue;
            };
            let number = |name: &str| key(name).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
            let is_hit = count.trim().parse::<u64>().is_ok_and(|count| count > 0);
            let page = key("page").unwrap_or_default();
            if page.starts_with("v_toggle") {
                let signal = key("o").unwrap_or_default().to_string();
                let position = (number("l"), number("n"), signal);
                *file.toggles.entry(position).or_default() |= is_hit;
            } else if page.starts_with("v_line") || page.starts_with("v_branch") {
                for line in key("S").into_iter().flat_map(lines) {
                    *file.lines.entry(line).or_default() |= is_hit;
                }
                if is_hit {
                    file.reached.insert(number("l"));
                }
            }
        }
    }

    /// Files that no test uses.
    pub(super) fn unused(&self) -> impl Iterator<Item = &str> {
        let unused = self.files.iter().filter(|(_, file)| file.is_empty());
        unused.map(|(path, _)| path.as_str())
    }

    /// How many files the totals are about.
    pub(super) fn used(&self) -> usize {
        self.files.values().filter(|file| !file.is_empty()).count()
    }

    /// `unused` are files that belong to the design although no test uses them. They are listed with
    /// 0 %, and not in the totals, because only Verilator knows what there is to cover in them.
    pub(super) fn summary(&self, unused: &[String], warning: Option<String>) -> CoverageSummary {
        let is_listed = |path: &String, file: &File| !file.is_empty() || unused.contains(path);
        let listed = self
            .files
            .iter()
            .filter(|(path, file)| is_listed(path, file));
        let files: Vec<FileCoverageEntry> = listed.map(|(path, file)| file.entry(path)).collect();
        let sum = |count: fn(&FileCoverageEntry) -> u32| files.iter().map(count).sum::<u32>();
        let (lines_hit, lines_total) = (sum(|f| f.lines_hit), sum(|f| f.lines_total));
        let (toggles_hit, toggles_total) = (sum(|f| f.toggles_hit), sum(|f| f.toggles_total));
        // Without any data, nothing is known to be covered.
        let total = |hit, total| {
            if self.used() == 0 {
                0.0
            } else {
                percent(hit, total)
            }
        };
        CoverageSummary {
            total_lines_hit: lines_hit,
            total_lines: lines_total,
            line_coverage_pct: total(lines_hit, lines_total),
            total_toggles_hit: toggles_hit,
            total_toggles: toggles_total,
            toggle_coverage_pct: total(toggles_hit, toggles_total),
            files,
            warning,
        }
    }
}

impl File {
    fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.toggles.is_empty()
    }

    fn entry(&self, path: &str) -> FileCoverageEntry {
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let is_covered = |(line, is_hit): &(&u32, &bool)| **is_hit || self.reached.contains(line);
        let uncovered = self.lines.iter().filter(|line| !is_covered(line));
        let uncovered_lines: Vec<u32> = uncovered.map(|(line, _)| *line).collect();
        let lines_hit = count(self.lines.len() - uncovered_lines.len());
        let lines_total = count(self.lines.len());
        let toggles_hit = count(self.toggles.values().filter(|is_hit| **is_hit).count());
        let toggles_total = count(self.toggles.len());
        let percent = |hit, total| {
            if self.is_empty() {
                0.0
            } else {
                percent(hit, total)
            }
        };
        FileCoverageEntry {
            file_path: path.into(),
            lines_hit,
            lines_total,
            line_pct: percent(lines_hit, lines_total),
            toggles_hit,
            toggles_total,
            toggle_pct: percent(toggles_hit, toggles_total),
            uncovered_lines,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A point as Verilator 5 writes it.
    fn point(file: &str, line: u32, page: &str, object: &str, lines: &str, count: u32) -> String {
        let lines = match lines {
            "" => String::new(),
            lines => format!("\x01S\x02{lines}"),
        };
        format!(
            "C '\x01f\x02{file}\x01l\x02{line}\x01n\x025\x01t\x02line\x01page\x02{page}\x01o\x02{object}{lines}\x01h\x02tb.dut' {count}\n"
        )
    }

    #[test]
    fn adds_up_all_tests_and_instances() {
        let files = ["./rtl/a.v".to_string(), "rtl/b.v".into(), "rtl/c.v".into()];
        let mut coverage = Coverage::new(&files);
        let first = "# SystemC::Coverage-3\n".to_string()
            + &point("rtl/a.v", 3, "v_line/a", "block", "3-4,9", 7)
            + &point("rtl/a.v", 5, "v_line/a", "if", "5-6", 0)
            + &point("rtl/a.v", 5, "v_line/a", "else", "", 7)
            + &point("rtl/a.v", 7, "v_branch/a", "if", "7", 0)
            + &point("rtl/a.v", 7, "v_branch/a", "else", "8", 0)
            + &point("rtl/a.v", 2, "v_toggle/a", "q[0]:0->1", "", 1)
            + &point("rtl/a.v", 2, "v_toggle/a", "q[0]:1->0", "", 0)
            + &point("rtl/a.v", 2, "v_user/a", "cover", "2", 0)
            + &point("tb/tb.v", 1, "v_line/tb", "block", "1-20", 1);
        coverage.add(&first);
        let unused: Vec<&str> = coverage.unused().collect();
        assert_eq!(unused, ["rtl/b.v", "rtl/c.v"]);

        let summary = coverage.summary(&[], Some("careful".into()));
        assert_eq!(summary.warning.as_deref(), Some("careful"));
        let [a] = &summary.files[..] else {
            panic!("{summary:?}");
        };
        assert_eq!(a.file_path, "rtl/a.v");
        // The condition in line 5 was checked, although it was never true.
        assert_eq!(a.uncovered_lines, [6, 7, 8]);
        assert_eq!((a.lines_hit, a.lines_total), (4, 7));
        assert_eq!((a.toggles_hit, a.toggles_total), (1, 2));
        assert_eq!(a.toggle_pct, 50.0);

        // Another test, with another instance.
        let second = point("./rtl/a.v", 7, "v_branch/a", "else", "8", 2)
            + &point("rtl/a.v", 2, "v_toggle/a", "q[0]:1->0", "", 3)
            + &point("rtl/b.v", 1, "v_toggle/b", "x:0->1", "", 0)
            + "C 'not a point\nC '' x\n";
        coverage.add(&second);
        let summary = coverage.summary(&["rtl/c.v".to_string()], None);
        assert_eq!(coverage.used(), 2);
        // Listed without a part in the totals.
        let [_, _, c] = &summary.files[..] else {
            panic!("{summary:?}");
        };
        assert_eq!((c.file_path.as_str(), c.lines_total), ("rtl/c.v", 0));
        assert_eq!((c.line_pct, c.toggle_pct), (0.0, 0.0));
        assert_eq!(summary.files[0].uncovered_lines, [6]);
        assert_eq!(summary.files[1].line_pct, 100.0);
        assert_eq!((summary.total_lines_hit, summary.total_lines), (6, 7));
        assert_eq!((summary.total_toggles_hit, summary.total_toggles), (2, 3));
        assert!((summary.line_coverage_pct - 600.0 / 7.0).abs() < 1e-9);
    }

    #[test]
    fn nothing_is_covered_without_data() {
        let summary = Coverage::new(&["rtl/a.v".to_string()]).summary(&[], None);
        assert!(summary.files.is_empty());
        assert_eq!(summary.line_coverage_pct, 0.0);
        assert_eq!(summary.toggle_coverage_pct, 0.0);
    }
}
