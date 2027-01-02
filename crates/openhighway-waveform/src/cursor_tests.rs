//! Values at cursors, which must not depend on how far the view is zoomed out.

use crate::WaveformStore;
use crate::tests::{TestWorkspace, close};
use openhighway_core::*;
use std::fmt::Write;

fn query(
    store: &WaveformStore,
    id: &str,
    signals: &[&str],
    x_range: [f64; 2],
    cursor_x: &[f64],
) -> Result<WaveformQueryResponse> {
    store.query(&WaveformQueryRequest {
        document_id: id.into(),
        signal_ids: signals.iter().map(|id| id.to_string()).collect(),
        x_range,
        max_buckets: 64,
        cursor_x: cursor_x.to_vec(),
    })
}

/// Values of one signal at the cursors.
fn at(
    store: &WaveformStore,
    id: &str,
    signal: &str,
    range: [f64; 2],
    cursors: &[f64],
) -> Vec<Option<String>> {
    let mut response = query(store, id, &[signal], range, cursors).unwrap();
    assert_eq!(response.cursor_values.len(), 1);
    response.cursor_values.remove(signal).unwrap()
}

fn transitions(series: &WaveformSeries) -> (&Option<String>, &[DigitalTransition]) {
    match series {
        WaveformSeries::Digital {
            initial_value,
            transitions,
            ..
        } => (initial_value, transitions),
        other => panic!("not digital: {other:?}"),
    }
}

/// What a view that is zoomed in until it shows every change has at a position.
fn zoomed_in(store: &WaveformStore, id: &str, signal: &str, x: f64, width: f64) -> Option<String> {
    let view = [x - width, x + width];
    let response = query(store, id, &[signal], view, &[]).unwrap();
    let (initial, changes) = transitions(&response.series[0]);
    assert!(changes.iter().all(|change| !change.is_multi));
    let last = changes.iter().rfind(|change| change.x <= x);
    last.map(|change| change.value.clone())
        .or_else(|| initial.clone())
}

#[test]
fn collapsed_changes_have_exact_values_at_cursors() {
    let ws = TestWorkspace::new("cursors");
    // A clock with a period of 10 ps, next to a bus that changes with it.
    let mut vcd = String::from(
        "$timescale 1ps $end $scope module t $end $var wire 1 ! clk $end $var wire 8 # bus [7:0] $end $upscope $end $enddefinitions $end\n",
    );
    for i in 0..100_000 {
        let bus = match i % 7 {
            0 => "bxxxxxxxx".into(),
            1 => "bzz01".into(),
            _ => format!("b{:b}", i % 256),
        };
        writeln!(vcd, "#{}\n{}!\n{bus} #", 10 + i * 5, i % 2).unwrap();
    }
    ws.write("dense.vcd", &vcd);
    let store = ws.store();
    let bounds = store.describe("dense.vcd").unwrap().x_bounds;

    // Cursors all over the file: on changes, right before and after them, and between them.
    let mut state = 1u64;
    let cursors: Vec<f64> = (0..160)
        .map(|i| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let step = (state >> 33) % 99_999;
            let offset = [0.0, 0.25, 2.5, 4.75][i % 4];
            (10.0 + step as f64 * 5.0 + offset) / 1000.0
        })
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    for cursors in cursors.chunks(16) {
        let response = query(&store, "dense.vcd", &["t.clk", "t.bus"], bounds, cursors).unwrap();
        for (signal, series) in ["t.clk", "t.bus"].iter().zip(&response.series) {
            let values = &response.cursor_values[*signal];
            assert_eq!(values.len(), cursors.len());
            let (_, changes) = transitions(series);
            for (x, value) in cursors.iter().zip(values) {
                let bucket = changes.iter().rfind(|change| change.x <= *x).unwrap();
                assert!(bucket.is_multi, "{signal} at {x}: {bucket:?}");
                let expected = zoomed_in(&store, "dense.vcd", signal, *x, 0.012);
                assert_eq!(*value, expected, "{signal} at {x}");
                if *signal == "t.clk" {
                    let step = ((x * 1000.0 - 10.0) / 5.0 + 1e-6).floor() as u64;
                    assert_eq!(value.as_deref(), Some(["0", "1"][step as usize % 2]));
                    seen.insert(value.clone());
                }
            }
        }
    }
    // Neither of the two is only what the bucket ends with.
    assert_eq!(seen.len(), 2);
}

#[test]
fn both_formats_of_a_simulation_have_the_same_values_at_cursors() {
    let ws = TestWorkspace::new("cursors-formats");
    let store = ws.store();
    // Everything is in the first of the buckets.
    let far_out = [0.0, 100_000.0];
    let cursors = [12.0, 24.999, 25.0, 44.0, 45.0, 1e6];
    for file in ["counter.vcd", "counter.fst"] {
        let response = query(&store, file, &["tb.dut.count"], far_out, &cursors).unwrap();
        let (_, changes) = transitions(&response.series[0]);
        assert!(changes[0].is_multi);
        let values = &response.cursor_values["tb.dut.count"];
        for (x, value) in cursors.iter().zip(values).take(5) {
            let expected = zoomed_in(&store, file, "tb.dut.count", *x, 5.0);
            assert_eq!(*value, expected, "{file} at {x}");
        }
        let expected = ["00000000", "00000000", "00000001", "00000010", "00000011"];
        let first: Vec<&str> = values[..5].iter().flatten().map(String::as_str).collect();
        assert_eq!(first, expected, "{file}");
        // The last value lasts.
        assert!(values[5].is_some());
    }
}

#[test]
fn cursors_may_be_where_nothing_is() {
    let ws = TestWorkspace::new("cursors-outside");
    ws.write(
        "late.vcd",
        "$timescale 1ns $end $scope module t $end $var wire 1 ! a $end $var wire 1 # b $end $upscope $end $enddefinitions $end\n#0\n0#\n#10\n1!\n#20\n0!\n#30\n",
    );
    ws.write("late.csv", "time,y\n10,1\n20,2\n");
    let store = ws.store();
    let cursors = [
        20.0,
        9.999,
        f64::NAN,
        10.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        20.0,
    ];
    let values = at(&store, "late.vcd", "t.a", [0.0, 30.0], &cursors);
    let expected = [Some("0"), None, None, Some("1"), None, None, Some("0")];
    assert_eq!(values, expected.map(|value| value.map(String::from)));
    let values = at(&store, "late.csv", "y", [0.0, 30.0], &cursors);
    let expected = [Some("2"), None, None, Some("1"), None, None, Some("2")];
    assert_eq!(values, expected.map(|value| value.map(String::from)));

    // Every signal has as many values as there are cursors. What is asked twice is answered once.
    let signals = ["t.a", "t.b", "t.a"];
    let response = query(&store, "late.vcd", &signals, [0.0, 5.0], &[5.0, 1.0]).unwrap();
    let json = serde_json::to_value(&response).unwrap();
    let expected = serde_json::json!({ "t.a": [null, null], "t.b": ["0", "0"] });
    assert_eq!(json["cursor_values"], expected);

    // Without cursors, the answer is as it has always been.
    let response = query(&store, "late.vcd", &signals, [0.0, 5.0], &[]).unwrap();
    let json = serde_json::to_value(&response).unwrap();
    assert!(json.get("cursor_values").is_none(), "{json}");

    assert!(query(&store, "late.vcd", &["t.a"], [0.0, 5.0], &[1.0; 16]).is_ok());
    let many = query(&store, "late.vcd", &["t.a"], [0.0, 5.0], &[1.0; 17]);
    assert!(matches!(many, Err(CoreError::Config(_))), "{many:?}");
}

#[test]
fn analog_values_at_cursors_are_on_the_line_between_samples() {
    let ws = TestWorkspace::new("cursors-analog");
    // A triangle with a period of 4, of which a view of everything only shows the envelope.
    let mut csv = String::from("time,y\n");
    for i in 0..40_000 {
        writeln!(csv, "{i},{}", [0.0, 1.25, 2.5, 1.25][i % 4]).unwrap();
    }
    ws.write("triangle.csv", &csv);
    let store = ws.store();
    let cursors = [0.0, 1.0, 20_002.0, 20_002.5, 20_003.0, 20_003.6, 39_999.0];
    let everything = [0.0, 39_999.0];
    let values = at(&store, "triangle.csv", "y", everything, &cursors);
    let numbers: Vec<f64> = values
        .iter()
        .map(|value| value.as_ref().unwrap().parse().unwrap())
        .collect();
    let expected = [0.0, 1.25, 2.5, 1.875, 1.25, 0.5, 1.25];
    let mut pairs = numbers.iter().zip(expected);
    assert!(pairs.all(|(a, b)| close(*a, b)), "{numbers:?}");
    // Samples are not rounded, and so exact as text.
    assert_eq!(values[1].as_deref(), Some("1.25"));
    assert_eq!(values[2].as_deref(), Some("2.5"));
    let outside = at(&store, "triangle.csv", "y", everything, &[-0.1, 39_999.1]);
    assert_eq!(outside, [None, None]);

    // Signals of the type `real` jump. From there on, they have the new value.
    ws.write(
        "real.vcd",
        "$timescale 1ns $end $scope module t $end $var real 64 ! r $end $upscope $end $enddefinitions $end\n#0\nr0.5 !\n#10\nr1.5 !\n#20\nr-2 !\n#30\n",
    );
    let cursors = [0.0, 9.5, 10.0, 19.0, 20.0, 30.0, 30.5];
    let values = at(&store, "real.vcd", "t.r", [0.0, 30.0], &cursors);
    let values: Vec<Option<&str>> = values.iter().map(Option::as_deref).collect();
    let expected = ["0.5", "0.5", "1.5", "1.5", "-2", "-2"].map(Some);
    assert_eq!(values[..6], expected);
    assert_eq!(values[6], None);

    // The difference of the samples is too large for a number.
    ws.write("huge.csv", "time,y\n0,1.5e308\n1,-1.5e308\n");
    let values = at(&store, "huge.csv", "y", [0.0, 1.0], &[0.0, 0.5, 1.0]);
    assert!(values[0].is_some() && values[1].is_none() && values[2].is_some());
}
