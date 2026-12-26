//! Tells from the output of a testbench whether it has found an error. Most of them only print it, and
//! leave the exit code of the simulator at 0.

use openhighway_workspace::{is_verilog, is_verilog_header};

/// What is counted in summaries such as `FAILED: 0 of 12 tests`.
const COUNTED: [&str; 32] = [
    "assertion",
    "assertions",
    "case",
    "cases",
    "check",
    "checks",
    "error",
    "errors",
    "fail",
    "failed",
    "fails",
    "failure",
    "failures",
    "ignored",
    "mismatch",
    "mismatches",
    "of",
    "out",
    "pass",
    "passed",
    "passes",
    "skipped",
    "test",
    "testcase",
    "testcases",
    "tests",
    "total",
    "vector",
    "vectors",
    "violation",
    "violations",
    "warnings",
];

/// Words after which a failure is not one.
const NEGATIONS: [&str; 11] = [
    "any", "if", "never", "no", "not", "unless", "when", "whether", "without", "zero", "0",
];

const TIME: [&str; 9] = ["s", "ms", "us", "ns", "ps", "fs", "time", "at", "t"];

/// Letters, digits and `_`, so that names such as `FAIL_COUNT` are not `FAIL`.
struct Word<'a> {
    text: &'a str,
    lower: String,
    start: usize,
    end: usize,
}

impl Word<'_> {
    fn is(&self, words: &[&str]) -> bool {
        words.contains(&self.lower.as_str())
    }

    fn is_number(&self) -> bool {
        self.text.starts_with(|c: char| c.is_ascii_digit())
    }

    fn is_zero(&self) -> bool {
        self.text.chars().all(|c| c == '0')
    }
}

fn words(line: &str) -> Vec<Word<'_>> {
    let is_part = |c: char| c.is_alphanumeric() || c == '_';
    let mut words = Vec::new();
    let mut from = 0;
    while let Some(start) = line[from..].find(is_part).map(|at| from + at) {
        let rest = &line[start..];
        let end = start + rest.find(|c| !is_part(c)).unwrap_or(rest.len());
        words.push(Word {
            text: &line[start..end],
            lower: line[start..end].to_ascii_lowercase(),
            start,
            end,
        });
        from = end;
    }
    words
}

/// Whether a line of a testbench reports an error, in one of these forms:
/// - What `$error` and `$fatal` print, or `FAIL: ...` and `ERROR: ...`, perhaps after the time or the name
///   of what prints it.
/// - `[FAIL] ...`, `*** FAIL ***`, or nothing but `FAIL`.
/// - `TEST FAILED`, `Test 3 failed`, `ASSERTION FAILED` and the like.
///
/// Summaries that count no failures, such as `FAILED: 0` and `0 tests failed`, are none.
pub(crate) fn is_reported_error(line: &str) -> bool {
    let bytes = line.as_bytes();
    let has = |word: &[u8]| {
        let mut parts = bytes.windows(word.len());
        parts.any(|part| part.eq_ignore_ascii_case(word))
    };
    if !has(b"fail") && !has(b"error") && !has(b"fatal") {
        return false;
    }
    if is_severity_task(line) {
        return true;
    }
    let words = words(line);
    (0..words.len()).any(|i| {
        let word = &words[i];
        let is_failure = word.is(&["fail", "failed", "failure"]);
        if !is_failure && !word.is(&["error", "fatal"]) {
            return false;
        }
        let (before, after) = (&line[..word.start], &line[word.end..]);
        // Others are parts of a longer name, such as `fail-safe`.
        let joined = after.strip_prefix('-');
        let is_whole = !joined.is_some_and(|rest| rest.starts_with(char::is_alphanumeric));
        is_label(line, &words, i)
            || (is_marked(line, &words, i) && !counts_none(after))
            || (is_failure && is_whole && before.trim_end().ends_with("**") && !counts_none(after))
            || (is_failure && words.len() == 1 && word.lower != "failure")
            || is_verdict(line, &words, i)
    })
}

/// `ERROR: <file>:<line>: <message>` in Icarus Verilog, and `[<time>] %Error: <file>:<line>: <message>` in
/// Verilator.
fn is_severity_task(line: &str) -> bool {
    let starts = ["ERROR: ", "FATAL: ", "%Error: ", "%Fatal: "];
    let start = |start: &&str| match line.split_once(*start) {
        Some(("", rest)) => Some(rest),
        Some((time, rest)) if time.starts_with('[') && time.ends_with("] ") => Some(rest),
        _ => None,
    };
    let Some(rest) = starts.iter().find_map(start) else {
        return false;
    };
    let mut parts = rest.splitn(3, ':');
    let file = parts.next().unwrap_or_default();
    let is_number = |number: &str| number.parse::<u32>().is_ok();
    (is_verilog(file) || is_verilog_header(file))
        && parts.next().is_some_and(is_number)
        && parts.next().is_some()
}

/// The word in front of another one, if there is nothing but space between them.
fn previous<'a, 'b>(line: &str, words: &'b [Word<'a>], i: usize) -> Option<&'b Word<'a>> {
    let previous = &words[i.checked_sub(1)?];
    let is_next = line[previous.end..words[i].start].trim().is_empty();
    is_next.then_some(previous)
}

/// Whether a word is the second one of `PASS/FAIL`, `[PASS] | [FAIL]` or `PASS or FAIL`, which are the names
/// of a result, and not the result.
fn is_choice(line: &str, words: &[Word], i: usize) -> bool {
    let end = words[i].start;
    let mut others = words[..i].iter().rev();
    let mut other = others.next();
    if other.is_some_and(|word| word.lower == "or") {
        other = others.next();
    }
    other.is_some_and(|other| {
        let between = line[other.end..end].trim_end_matches("or ");
        other.is(&["pass", "passed"]) && !between.contains([':', '=', ',', ';', '.', '0'])
    })
}

/// `[FAIL]`
fn is_marked(line: &str, words: &[Word], i: usize) -> bool {
    line[..words[i].start].trim_end().ends_with('[')
        && line[words[i].end..].trim_start().starts_with(']')
        && !is_choice(line, words, i)
}

/// `FAIL: ...`
fn is_label(line: &str, words: &[Word], i: usize) -> bool {
    let word = &words[i];
    let after = line[word.end..].trim_start();
    let Some(rest) = after.strip_prefix(':') else {
        return false;
    };
    if rest.starts_with(':') {
        return false;
    }
    let before = &line[..word.start];
    let mut last = before.chars().rev();
    match last.next() {
        // Verilator says so about itself, and quoted text is about something else.
        Some('%' | '$' | '"' | '\'' | '`') => return false,
        Some('-' | '.' | '/' | '\\') if last.next().is_some_and(char::is_alphanumeric) => {
            // `PASS/FAIL: 9/1`
            if !is_choice(line, words, i) {
                return false;
            }
        }
        _ => {}
    }
    if is_choice(line, words, i) {
        let mut results = self::words(rest).into_iter();
        let first = results.next();
        let second = results.next();
        return match (first, second) {
            (Some(first), _) if first.is(&["fail", "failed"]) => true,
            (Some(passed), Some(failed)) => {
                passed.is_number() && failed.is_number() && !failed.is_zero()
            }
            _ => false,
        };
    }
    if counts_none(rest) {
        return false;
    }
    let is_failure = word.lower.starts_with("fail");
    // `PASS: 9, FAIL: 1`, as opposed to `PASS: FAIL: is not set`
    if words[0].is(&["pass", "passed"]) {
        let count = self::words(rest).into_iter().next();
        return is_failure && count.is_some_and(|count| count.text.parse::<u64>().is_ok());
    }
    if !is_failure && is_value(rest) {
        return false;
    }
    let Some(previous) = previous(line, words, i) else {
        return true;
    };
    if previous.is_number() || previous.is(&TIME) {
        return true;
    }
    if previous.is(&NEGATIONS)
        || ["expect", "inject"]
            .iter()
            .any(|w| previous.lower.starts_with(w))
    {
        return false;
    }
    // `Bit error: ...` and `MAX ERROR: 3` measure something.
    let is_upper = !word.text.contains(|c: char| c.is_ascii_lowercase());
    let is_count = rest.trim_start().starts_with(|c: char| c.is_ascii_digit());
    is_upper && (is_failure || !(is_count || rest.trim().is_empty()))
}

/// `TEST FAILED`, `Test #3 failed`, `ASSERTION FAILED: ...`
fn is_verdict(line: &str, words: &[Word], i: usize) -> bool {
    let word = &words[i];
    if word.lower != "failed" && word.text != "FAIL" {
        return false;
    }
    let is_near = |i: usize| {
        let between = &line[words[i].end..words[i + 1].start];
        between
            .chars()
            .all(|c| c.is_whitespace() || "#:-\"'".contains(c))
    };
    let mut subject = i;
    for _ in 0..2 {
        if subject == 0 || !is_near(subject - 1) {
            return false;
        }
        subject -= 1;
        if !words[subject].is_number() {
            break;
        }
    }
    let subjects = [
        "assertion",
        "assertions",
        "simulation",
        "test",
        "testbench",
        "testcase",
        "tests",
    ];
    if !words[subject].is(&subjects) || counts_none(&line[word.end..]) {
        return false;
    }
    // Some versions of Verilator say so about `$info` and `$warning`.
    if line.contains("-Info: ") || line.contains("%Warning") {
        return false;
    }
    let Some(before) = previous(line, words, subject) else {
        return true;
    };
    // `0/5 tests failed`, `0 of 5 tests failed`
    let is_total = before.is_number()
        && words[..subject - 1]
            .iter()
            .rev()
            .find(|word| !word.is(&["of", "out"]))
            .is_some_and(|count| {
                let between = line[count.end..before.start].trim();
                count.is_zero() && ["/", "of", "out of"].contains(&between)
            });
    !before.is(&NEGATIONS) && !is_total
}

/// Whether what comes after `FAIL` says that there is none, such as `: 0`, ` COUNT = 0`, `: 0 of 12 tests` or
/// `: none`. In `: 0 expected, got 3`, the 0 is something else.
fn counts_none(rest: &str) -> bool {
    let words = words(rest);
    let is_count = |word: &&Word| word.is(&["count", "counter", "counts", "total", "tests"]);
    let first = usize::from(words.first().as_ref().is_some_and(is_count));
    let Some(count) = words.get(first) else {
        return false;
    };
    let next = words.get(first + 1);
    let is_counted = next.is_some_and(|next| next.is(&COUNTED));
    match count.lower.as_str() {
        "no" => next.is_none() || is_counted,
        "false" | "none" | "ok" | "pass" | "passed" => next.is_none(),
        _ if count.is_zero() => {
            let after = &rest[count.end..];
            let after = &after[..next.map_or(after.len(), |next| next.start - count.end)];
            is_counted || next.is_none() || after.contains(['/', '|', ';', ')'])
        }
        _ => false,
    }
}

/// Whether there is nothing but a number with a fraction, and perhaps its unit.
fn is_value(rest: &str) -> bool {
    let mut parts = rest.split_whitespace();
    let number = parts.next().unwrap_or_default();
    let number = number.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    let is_fraction = number.contains('.') || rest.contains('%');
    is_fraction && number.parse::<f64>().is_ok() && parts.nth(1).is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_told_from_what_only_sounds_like_them() {
        for error in [
            "FAIL: expected 5, got 3",
            "FAIL",
            "  FAILED!  ",
            "Fail: q is 3",
            "FAILED: 2 of 12 tests",
            "FAIL: 0 expected, got 3",
            "FAIL: 0 != 5",
            "FAIL: 0x00 != 0x12",
            "FAIL: no reply",
            "FAIL: none of the replies came",
            "FAIL:",
            "[120] FAIL: q",
            "[120 ns] ERROR: q",
            "120 ns ERROR: q",
            "@120: ERROR: q",
            "Time 120 FAIL: q",
            "0 ERROR: q after reset",
            "tb_top.monitor: ERROR: q",
            "tb_top ERROR: q",
            "Error: count is wrong",
            "ERROR: 3",
            "PASS: 9, FAIL: 1",
            "PASS/FAIL: 9/1",
            "PASS/FAIL: FAIL",
            "Tests FAILED: 3",
            "[FAIL] adder: 3 + 4 = 8",
            "[ FAILED ] adder",
            "[ERROR] adder",
            "test 1 [FAIL]",
            "*** FAIL",
            "*** FAILED ***",
            "**** FAIL: q ****",
            "*** Failure ***",
            "*** FAILURES: 3 *** TEST FAILED ***",
            "TEST FAILED",
            "Test failed.",
            "=== TEST FAILED (3 errors) ===",
            "Test 3 failed: q",
            "Test #3: FAILED",
            "TEST: FAIL",
            "3 tests failed",
            "3/5 TESTS FAILED",
            "10 of 12 tests failed",
            "0 warnings, 2 tests failed",
            "TESTS FAILED: 2",
            "SIMULATION FAILED",
            "ASSERTION FAILED: q",
            "Assertion failed in tb_a: q",
        ] {
            assert!(is_reported_error(error), "{error}");
        }
        for other in [
            "",
            "PASS",
            "PASS: all errors were found",
            "ALL TESTS PASSED",
            "0 failures",
            "0 errors",
            "NO ERRORS",
            "no errors, no failures",
            "errors = 0",
            "ERRORS: 0",
            "FAIL_COUNT = 0",
            "FAIL_COUNT: 0",
            "FAIL COUNT: 0",
            "FAIL: 0",
            "FAIL = 0",
            "FAILED: 0 of 12 tests",
            "FAILED: 0/12",
            "FAIL: 0, PASS: 12",
            "FAIL: 0 PASS: 12",
            "FAIL: 0 | 12",
            "PASS: 12 FAIL: 0",
            "PASS/FAIL: 12/0",
            "PASS/FAIL: PASS",
            "PASS or FAIL: PASS",
            "[PASS] / [FAIL] tells the result",
            "PASS: FAIL: is not set",
            "ERROR: 0",
            "ERROR: none",
            "Error: no errors",
            "FAIL: false",
            "Error: 0.02",
            "ERROR: 1.5 mV",
            "Error: 3%",
            "MAX ERROR: 3",
            "Bit error: detected",
            "expected ERROR: seen",
            "without ERROR: seen",
            "error_flag: 1",
            "u_dut.error: 1",
            "UVM_ERROR :    0",
            "** TESTS=3 PASS=3 FAIL=0 SKIP=0 **",
            "*** FAIL: 0 ***",
            "*** FAILURES: 0 ***",
            "*** NO FAILURE ***",
            "*** FAIL-SAFE MODE ***",
            "*** ERROR INJECTION ***",
            "[FAIL] 0 tests",
            "[FAILED] 0",
            "0 tests failed",
            "0 TEST FAILED",
            "0/5 TESTS FAILED",
            "0 of 5 tests failed",
            "0 out of 5 tests failed",
            "No test failed",
            "no assertion failed",
            "TESTS FAILED: 0",
            "TEST FAILED = 0",
            "Look at the waveform if a test fails",
            "starting the failure test",
            "[10] -Info: tb.v:9: Assertion failed in top.tb: hello",
            "[10] %Warning: tb.v:9: Assertion failed in top.tb: hello",
            "a failed attempt, ä",
        ] {
            assert!(!is_reported_error(other), "{other}");
        }
    }
}
