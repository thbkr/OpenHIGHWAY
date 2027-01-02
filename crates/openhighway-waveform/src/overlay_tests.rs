use super::*;
use crate::tests::{TestWorkspace, close};
use openhighway_core::*;

/// Three equal poles behind a gain, as ngspice writes the result of `.ac dec 20 1 100meg`.
fn three_poles(dc_gain: f64, pole_hz: f64, decades: i32) -> String {
    let count = decades * 20 + 1;
    let mut raw = format!(
        "Title: amplifier\nDate: today\nPlotname: AC Analysis\nFlags: complex\nNo. Variables: 2\n\
         No. Points: {count}\nVariables:\n\t0\tfrequency\tfrequency grid=3\n\t1\tv(out)\tvoltage\n\
         Values:\n"
    );
    for i in 0..count {
        let f = 10f64.powf(f64::from(i) / 20.0);
        let magnitude = dc_gain / (1.0 + (f / pole_hz).powi(2)).powf(1.5);
        let phase = -3.0 * (f / pole_hz).atan();
        let (im, re) = phase.sin_cos();
        raw += &format!(
            " {i}\t{f:e},0.0\n\t{:e},{:e}\n\n",
            magnitude * re,
            magnitude * im
        );
    }
    raw
}

fn source(path: &str, signal_id: &str) -> OverlayTraceSource {
    OverlayTraceSource {
        path: path.into(),
        label: path.trim_end_matches(".raw").into(),
        signal_id: signal_id.into(),
    }
}

fn request(sources: &[(&str, &str)]) -> WaveformOverlayRequest {
    WaveformOverlayRequest {
        project_id: "amp-1".into(),
        sources: sources.iter().map(|(p, s)| source(p, s)).collect(),
        x_range: None,
        max_buckets: 500,
        cursor_x: Vec::new(),
    }
}

#[test]
fn corners_share_axes_and_have_their_own_margins() {
    let ws = TestWorkspace::new("overlay");
    ws.write("sim_tt_25c/ac.raw", three_poles(100.0, 1e4, 8));
    ws.write("sim_ss_125c/ac.raw", three_poles(4.0, 1e3, 7));
    let store = ws.store();
    let db = "ac1.db(v(out))";
    let corners = [("sim_tt_25c/ac.raw", db), ("sim_ss_125c/ac.raw", db)];
    let all = store.overlay(&request(&corners)).unwrap();
    assert_eq!((all.x_unit.as_str(), all.x_is_log), ("Hz", true));
    assert_eq!(all.x_bounds, all.x_range);
    assert!(close(all.x_bounds[0], 1.0) && close(all.x_bounds[1], 1e8));
    let [tt, ss] = &all.traces[..] else {
        panic!("{all:?}");
    };
    assert_eq!(
        (tt.label.as_str(), ss.path.as_str()),
        ("sim_tt_25c/ac", "sim_ss_125c/ac.raw")
    );
    assert_eq!(all.y_bounds[0], tt.y_bounds[0].min(ss.y_bounds[0]));
    assert!((all.y_bounds[1] - 40.0).abs() < 1e-6);

    // Every pole adds 60° where the phase has turned by 180°, which is at sqrt(3) times its
    // frequency, and takes away a factor of 2.
    let near = |value: Option<f64>, expected: f64, tolerance: f64| {
        let value = value.unwrap();
        assert!(
            (value - expected).abs() < tolerance,
            "{value} != {expected}"
        );
    };
    let markers = tt.bode_markers.as_ref().unwrap();
    near(markers.dc_gain_db, 40.0, 1e-6);
    near(markers.phase_crossover_hz, 3f64.sqrt() * 1e4, 40.0);
    near(
        markers.gain_margin_db,
        20.0 * (8.0f64 / 100.0).log10(),
        0.05,
    );
    let unity = (100f64.powf(2.0 / 3.0) - 1.0).sqrt();
    near(markers.ugbw_hz, unity * 1e4, 50.0);
    near(
        markers.phase_margin_deg,
        180.0 - 3.0 * unity.atan().to_degrees(),
        0.1,
    );
    let markers = ss.bode_markers.as_ref().unwrap();
    near(markers.gain_margin_db, 20.0 * 2f64.log10(), 0.05);
    assert!(markers.phase_margin_deg.unwrap() > 0.0);

    // Margins do not depend on what is visible, and other signals have none.
    let mut zoomed = request(&[corners[0], ("sim_tt_25c/ac.raw", "ac1.phase(v(out))")]);
    zoomed.x_range = Some([10.0, 100.0]);
    zoomed.max_buckets = 1;
    let zoomed = store.overlay(&zoomed).unwrap();
    assert_eq!(zoomed.x_range, [10.0, 100.0]);
    assert!(close(zoomed.x_bounds[1], 1e8));
    assert_eq!(
        zoomed.traces[0].bode_markers.as_ref().unwrap().ugbw_hz,
        tt.bode_markers.as_ref().unwrap().ugbw_hz
    );
    assert!(zoomed.traces[1].bode_markers.is_none());
    // At least 64 buckets, however few were asked for.
    assert_eq!(zoomed.traces[0].buckets.len(), 21);
}

#[test]
fn long_waveforms_are_reduced_without_losing_extremes() {
    let ws = TestWorkspace::new("overlay-long");
    let mut table = String::from("time,y\n");
    for i in 0..100_000 {
        let y = if i == 54_321 {
            5.0
        } else {
            f64::from(i % 7) / 10.0
        };
        table += &format!("{i},{y}\n");
    }
    ws.write("tt.csv", table);
    ws.write("ff.csv", "time,y\n-10,-1\n20,0\n");
    let store = ws.store();
    let id = &store.describe("tt.csv").unwrap().signals[0].id;
    let mut request = request(&[("tt.csv", id), ("ff.csv", id)]);
    request.max_buckets = 1_000_000;
    let all = store.overlay(&request).unwrap();
    assert_eq!(all.x_bounds, [-10.0, 99_999.0]);
    assert_eq!(all.y_bounds, [-1.0, 5.0]);
    let count = all.traces[0].buckets.len();
    assert!((4000..=4096).contains(&count), "{count}");
}

#[test]
fn cursors_have_exact_values_at_any_zoom() {
    let ws = TestWorkspace::new("overlay-cursors");
    // Hundreds of samples share a bucket when everything is visible.
    let y = |i: u32| f64::from(i % 7) / 10.0 + f64::from(i) * 1e-3;
    let rows = (0..100_000).map(|i| format!("{i},{}\n", y(i)));
    ws.write("tt.csv", format!("time,y\n{}", rows.collect::<String>()));
    ws.write("ff.csv", "time,y\n10,-1\n20,0\n20,4\n30,8\n");
    let store = ws.store();
    let id = &store.describe("tt.csv").unwrap().signals[0].id;
    let mut request = request(&[("tt.csv", id), ("ff.csv", id)]);
    let between = |i: u32, t: f64| y(i) + (y(i + 1) - y(i)) * t;
    request.cursor_x = vec![15.0, 54_321.25, 20.0, 0.0, 99_999.0, -0.5, 1e5, f64::NAN];
    request.cursor_x.push(f64::INFINITY);
    let expected = [
        vec![
            Some(y(15)),
            Some(between(54_321, 0.25)),
            Some(y(20)),
            Some(y(0)),
            Some(y(99_999)),
            None,
            None,
            None,
            None,
        ],
        // The later one of two samples at the same position counts.
        vec![
            Some(-0.5),
            None,
            Some(4.0),
            None,
            None,
            None,
            None,
            None,
            None,
        ],
    ];
    let views = [None, Some([0.0, 100.0]), Some([54_321.0, 54_322.0])];
    for (x_range, max_buckets) in views
        .into_iter()
        .flat_map(|v| [(v, 1), (v, 700), (v, 9000)])
    {
        request.x_range = x_range;
        request.max_buckets = max_buckets;
        let traces = store.overlay(&request).unwrap().traces;
        let values: Vec<_> = traces.into_iter().map(|t| t.cursor_values).collect();
        assert_eq!(values, expected, "{x_range:?}, {max_buckets}");
    }

    request.cursor_x = (0..40).map(f64::from).collect();
    let all = store.overlay(&request).unwrap();
    assert!(all.traces.iter().all(|t| t.cursor_values.len() == 16));
    assert_eq!(all.traces[0].cursor_values[15], Some(y(15)));
    request.cursor_x.clear();
    let none = store.overlay(&request).unwrap();
    assert!(none.traces.iter().all(|t| t.cursor_values.is_empty()));
}

#[test]
fn cursors_are_linear_on_logarithmic_axes_too() {
    let ws = TestWorkspace::new("overlay-cursors-log");
    ws.write("ac.raw", three_poles(100.0, 1e4, 8));
    let store = ws.store();
    let db = "ac1.db(v(out))";
    let mut request = request(&[("ac.raw", db)]);
    let (low, high) = (1e4, 10f64.powf(81.0 / 20.0));
    request.cursor_x = vec![low, (low + high) / 2.0, high];
    let values = store.overlay(&request).unwrap().traces.remove(0);
    let [Some(a), Some(middle), Some(b)] = values.cursor_values[..] else {
        panic!("{values:?}");
    };
    assert!((middle - (a + b) / 2.0).abs() < 1e-6, "{a} {middle} {b}");
}

#[test]
fn curves_that_do_not_go_together_are_refused() {
    let ws = TestWorkspace::new("overlay-invalid");
    ws.write("sim_tt_25c/ac.raw", three_poles(100.0, 1e4, 8));
    let store = ws.store();
    let ac = ("ac.raw", "ac1.db(v(out))");
    let config_error = |sources: &[(&str, &str)], text: &str| match store.overlay(&request(sources))
    {
        Err(CoreError::Config(message)) => assert!(message.contains(text), "{message}"),
        other => panic!("{sources:?}: {other:?}"),
    };
    config_error(&[], "no curves");
    let sweep = store.describe("nested.raw").unwrap().signals[0].id.clone();
    config_error(&[ac, ("nested.raw", &sweep)], "different axes");
    config_error(&[("counter.vcd", "tb.clk")], "digital");
    config_error(&[ac, ("../ac.raw", ac.1)], "../ac.raw");
    config_error(&[("/etc/ac.raw", ac.1)], "/etc/ac.raw");
    config_error(&vec![ac; 257], "at most 256");
    for missing in [("none.raw", ac.1), (ac.0, "ac1.db(v(nope))")] {
        let result = store.overlay(&request(&[missing]));
        assert!(matches!(result, Err(CoreError::NotFound(_))), "{missing:?}");
    }
    for range in [[1.0, 1.0], [f64::NAN, 2.0]] {
        let mut request = request(&[ac]);
        request.x_range = Some(range);
        assert!(matches!(store.overlay(&request), Err(CoreError::Config(_))));
    }
}

#[test]
fn margins_of_inverting_and_stable_responses() {
    let frequency: Vec<f64> = (0..=60).map(|i| 10f64.powf(f64::from(i) / 10.0)).collect();
    let gain = |f: &f64| 40.0 - 10.0 * (1.0 + (f / 100.0).powi(2)).log10();
    let gain: Vec<f64> = frequency.iter().map(gain).collect();
    for dc_phase in [0.0, 180.0, -180.0] {
        // The phase of one pole, once with a jump by a full turn.
        let phase = |f: &f64| {
            let phase = dc_phase - (f / 100.0).atan().to_degrees();
            if *f > 1e3 { phase + 360.0 } else { phase }
        };
        let phase: Vec<f64> = frequency.iter().map(phase).collect();
        let markers = bode_markers(&frequency, &gain, &phase);
        assert!((markers.phase_margin_deg.unwrap() - 90.6).abs() < 0.1);
        // It never turns far enough to become unstable.
        assert_eq!(
            (markers.gain_margin_db, markers.phase_crossover_hz),
            (None, None)
        );
    }
    let none = bode_markers(&[], &[], &[]);
    assert!(none.dc_gain_db.is_none() && none.ugbw_hz.is_none());
}
