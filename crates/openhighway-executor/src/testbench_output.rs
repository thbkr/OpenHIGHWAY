//! Tells from the output of a testbench whether it has found an error. Most of them only print it, and
//! leave the exit code of the simulator at 0.

use openhighway_workspace::{is_verilog, is_verilog_header};

/// What is counted in summaries such as `FAILED: 0 of 12 tests`.
const COUNTED: [&str; 36] = [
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
    "issue",
    "issues",
    "mismatch",
    "mismatches",
    "of",
    "out",
    "pass",
    "passed",
    "passes",
    "problem",
    "problems",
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

/// What happens to errors, as in `ERROR: none detected`.
const NOTICED: [&str; 9] = [
    "counted",
    "detected",
    "encountered",
    "found",
    "logged",
    "observed",
    "occurred",
    "reported",
    "seen",
];

/// What is counted by counters such as `FAIL_COUNT = 3`.
const COUNTED_FAILURES: [&str; 7] = [
    "error", "errors", "fail", "failed", "fails", "failure", "failures",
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
/// - `Errors: 3`, `Error count: 2` or `FAIL_COUNT = 3` at the start of the line.
/// - What UVM prints for `UVM_ERROR` and `UVM_FATAL`, and its summary if it counts any.
///
/// Summaries that count no failures, such as `FAILED: 0`, `0 tests failed` and `ERROR: none detected`, are
/// none.
pub(crate) fn is_reported_error(line: &str) -> bool {
    let bytes = line.as_bytes();
    let has = |word: &[u8]| {
        let mut parts = bytes.windows(word.len());
        parts.any(|part| part.eq_ignore_ascii_case(word))
    };
    if !has(b"fail") && !has(b"error") && !has(b"fatal") {
        return false;
    }
    if is_severity_task(line) || is_counter(line) || is_uvm_report(line) {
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

/// `Errors: 3`, `Error count: 2`, `FAIL_COUNT = 3`. The name has to be the first thing in the line, since a
/// word in front of it changes what is counted: `Expected errors: 3`, `Injected errors: 3`, `Bit errors: 3`.
fn is_counter(line: &str) -> bool {
    let Some((name, count)) = line.split_once([':', '=']) else {
        return false;
    };
    // `ERROR_COUNT`, `error count` and `errorCount` are the same.
    let mut name = name.trim().to_ascii_lowercase();
    name.retain(|c| !matches!(c, ' ' | '\t' | '_' | '-'));
    let is_counter = match ["count", "counts", "cnt"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix))
    {
        Some(counted) => COUNTED_FAILURES.contains(&counted),
        // `error = 1` can be a signal.
        None => ["errors", "fails", "failures"].contains(&name.as_str()),
    };
    is_counter && counts_some(count)
}

/// `UVM_ERROR @ 120: ...`, `UVM_ERROR tb.sv(12) @ 120: ...`, and `UVM_ERROR :    3` in the summary, all of
/// them at the start of the line. The same for `UVM_FATAL`. Since it ends the simulation, it also counts in
/// any other form that does not say `0`.
fn is_uvm_report(line: &str) -> bool {
    let line = line.trim_start();
    let error = line.strip_prefix("UVM_ERROR");
    let Some(rest) = error.or_else(|| line.strip_prefix("UVM_FATAL")) else {
        return false;
    };
    // `UVM_ERROR_COUNT` is something else.
    if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return false;
    }
    let rest = rest.trim_start();
    let is_location = |(at, _)| {
        let (file, line) = (&rest[..at], &rest[at + 1..]);
        let number = line.split_once(')').map_or("", |(number, _)| number);
        (is_verilog(file) || is_verilog_header(file)) && number.parse::<u32>().is_ok()
    };
    if rest.starts_with('@') || rest.match_indices('(').any(is_location) {
        return true;
    }
    if error.is_some() {
        return rest.strip_prefix([':', '=']).is_some_and(counts_some);
    }
    let count = match rest.split_once([':', '=']) {
        Some((name, count)) if !name.contains(|c: char| !c.is_ascii_alphabetic()) => count,
        _ => rest,
    };
    let end = |c: char| !c.is_ascii_digit();
    let count = count.trim_start().split(end).next().unwrap_or_default();
    let is_zero = !count.is_empty() && count.chars().all(|c| c == '0');
    !is_zero && !counts_none(rest)
}

/// Whether what comes after the name of a counter is a whole number above 0, such as `3` and `3 of 12`, but
/// not `3.5 mV` or `3 expected`.
fn counts_some(rest: &str) -> bool {
    let rest = rest.trim_start();
    let end = rest.find(|c: char| !c.is_ascii_digit());
    let (count, rest) = rest.split_at(end.unwrap_or(rest.len()));
    if count.trim_start_matches('0').is_empty() {
        return false;
    }
    let mut after = rest.chars();
    let is_whole = match after.next() {
        Some('.') => !after.next().is_some_and(|c| c.is_ascii_digit()),
        Some(c) => !c.is_alphabetic() && !"_%'".contains(c),
        None => true,
    };
    // `3 expected` and `3 (expected 3)`, but not `3 (expected 0)` or `3, none expected`
    let words = words(rest);
    let is_wanted = words.iter().any(|word| is_deliberate(word))
        && words.iter().all(|word| {
            let is_other = word.is_number() && word.text != count;
            !is_other && !word.is(&NEGATIONS) && word.lower != "none"
        });
    is_whole && !is_wanted
}

/// `expected`, `expecting`, `injected`, ...
fn is_deliberate(word: &Word) -> bool {
    ["expect", "inject"]
        .iter()
        .any(|start| word.lower.starts_with(start))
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
    if previous.is(&NEGATIONS) || is_deliberate(previous) {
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

/// Whether what comes after `FAIL` or `ERROR` says that there is none, such as `: 0`, ` COUNT = 0`,
/// `: 0 of 12 tests`, `: none` or `: none detected`. In `: 0 expected, got 3`, the 0 is something else.
fn counts_none(rest: &str) -> bool {
    let words = words(rest);
    let is_count = |word: &&Word| word.is(&["count", "counter", "counts", "total", "tests"]);
    let first = usize::from(words.first().as_ref().is_some_and(is_count));
    let Some(count) = words.get(first) else {
        return false;
    };
    let next = words.get(first + 1);
    let is_counted = next.is_some_and(|next| next.is(&COUNTED));
    let is_noticed = next.is_some_and(|next| next.is(&NOTICED));
    match count.lower.as_str() {
        "no" => next.is_none() || (is_counted && !are_missed(&words)),
        "none" => next.is_none() || (is_noticed && !are_missed(&words)),
        "false" | "ok" | "pass" | "passed" => next.is_none(),
        number if count.is_zero() || number == "zero" => {
            let after = &rest[count.end..];
            let after = &after[..next.map_or(after.len(), |next| next.start - count.end)];
            // In `0 found at address 3`, it can be a value.
            let is_all = is_noticed && words.len() == first + 2;
            // `ERROR: 0, WARNING: 3`
            let is_list = next.is_some_and(|next| next.is(&["fatal", "info", "warning"]));
            let is_separate = is_list || after.contains(['/', '|', ';', ')']);
            is_counted || is_all || next.is_none() || is_separate
        }
        _ => false,
    }
}

/// Whether there should have been errors, as a test that causes some would say: `none detected, expected 1`.
/// Not in `none detected (expected 0)` or `none detected, as expected`.
fn are_missed(words: &[Word]) -> bool {
    let amounts = ["a", "an", "at", "error", "errors", "got", "one", "some"];
    words.windows(2).any(|pair| {
        let is_some = pair[1].is_number() && !pair[1].is_zero();
        pair[0].lower.starts_with("expect") && (is_some || pair[1].is(&amounts))
    })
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
            "ERROR: mismatch on bit 3",
            "ERROR: none of the replies came",
            "ERROR: none received",
            "ERROR: none expected, got 3",
            "ERROR: none detected, expected 1",
            "ERROR: none detected, expected an error",
            "ERROR: no errors detected, expected 3",
            "ERROR: no errors expected, got 3",
            "ERROR: no response detected",
            "ERROR: no info received",
            "ERROR: 0 found at address 3",
            "ERROR: 0 detected, expected 1",
            "ERROR: zero expected, got 3",
            "ERROR: 1 detected",
            "ERROR: detected",
            "Errors: 3",
            "  Errors: 3",
            "\tERRORS : 12",
            "errors=1",
            "Errors: 10",
            "Errors:          3",
            "Errors: 00000003",
            "Errors: 3.",
            "Errors: 3 of 12",
            "Errors: 3, Warnings: 0",
            "Errors: 3 (expected 0)",
            "Errors: 3, none expected",
            "Error count: 2",
            "error count = 2",
            "FAIL_COUNT = 3",
            "fail_count: 3",
            "Failure count: 1",
            "error_cnt=4",
            "errorCount: 4",
            "Failures: 2",
            "UVM_ERROR :    3",
            "UVM_ERROR : 10",
            "UVM_ERROR: 1",
            "  UVM_ERROR :    3",
            "UVM_FATAL :    1",
            "UVM_ERROR @ 0: reporter [ID] wrong",
            "UVM_ERROR @120ns: uvm_test_top [ID] wrong",
            "UVM_ERROR tb/tb_a.sv(12) @ 120: uvm_test_top [ID] wrong",
            "UVM_ERROR /a/my (1) tb/seq.svh(7) @ 0: reporter [ID] wrong",
            "UVM_FATAL @ 0: reporter [NOCOMP] No components instantiated.",
            "UVM_FATAL /uvm/base/uvm_root.svh(1042) @ 0: reporter [BUILDERR] stopping",
            "UVM_FATAL: got 0 replies",
            "UVM_FATAL [TIMEOUT] no reply",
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
            "ERROR: None.",
            "ERROR: (none)",
            "ERROR: none detected",
            "ERROR: none detected.",
            "Error: None found",
            "ERROR: none reported after 100 cycles",
            "ERROR: none detected (expected 0)",
            "ERROR: none detected, as expected",
            "[120] ERROR: none detected",
            "tb_top ERROR: none detected",
            "[ERROR] none detected",
            "*** ERROR: none detected ***",
            "*** FAIL: none detected ***",
            "FAIL: none",
            "FAIL: none detected",
            "FAILED: none",
            "ERRORS: none detected",
            "FATAL: none detected",
            "UVM_FATAL: none detected",
            "Error: no errors",
            "ERROR: no errors found",
            "ERROR: No error detected",
            "ERROR: no mismatches",
            "ERROR: no issues found",
            "ERROR: 0 detected",
            "ERROR: 0 errors",
            "ERROR: 0 errors detected in 12 tests",
            "ERROR: 0, WARNING: 3",
            "ERROR: zero",
            "ERROR: zero errors",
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
            "Errors: 0",
            "  Errors: 0",
            "Errors: 0, Warnings: 3",
            "Errors: 0 of 12",
            "Errors: 000",
            "Errors: 0.5",
            "Errors: 3.5 mV",
            "Errors: 3%",
            "Errors: 3e-6",
            "Errors: x",
            "Errors: none",
            "Errors:",
            "Errors: 3 expected",
            "Errors: 3 (expected 3)",
            "Error count: 0",
            "FAIL_COUNT = 0",
            "FAIL_COUNT == 3 ends the test",
            "error_cnt=0",
            "Expected errors: 3",
            "Expected error count: 3",
            "expected_errors = 3",
            "Injected errors: 3",
            "Bit errors: 3",
            "bit_error_count = 3",
            "[120] Errors: 3",
            "Corrected errors: 3",
            "Errors corrected: 3",
            "Max errors: 3",
            "error = 1",
            "error_rate: 3",
            "error_code = 3",
            "PASS, errors: 3",
            "UVM_ERROR :    0",
            "UVM_FATAL :    0",
            "UVM_FATAL :    0, UVM_ERROR :    0",
            "UVM_FATAL count: 0",
            "UVM_FATAL 0",
            "UVM_ERROR_COUNT = 3",
            "UVM_WARNING :    3",
            "UVM_INFO tb.sv(3) @ 0: reporter [ID] UVM_ERROR @ 0 is printed next",
            "Number of caught UVM_ERROR reports  :    3",
            "** UVM_ERROR and UVM_FATAL are counted",
            "UVM_ERROR handling is tested",
        ] {
            assert!(!is_reported_error(other), "{other}");
        }
    }
}
