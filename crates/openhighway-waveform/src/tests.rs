use super::*;
use openhighway_core::*;
use openhighway_workspace::work_dir;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// Written by Icarus Verilog 12 and ngspice 42: a counter, an RC filter (operating point and
/// transient analysis in one file, AC analysis as text), and a nested DC sweep.
const FIXTURES: [&str; 5] = [
    "counter.vcd",
    "counter.fst",
    "mixed.raw",
    "ac.raw",
    "nested.raw",
];

pub(crate) struct TestWorkspace(PathBuf);

impl TestWorkspace {
    pub(crate) fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("openhighway-wave-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/fixtures");
        for name in FIXTURES {
            std::fs::copy(fixtures.join(name), dir.join(name)).unwrap();
        }
        Self(dir)
    }

    pub(crate) fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    pub(crate) fn workspace(&self) -> openhighway_workspace::Workspace {
        openhighway_workspace::Workspace::open(&self.0).unwrap()
    }

    pub(crate) fn store(&self) -> WaveformStore {
        WaveformStore::new(self.0.clone())
    }
}

impl Drop for TestWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn query(
    store: &WaveformStore,
    id: &str,
    signal: &str,
    x_range: [f64; 2],
    max_buckets: u32,
) -> WaveformSeries {
    let request = WaveformQueryRequest {
        document_id: id.into(),
        signal_ids: vec![signal.into()],
        x_range,
        max_buckets,
        cursor_x: vec![],
    };
    let mut response = store.query(&request).unwrap();
    assert_eq!(response.series.len(), 1);
    response.series.remove(0)
}

/// Initial value and `(x, value, is_multi)`.
type Digital = (Option<String>, Vec<(f64, String, bool)>);

fn digital(series: WaveformSeries) -> Digital {
    match series {
        WaveformSeries::Digital {
            initial_value,
            transitions,
            ..
        } => {
            let transitions = transitions.into_iter();
            let transitions = transitions.map(|t| (t.x, t.value, t.is_multi));
            (initial_value, transitions.collect())
        }
        other => panic!("not digital: {other:?}"),
    }
}

fn analog(series: WaveformSeries) -> ([f64; 2], Vec<AnalogBucket>) {
    match series {
        WaveformSeries::Analog {
            y_bounds, buckets, ..
        } => (y_bounds, buckets),
        other => panic!("not analog: {other:?}"),
    }
}

fn signal<'a>(info: &'a WaveformInfo, id: &str) -> &'a WaveformSignalInfo {
    let found = info.signals.iter().find(|s| s.id == id);
    found.unwrap_or_else(|| panic!("no '{id}' in {:#?}", info.signals))
}

pub(crate) fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

#[test]
fn vcd_and_fst_of_a_simulation_are_the_same() {
    let ws = TestWorkspace::new("same");
    let store = ws.store();
    for (file, format) in [
        ("counter.vcd", WaveformFormat::Vcd),
        ("counter.fst", WaveformFormat::Fst),
    ] {
        let info = store.describe(file).unwrap();
        assert_eq!((info.document_id.as_str(), info.format), (file, format));
        assert_eq!((info.x_axis_label.as_str(), info.x_is_log), ("Time", false));
        // The simulator counts in picoseconds.
        assert_eq!((info.x_unit.as_str(), info.x_bounds), ("ns", [0.0, 222.0]));

        let count = signal(&info, "tb.dut.count");
        assert_eq!(count.scope, "tb.dut");
        assert_eq!((count.name.as_str(), count.bit_width), ("count", 8));
        assert_eq!(count.kind, SignalKind::Reg);
        assert_eq!(count.domain, WaveformDomain::Digital);
        assert_eq!(signal(&info, "tb.dut.valid").kind, SignalKind::Wire);
        assert_eq!(signal(&info, "tb.level").domain, WaveformDomain::Analog);

        let (initial, changes) = digital(query(&store, file, "tb.dut.count", [0.0, 50.0], 1000));
        let expected = [
            (0.0, "xxxxxxxx"),
            (12.0, "00000000"),
            (25.0, "00000001"),
            (35.0, "00000010"),
            (45.0, "00000011"),
        ];
        let expected = expected.map(|(x, value)| (x, value.to_string(), false));
        assert_eq!(initial, None, "{file}");
        assert_eq!(changes, expected, "{file}");

        // The value before the visible range, and a change right at its start.
        let (initial, changes) = digital(query(&store, file, "tb.dut.count", [35.0, 44.0], 64));
        assert_eq!(initial.as_deref(), Some("00000001"));
        assert_eq!(changes, [(35.0, "00000010".into(), false)]);
        let (initial, changes) = digital(query(&store, file, "tb.dut.count", [36.0, 44.0], 64));
        assert_eq!((initial.as_deref(), changes.len()), (Some("00000010"), 0));
    }
}

#[test]
fn real_signals_keep_their_value_between_changes() {
    let ws = TestWorkspace::new("real");
    let store = ws.store();
    let (bounds, buckets) = analog(query(&store, "counter.vcd", "tb.level", [6.0, 24.0], 1000));
    // 0.75 until 15 ns, then 1.0.
    assert_eq!(bounds, [0.75, 1.0]);
    let points: Vec<_> = buckets.iter().map(|b| (b.x, b.first, b.last)).collect();
    assert_eq!(
        points,
        [(6.0, 0.75, 0.75), (15.0, 0.75, 1.0), (24.0, 1.0, 1.0)]
    );
}

#[test]
fn busy_digital_signals_are_merged_within_the_limit() {
    let ws = TestWorkspace::new("busy");
    // A clock for the first half, then a single pulse that is much shorter than a pixel.
    let mut vcd = String::from(
        "$timescale 1ps $end $scope module t $end $var wire 1 ! c $end $upscope $end $enddefinitions $end\n",
    );
    for i in 0..100_000 {
        vcd += &format!("#{}\n{}!\n", i * 5, i % 2);
    }
    vcd += "#800000\n0!\n#800001\n1!\n#1000000\n";
    ws.write("busy.vcd", &vcd);
    let store = ws.store();
    let info = store.describe("busy.vcd").unwrap();
    assert_eq!((info.x_unit.as_str(), info.x_bounds), ("ns", [0.0, 1000.0]));

    for buckets in [64, 100, 1000, 4096] {
        let (_, changes) = digital(query(&store, "busy.vcd", "t.c", info.x_bounds, buckets));
        assert!(changes.len() <= buckets as usize, "{}", changes.len());
        assert!(changes.windows(2).all(|w| w[0].0 < w[1].0));
        let busy: Vec<_> = changes.iter().filter(|c| c.2).collect();
        assert!(busy.len() >= buckets as usize / 2);
        // The clock has stopped, and that is where the busy stretch ends.
        let stopped = changes.iter().find(|c| !c.2).unwrap();
        let pixel = 1000.0 / f64::from(buckets);
        assert!((500.0..=500.0 + pixel).contains(&stopped.0), "{stopped:?}");
        assert_eq!(stopped.1, "1");
        // The pulse is visible, however short.
        assert_eq!(busy.last().unwrap().0, 800.0);
        let last = changes.last().unwrap();
        assert!(!last.2 && last.1 == "1" && last.0 <= 800.0 + pixel + 1e-9);
    }
    // Zoomed in, every change is there.
    let (initial, changes) = digital(query(&store, "busy.vcd", "t.c", [100.0, 100.02], 64));
    assert_eq!(initial.as_deref(), Some("1"));
    let expected = [
        (100.0, "0"),
        (100.005, "1"),
        (100.01, "0"),
        (100.015, "1"),
        (100.02, "0"),
    ];
    assert_eq!(changes, expected.map(|(x, v)| (x, v.to_string(), false)));
}

#[test]
fn limits_of_buckets_are_enforced() {
    let ws = TestWorkspace::new("limits");
    let store = ws.store();
    let count = |max_buckets| {
        let range = [0.0, 4000.0];
        let (_, buckets) = analog(query(
            &store,
            DEMO_WAVEFORM_ID,
            "tran1.v(in)",
            range,
            max_buckets,
        ));
        buckets.len()
    };
    assert_eq!(count(1), 64);
    assert_eq!(count(500), 500);
    assert_eq!(count(1_000_000), 4096);
}

#[test]
fn analog_envelopes_lose_no_extreme() {
    let ws = TestWorkspace::new("envelope");
    let store = ws.store();
    // Pseudo-random samples with a spike of a single one.
    let mut state = 1u32;
    let mut samples: Vec<f64> = (0..200_000)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            f64::from(state >> 8) / f64::from(1 << 24)
        })
        .collect();
    samples[123_456] = 50.0;
    let rows = samples.iter().enumerate();
    let rows: Vec<String> = rows.map(|(i, y)| format!("{i},{y}")).collect();
    ws.write("noise.csv", format!("time,v(x)\n{}\n", rows.join("\n")));

    for (range, max_buckets) in [
        ([0.0, 199_999.0], 777),
        ([100.0, 150_000.0], 64),
        ([123_000.0, 124_000.0], 300),
    ] {
        let (bounds, buckets) = analog(query(&store, "noise.csv", "v(x)", range, max_buckets));
        assert!(buckets.len() <= max_buckets as usize);
        let mut next = range[0] as usize;
        for (i, b) in buckets.iter().enumerate() {
            let start = b.x as usize;
            let end = buckets
                .get(i + 1)
                .map_or(range[1] as usize + 1, |n| n.x as usize);
            assert_eq!(start, next);
            next = end;
            let part = &samples[start..end];
            assert_eq!(b.min, part.iter().copied().fold(f64::MAX, f64::min));
            assert_eq!(b.max, part.iter().copied().fold(f64::MIN, f64::max));
            assert_eq!((b.first, b.last), (part[0], part[part.len() - 1]));
        }
        assert_eq!(next, range[1] as usize + 1);
        assert_eq!(bounds[1], 50.0);
    }
    // Between two samples, a line is left.
    let (bounds, buckets) = analog(query(
        &store,
        "noise.csv",
        "v(x)",
        [123_455.25, 123_455.75],
        64,
    ));
    let xs: Vec<f64> = buckets.iter().map(|b| b.x).collect();
    assert_eq!(xs, [123_455.25, 123_455.75]);
    assert!(12.0 < bounds[0] && bounds[1] < 38.0);
}

#[test]
fn transient_analysis_and_operating_point_share_a_document() {
    let ws = TestWorkspace::new("mixed");
    let store = ws.store();
    let info = store.describe("mixed.raw").unwrap();
    assert_eq!(info.format, WaveformFormat::SpiceRaw);
    assert_eq!(
        (info.x_axis_label.as_str(), info.x_unit.as_str()),
        ("Time", "ns")
    );
    assert!(close(info.x_bounds[0], 0.0) && close(info.x_bounds[1], 20.0));
    let ids: Vec<&str> = info.signals.iter().map(|s| s.id.as_str()).collect();
    let expected = [
        "tran1.v(in)",
        "tran1.v(out)",
        "tran1.i(v1)",
        "op1.v(in)",
        "op1.v(out)",
        "op1.i(v1)",
    ];
    assert_eq!(ids, expected);
    let out = signal(&info, "tran1.v(out)");
    assert_eq!((out.scope.as_str(), out.name.as_str()), ("tran1", "v(out)"));
    assert_eq!(
        (out.kind, out.unit.as_deref()),
        (SignalKind::Voltage, Some("V"))
    );
    assert_eq!(signal(&info, "tran1.i(v1)").kind, SignalKind::Current);

    let (bounds, _) = analog(query(
        &store,
        "mixed.raw",
        "tran1.v(in)",
        info.x_bounds,
        500,
    ));
    assert!(close(bounds[0], 0.0) && close(bounds[1], 1.8), "{bounds:?}");
    // Between 6.1 ns and 11 ns, the capacitor discharges with a time constant of 1 ns.
    let at = |x: f64| {
        let (_, b) = analog(query(
            &store,
            "mixed.raw",
            "tran1.v(out)",
            [x, x + 1e-3],
            64,
        ));
        b[0].first
    };
    let ratio = at(9.0) / at(8.0);
    assert!((ratio - (-1f64).exp()).abs() < 0.03, "{ratio}");
    let (_, constant) = analog(query(&store, "mixed.raw", "op1.v(in)", [5.0, 6.0], 64));
    assert!(constant.len() == 2 && constant.iter().all(|b| close(b.min, 1.0)));
}

#[test]
fn ac_analysis_has_magnitude_decibels_and_phase() {
    let ws = TestWorkspace::new("ac");
    let store = ws.store();
    let info = store.describe("ac.raw").unwrap();
    assert_eq!(
        (info.x_axis_label.as_str(), info.x_unit.as_str()),
        ("Frequency", "Hz")
    );
    assert!(info.x_is_log);
    assert!(close(info.x_bounds[0], 1e6) && close(info.x_bounds[1], 1e10));
    let units: Vec<_> = info
        .signals
        .iter()
        .map(|s| (s.id.as_str(), s.unit.as_deref().unwrap()))
        .collect();
    let expected = [
        ("ac1.v(out)", "V"),
        ("ac1.db(v(out))", "dB"),
        ("ac1.phase(v(out))", "deg"),
    ];
    assert_eq!(units, expected);
    let last = |id: &str| {
        let (_, buckets) = analog(query(&store, "ac.raw", id, info.x_bounds, 256));
        // Five samples in each of four decades, far apart enough for a pixel of their own.
        assert_eq!(buckets.len(), 21);
        buckets[20].last
    };
    // First-order low-pass filter with a corner at 159 MHz.
    let gain = 1.0 / (1e10 * 2.0 * std::f64::consts::PI * 1e-9);
    assert!((last("ac1.v(out)") / gain - 1.0).abs() < 1e-3);
    assert!((last("ac1.db(v(out))") - 20.0 * gain.log10()).abs() < 0.01);
    assert!((last("ac1.phase(v(out))") + 89.09).abs() < 0.01);
}

#[test]
fn nested_sweeps_become_one_curve_each() {
    let ws = TestWorkspace::new("nested");
    let store = ws.store();
    let info = store.describe("nested.raw").unwrap();
    assert_eq!(
        (info.x_axis_label.as_str(), info.x_unit.as_str()),
        ("v(v-sweep)", "V")
    );
    assert_eq!(info.x_bounds, [0.0, 1.0]);
    for (id, start) in [
        ("dc1.v(c) (v(b)=0V)", 0.0),
        ("dc1.v(c) (v(b)=1V)", 0.5),
        ("dc1.v(c) (v(b)=2V)", 1.0),
    ] {
        signal(&info, id);
        let (_, buckets) = analog(query(&store, "nested.raw", id, info.x_bounds, 64));
        let values: Vec<f64> = buckets.iter().map(|b| b.first).collect();
        assert_eq!(values.len(), 3);
        assert!(
            close(values[0], start) && close(values[2], start + 0.5),
            "{values:?}"
        );
    }
}

/// As ngspice writes them: a supply that is stepped, a bias current that is stepped, and the temperature, which no
/// variable shows.
#[test]
fn curves_of_nested_sweeps_are_called_after_the_stepped_source() {
    let raw = |variables: &[(&str, &str)], values: &dyn Fn(f64, f64) -> Vec<f64>| {
        let mut text = format!(
            "Title: * two sources\nDate: today\nPlotname: DC transfer characteristic\nFlags: real\n\
             No. Variables: {}\nNo. Points: 9\nVariables:\n\t0\tv(v-sweep)\tvoltage\n",
            variables.len() + 1
        );
        for (i, (name, quantity)) in variables.iter().enumerate() {
            text += &format!("\t{}\t{name}\t{quantity}\n", i + 1);
        }
        text += "Values:\n";
        for i in 0..9 {
            let (run, x) = (f64::from(i / 3), f64::from(i % 3) * 0.9);
            text += &format!("{i}\t{x:.15e}\n");
            for value in values(run, x) {
                text += &format!("\t{value:.15e}\n");
            }
        }
        text
    };
    let ws = TestWorkspace::new("stepped");
    let inverter = [
        ("v(half)", "voltage"),
        ("v(in)", "voltage"),
        ("v(out)", "voltage"),
        ("v(vdd)", "voltage"),
        ("i(vdd)", "current"),
        ("i(vin)", "current"),
    ];
    let supply = |run: f64, x: f64| {
        let vdd = 1.6 + 0.2 * run;
        vec![
            vdd / 2.0,
            x,
            (vdd - x).max(0.0),
            vdd,
            -vdd / 2e4 - x * 1e-6,
            0.0,
        ]
    };
    ws.write("supply.raw", raw(&inverter, &supply));
    let mirror = [
        ("v(d)", "voltage"),
        ("v(g)", "voltage"),
        ("i(@ib[dc])", "current"),
        ("i(vd)", "current"),
    ];
    let bias = |run: f64, x: f64| {
        let current = 1e-5 * (run + 1.0);
        vec![
            x,
            0.5 + (current / 2e-4).sqrt(),
            current,
            -current * (1.0 + 0.1 * x),
        ]
    };
    ws.write("bias.raw", raw(&mirror, &bias));
    let hot = |run: f64, x: f64| vec![x, 1.8, (1.8 - x) * (1.0 - 0.1 * run)];
    let temperature = [
        ("v(in)", "voltage"),
        ("v(vdd)", "voltage"),
        ("v(out)", "voltage"),
    ];
    ws.write("temperature.raw", raw(&temperature, &hot));

    let store = ws.store();
    for (file, curve, labels) in [
        (
            "supply.raw",
            "v(out)",
            ["(v(vdd)=1.6V)", "(v(vdd)=1.8V)", "(v(vdd)=2V)"],
        ),
        (
            "bias.raw",
            "i(vd)",
            [
                "(i(@ib[dc])=10uA)",
                "(i(@ib[dc])=20uA)",
                "(i(@ib[dc])=30uA)",
            ],
        ),
        ("temperature.raw", "v(out)", ["[1]", "[2]", "[3]"]),
    ] {
        let info = store.describe(file).unwrap();
        let prefix = format!("{curve} ");
        let names = info.signals.iter().map(|s| s.name.as_str());
        let found: Vec<_> = names
            .filter_map(|name| name.strip_prefix(&prefix))
            .collect();
        assert_eq!(found, labels, "{file}");
        let ids: std::collections::BTreeSet<_> = info.signals.iter().map(|s| &s.id).collect();
        assert_eq!(ids.len(), info.signals.len());
        for label in labels {
            // The id finds the curve again.
            let id = format!("dc1.{curve} {label}");
            signal(&info, &id);
            let (_, buckets) = analog(query(&store, file, &id, info.x_bounds, 64));
            assert_eq!(buckets.len(), 3, "{id}");
        }
    }
}

/// Curves of `v(out)` in a sweep of the voltage `v1` from 0 V to 1.8 V in steps of 0.9 V, which is repeated for each step
/// of another source. No variable shows that one, but `v(node)` changes as well.
fn stepped_raw(title: &str, runs: usize) -> String {
    let mut text = format!(
        "Title: {title}\nDate: today\nPlotname: DC transfer characteristic\nFlags: real\n\
         No. Variables: 3\nNo. Points: {}\nVariables:\n\t0\tv(v-sweep)\tvoltage\n\
         \t1\tv(out)\tvoltage\n\t2\tv(node)\tvoltage\nValues:\n",
        runs * 3
    );
    for i in 0..runs * 3 {
        let (run, x) = ((i / 3) as f64, (i % 3) as f64 * 0.9);
        text += &format!(
            "{i}\t{x:.15e}\n\t{:.15e}\n\t{:.15e}\n",
            x * 0.9 - run,
            0.7 - 0.1 * run
        );
    }
    text
}

/// What the names of the curves of `v(out)` end with.
fn curves(ws: &TestWorkspace, file: &str) -> Vec<String> {
    let info = ws.store().describe(file).unwrap();
    let names = info.signals.iter().map(|s| s.name.as_str());
    let labels = names.filter_map(|name| name.strip_prefix("v(out) "));
    labels.map(String::from).collect()
}

const GUESSED: [&str; 3] = ["(v(node)=0.7V)", "(v(node)=0.6V)", "(v(node)=0.5V)"];
const HOT: [&str; 3] = ["(temp=-40C)", "(temp=40C)", "(temp=120C)"];
const BIASED: [&str; 3] = ["(i(ibias)=10uA)", "(i(ibias)=20uA)", "(i(ibias)=30uA)"];

#[test]
fn curves_of_nested_sweeps_are_called_after_the_directive() {
    let ws = TestWorkspace::new("directive");
    let raw = stepped_raw("* an amplifier", 3);
    ws.write("sim/out.raw", &raw);
    assert_eq!(curves(&ws, "sim/out.raw"), GUESSED);

    // Whatever the netlist is called.
    let deck = |sweep: &str| format!("* an amplifier\n.include amp.spice\n{sweep}\n.end\n");
    ws.write("sim/tb.cir", deck(".dc V1 0 1.8 0.9 temp -40 120 80"));
    assert_eq!(curves(&ws, "sim/out.raw"), HOT);
    ws.write("sim/tb.cir", deck(".DC V1 0 1.8 0.9\n+ Ibias 10u 30u 10u"));
    assert_eq!(curves(&ws, "sim/out.raw"), BIASED);
    ws.write("sim/tb.cir", deck(".dc v1 0 1.8 900m v2 1.6 2.0 0.2"));
    let supplies = ["(v(v2)=1.6V)", "(v(v2)=1.8V)", "(v(v2)=2V)"];
    assert_eq!(curves(&ws, "sim/out.raw"), supplies);
    let id = "dc1.v(out) (v(v2)=1.8V)";
    let (_, buckets) = analog(query(&ws.store(), "sim/out.raw", id, [0.0, 1.8], 64));
    assert!(close(buckets[0].first, -1.0));

    // Not one that cannot have made these curves.
    for sweep in [
        ".dc V1 0 1.8 0.9",
        ".dc V1 0 1.8 0.9 temp -40 120 40",
        ".dc V1 0.5 1.8 0.9 temp -40 120 80",
        ".dc V1 0 3.3 0.9 temp -40 120 80",
        ".dc I1 0 1.8 0.9 temp -40 120 80",
        ".dc temp -40 120 80 V1 0 1.8 0.9",
        "* .dc V1 0 1.8 0.9 temp -40 120 80",
    ] {
        ws.write("sim/tb.cir", deck(sweep));
        assert_eq!(curves(&ws, "sim/out.raw"), GUESSED, "{sweep}");
    }

    // A log has it as well, if it lists the netlist.
    ws.write("sim/tb.cir", deck(""));
    ws.write(
        "sim/ngspice.log",
        "Circuit: * an amplifier\n\n 3 : .dc v1 0 1.8 0.9 temp -40 120 80\n",
    );
    assert_eq!(curves(&ws, "sim/out.raw"), HOT);
}

#[test]
fn the_directive_of_the_right_netlist_counts() {
    let ws = TestWorkspace::new("netlists");
    let hot = ".dc v1 0 1.8 0.9 temp -40 120 80";
    let biased = ".dc v1 0 1.8 0.9 ibias 10u 30u 10u";
    ws.write("out.raw", stepped_raw("an amplifier", 3));
    ws.write("a.spice", format!("a filter\n{hot}\n.end\n"));
    assert_eq!(curves(&ws, "out.raw"), HOT);
    // There are two now, and nothing tells which one it was.
    ws.write("b.spice", format!("an oscillator\n{biased}\n.end\n"));
    assert_eq!(curves(&ws, "out.raw"), GUESSED);
    // The title of the raw file is that of its netlist.
    ws.write("b.spice", format!("an amplifier\n{biased}\n.end\n"));
    assert_eq!(curves(&ws, "out.raw"), BIASED);
    // The others do not count either if that one has changed since.
    ws.write(
        "b.spice",
        "an amplifier\n.dc v1 0 1.8 0.9 ibias 10u 40u 10u\n.end\n",
    );
    assert_eq!(curves(&ws, "out.raw"), GUESSED);
    std::fs::remove_file(ws.0.join("b.spice")).unwrap();
    ws.write("out.spice", format!("another title\n{biased}\n.end\n"));
    assert_eq!(curves(&ws, "out.raw"), BIASED);
}

/// Our backend for circuits runs all analyses in the netlist that every corner includes.
#[test]
fn each_raw_file_of_a_netlist_has_its_own_directive() {
    let ws = TestWorkspace::new("analyses");
    let work = work_dir("p");
    let testbench = "* Generated by OpenHIGHWAY: the design and its testbench\n.include \"../../amp.spice\"\n\
        .control\ndc V1 0 1.8 0.9 temp -40 120 80\nset filetype=binary\nwrite dc.raw\n\
        dc V1 0 1.8 0.9 Ibias 10u 30u 10u\nwrite dc_2.raw\nquit 0\n.endc\n";
    ws.write(&format!("{work}/testbench.spice"), testbench);
    let title = "* Generated by OpenHIGHWAY for corner tt_25c";
    let deck = format!("{title}\n.include \"../testbench.spice\"\n.temp 25\n.end\n");
    ws.write(&format!("{work}/sim_tt_25c/deck.spice"), deck);
    // The last one is of an earlier run.
    for (name, labels) in [("dc", HOT), ("dc_2", BIASED), ("dc_3", GUESSED)] {
        let path = format!("{work}/sim_tt_25c/{name}.raw");
        ws.write(&path, stepped_raw(title, 3));
        assert_eq!(curves(&ws, &path), labels, "{name}");
    }
}

#[test]
fn co_simulations_have_digital_signals() {
    // Two bits that change at 1 ns and 3 ns, with edges of 0.2 ns, and the circuit that they drive.
    let samples = [
        (0.0, 0.0, 0.0),
        (1.0, 0.0, 0.0),
        (1.1, 0.5, 0.5),
        (1.2, 1.0, 1.0),
        (3.0, 1.0, 1.0),
        (3.1, 1.0, 0.5),
        (3.2, 1.0, 0.0),
        (5.0, 1.0, 0.0),
    ];
    let raw = |title: &str| {
        let mut text = format!(
            "Title: {title}\nDate: today\nPlotname: Transient Analysis\nFlags: real\n\
             No. Variables: 5\nNo. Points: {}\nVariables:\n\t0\ttime\ttime\n\t1\tdig_code\tnotype\n\
             \t2\tv(dac)\tvoltage\n\t3\tv(dig_code_0)\tvoltage\n\t4\tv(dig_code_1)\tvoltage\nValues:\n",
            samples.len()
        );
        for (i, (time, low, high)) in samples.iter().enumerate() {
            let (time, code, dac) = (time * 1e-9, low + 2.0 * high, 0.9 * high);
            text += &format!("{i}\t{time:e}\n\t{code}\n\t{dac}\n\t{low}\n\t{high}\n");
        }
        text
    };
    let ws = TestWorkspace::new("cosim");
    ws.write(
        "cosim.raw",
        raw("* Mixed-signal co-simulation of 'sar' and tb.spice"),
    );
    ws.write("other.raw", raw("* an amplifier"));
    let store = ws.store();
    let info = store.describe("cosim.raw").unwrap();
    let kinds: Vec<_> = info
        .signals
        .iter()
        .map(|s| (s.name.as_str(), s.domain, s.kind, s.bit_width))
        .collect();
    use {SignalKind::*, WaveformDomain::*};
    let expected = [
        ("dig_code", Digital, Wire, 2),
        ("v(dac)", Analog, Voltage, 1),
        ("v(dig_code_0)", Digital, Wire, 1),
        ("v(dig_code_1)", Digital, Wire, 1),
    ];
    assert_eq!(kinds, expected);
    let (initial, transitions) = digital(query(
        &store,
        "cosim.raw",
        "tran1.dig_code",
        info.x_bounds,
        512,
    ));
    assert_eq!(initial, None);
    let ns = info.x_bounds[1] / 5.0;
    let expected = [(0.0, "00", false), (1.0, "11", false), (3.0, "01", false)];
    assert_eq!(transitions.len(), expected.len());
    for ((x, value, multi), expected) in transitions.iter().zip(expected) {
        assert_eq!((x / ns).round(), expected.0);
        assert_eq!((value.as_str(), *multi), (expected.1, expected.2));
    }
    let edge = |signal_id: &str, from: f64, direction| {
        let request = WaveformEdgeRequest {
            document_id: "cosim.raw".into(),
            signal_id: signal_id.into(),
            from_x: from * ns,
            direction,
        };
        let edge = store.find_edge(&request).unwrap();
        (edge.x.map(|x| (x / ns).round()), edge.value)
    };
    let next = edge("tran1.dig_code", 1.5, EdgeDirection::Next);
    assert_eq!(next, (Some(3.0), Some("01".into())));
    let previous = edge("tran1.v(dig_code_0)", 4.0, EdgeDirection::Prev);
    assert_eq!(previous, (Some(1.0), Some("1".into())));
    let last = edge("tran1.v(dig_code_0)", 1.5, EdgeDirection::Next);
    assert_eq!(last, (None, None));

    // The same names in a circuit without RTL mean nothing.
    let info = store.describe("other.raw").unwrap();
    assert!(info.signals.iter().all(|s| s.domain == Analog));
}

#[test]
fn unfinished_raw_files_show_what_is_there() {
    let ws = TestWorkspace::new("unfinished");
    let complete = std::fs::read(ws.0.join("mixed.raw")).unwrap();
    ws.write("cut.raw", &complete[..complete.len() - 100]);
    // While ngspice is running, the header says that there are no points.
    let nested = std::fs::read(ws.0.join("nested.raw")).unwrap();
    let position = nested.windows(10).position(|w| w == b"No. Points").unwrap();
    let mut running = nested.clone();
    running[position + 12] = b'0';
    ws.write("running.raw", &running[..running.len() - 5]);
    let ac = std::fs::read(ws.0.join("ac.raw")).unwrap();
    ws.write("cut_ac.raw", &ac[..ac.len() / 2]);

    let store = ws.store();
    let end = store.describe("cut.raw").unwrap().x_bounds[1];
    assert!(15.0 < end && end < 20.0, "{end}");
    assert_eq!(store.describe("running.raw").unwrap().signals.len(), 15);
    assert!(store.describe("cut_ac.raw").unwrap().x_is_log);

    ws.write("text.raw", "just some text\n");
    ws.write("photo.raw", [0xffu8, 0xd8, 0, 1, 2, 3, b'\n', 9]);
    ws.write("huge.raw", "Title: x\nPlotname: y\nFlags: real\nNo. Variables: 2\nNo. Points: 99999999999\nVariables:\n 0 time time\n 1 v v\nValues:\n0 1\n 2\n");
    for file in ["text.raw", "photo.raw"] {
        assert!(
            matches!(store.describe(file), Err(CoreError::Config(_))),
            "{file}"
        );
    }
    assert_eq!(store.describe("huge.raw").unwrap().signals.len(), 2);
}

#[test]
fn csv_files_of_different_origin_are_understood() {
    let ws = TestWorkspace::new("csv");
    ws.write("a.csv", "\u{feff}# exported\r\nTime (us),\"Vout [mV]\",v(a,b),i(C)\r\n0,1,2,3\r\n1,4,,6\r\n2,7,8,9\r\n");
    // `wrdata` of ngspice: no names, separated by spaces.
    ws.write(
        "b.csv",
        " 1.0e+03  5.0e-01 \n 1.0e+04  2.5e-01 \n 1.0e+05  1.0e-01 \n",
    );
    ws.write("c.csv", "freq;gain (dB)\n1;0\n10;-3\n100;-20\n1000;-40\n");
    let store = ws.store();

    let info = store.describe("a.csv").unwrap();
    assert_eq!((info.x_unit.as_str(), info.x_bounds), ("us", [0.0, 2.0]));
    let signals: Vec<_> = info
        .signals
        .iter()
        .map(|s| (s.id.as_str(), s.unit.as_deref(), s.kind))
        .collect();
    let expected = [
        ("Vout", Some("mV"), SignalKind::Voltage),
        ("v(a,b)", Some("V"), SignalKind::Voltage),
        ("i(C)", Some("A"), SignalKind::Current),
    ];
    assert_eq!(signals, expected);
    // A missing value is a gap, which the line crosses.
    let (_, buckets) = analog(query(&store, "a.csv", "v(a,b)", [0.0, 2.0], 64));
    assert_eq!(buckets.iter().map(|b| b.x).collect::<Vec<_>>(), [0.0, 2.0]);

    let info = store.describe("b.csv").unwrap();
    assert_eq!(
        (info.x_unit.as_str(), info.signals[0].id.as_str()),
        ("s", "column 2")
    );
    let info = store.describe("c.csv").unwrap();
    assert!(info.x_is_log);
    assert_eq!(info.signals[0].unit.as_deref(), Some("dB"));
    ws.write("d.csv", "name,value\nfoo,1\n");
    assert!(matches!(store.describe("d.csv"), Err(CoreError::Config(_))));
}

#[test]
fn demo_has_the_signals_of_the_contract() {
    // Available without a workspace.
    let store = WaveformStore::new("/does/not/exist".into());
    let info = store.describe(DEMO_WAVEFORM_ID).unwrap();
    assert_eq!((info.x_unit.as_str(), info.x_bounds), ("ns", [0.0, 4000.0]));
    let signals: Vec<_> = info
        .signals
        .iter()
        .map(|s| (s.id.as_str(), s.bit_width, s.domain, s.unit.as_deref()))
        .collect();
    use WaveformDomain::*;
    let expected = [
        ("tb.clk", 1, Digital, None),
        ("tb.rst_n", 1, Digital, None),
        ("tb.dut.count", 8, Digital, None),
        ("tb.dut.valid", 1, Digital, None),
        ("tran1.v(in)", 1, Analog, Some("V")),
        ("tran1.v(out)", 1, Analog, Some("V")),
    ];
    assert_eq!(signals, expected);

    let request = WaveformQueryRequest {
        document_id: DEMO_WAVEFORM_ID.into(),
        signal_ids: signals.iter().map(|s| s.0.to_string()).collect(),
        x_range: info.x_bounds,
        max_buckets: 800,
        cursor_x: vec![],
    };
    let response = store.query(&request).unwrap();
    assert_eq!(response.series.len(), 6);
    // Everything can be sent as JSON and read again.
    let json = serde_json::to_string(&response).unwrap();
    assert!(json.len() < 800 * 6 * 200);
    serde_json::from_str::<WaveformQueryResponse>(&json).unwrap();
    let (_, count) = digital(query(
        &store,
        DEMO_WAVEFORM_ID,
        "tb.dut.count",
        [100.0, 130.0],
        100,
    ));
    assert_eq!(count[0], (105.0, "00000111".into(), false));
}

#[test]
fn files_are_reloaded_when_they_change() {
    let ws = TestWorkspace::new("reload");
    let store = ws.store();
    ws.write("a.csv", "time,y\n0,0\n1,1\n");
    assert_eq!(store.describe("a.csv").unwrap().x_bounds, [0.0, 1.0]);
    ws.write("a.csv", "time,y\n0,0\n2,1\n");
    // Same size, so only the time tells.
    let file = std::fs::File::options()
        .write(true)
        .open(ws.0.join("a.csv"));
    let later = SystemTime::now() + Duration::from_secs(5);
    file.unwrap().set_modified(later).unwrap();
    assert_eq!(store.describe("a.csv").unwrap().x_bounds, [0.0, 2.0]);
}

#[test]
fn invalid_requests_are_told_apart() {
    let ws = TestWorkspace::new("invalid");
    let store = ws.store();
    for id in ["../counter.vcd", "/etc/passwd.vcd", "counter.txt", ""] {
        assert!(
            matches!(store.describe(id), Err(CoreError::Config(_))),
            "{id}"
        );
    }
    assert!(matches!(
        store.describe("no.vcd"),
        Err(CoreError::NotFound(_))
    ));
    let mut request = WaveformQueryRequest {
        document_id: "counter.vcd".into(),
        signal_ids: vec!["tb.nope".into()],
        x_range: [0.0, 1.0],
        max_buckets: 100,
        cursor_x: vec![],
    };
    assert!(matches!(store.query(&request), Err(CoreError::NotFound(_))));
    for range in [[1.0, 1.0], [2.0, 1.0], [f64::NAN, 1.0]] {
        request.x_range = range;
        assert!(matches!(store.query(&request), Err(CoreError::Config(_))));
    }

    // Damaged files are an error, not a crash.
    for name in ["counter.vcd", "counter.fst"] {
        let bytes = std::fs::read(ws.0.join(name)).unwrap();
        for cut in [1, 20, bytes.len() / 3, bytes.len() * 2 / 3] {
            ws.write(&format!("cut-{cut}-{name}"), &bytes[..cut]);
            let id = format!("cut-{cut}-{name}");
            if let Ok(info) = store.describe(&id) {
                for signal in &info.signals {
                    let _ = store.query(&WaveformQueryRequest {
                        document_id: id.clone(),
                        signal_ids: vec![signal.id.clone()],
                        x_range: [0.0, 100.0],
                        max_buckets: 100,
                        cursor_x: vec![],
                    });
                }
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn links_out_of_the_workspace_are_refused() {
    let ws = TestWorkspace::new("links");
    let outside = TestWorkspace::new("links-outside");
    std::os::unix::fs::symlink(outside.0.join("ac.raw"), ws.0.join("link.raw")).unwrap();
    match ws.store().describe("link.raw") {
        Err(CoreError::Io(e)) => assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied),
        other => panic!("{other:?}"),
    }
}

fn write_project(ws: &TestWorkspace, path: &str, id: &str) {
    let project = serde_json::json!({
        "id": id, "name": id, "domain": "digital", "pdk": "sky130hd", "backend_id": "orfs",
        "top_module": "top", "source_files": [], "target": { "kind": "local" }, "config": {},
        "macros": [], "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
    });
    ws.write(path, project.to_string());
}

/// All testbenches write `dump.vcd`.
#[test]
fn waveforms_of_other_projects_are_left_out() {
    let ws = TestWorkspace::new("projects");
    for dir in [
        "a".into(),
        "a/sub".into(),
        "b".into(),
        "outputs/a".into(),
        "outputs/run-1".into(),
        "outputs/run-2".into(),
        format!("{}/sim", work_dir("a")),
        format!("{}/sim", work_dir("b")),
    ] {
        ws.write(&format!("{dir}/dump.vcd"), "$end");
    }
    let paths = |id: &str| {
        let mut found = ws.store().list(id).unwrap();
        found.sort_by(|a, b| a.path.cmp(&b.path));
        found.into_iter().map(|w| w.path).collect::<Vec<_>>()
    };
    let own = ".openhighway-work/a/sim/dump.vcd";
    // Nobody knows whose the others are.
    assert_eq!(paths("a"), [own, "outputs/a/dump.vcd"]);
    write_project(&ws, "a/a.json", "a");
    let of_a = [own, "a/dump.vcd", "a/sub/dump.vcd", "outputs/a/dump.vcd"];
    assert_eq!(paths("a"), of_a);
    let of_b = ".openhighway-work/b/sim/dump.vcd";
    assert_eq!(paths("b"), [of_b]);
    write_project(&ws, "b/b.json", "b");
    assert_eq!(paths("b"), [of_b, "b/dump.vcd"]);
    write_project(&ws, "a/sub/c.json", "c");
    assert_eq!(paths("a"), [own, "a/dump.vcd", "outputs/a/dump.vcd"]);
    write_project(&ws, "a/d.json", "d");
    assert_eq!(paths("a"), [own, "outputs/a/dump.vcd"]);
}

#[test]
fn discovers_waveforms_of_the_project_and_the_workspace() {
    let ws = TestWorkspace::new("discover");
    write_project(&ws, "p1.json", "p1");
    let work = work_dir("p1");
    ws.write(
        &format!("{work}/sim_tt/tran.raw"),
        std::fs::read(ws.0.join("mixed.raw")).unwrap(),
    );
    ws.write(&format!("{}/other.vcd", work_dir("p2")), "$end");
    ws.write("node_modules/x.vcd", "$end");
    ws.write("sub/samples.csv", "time,y\n0,1\n1,1\n");
    ws.write("sub/pins.csv", "pin,x,y\nA,1,2\n");
    ws.write("sub/sizes.csv", "7,1\n3,1\n5,2\n");
    ws.write("sub/photo.raw", [0u8, 1, 2]);
    ws.write("sub/empty.vcd", "");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&ws.0, ws.0.join("sub/loop")).unwrap();
    let latest = std::fs::File::options()
        .write(true)
        .open(ws.0.join("sub/samples.csv"));
    let later = SystemTime::now() + Duration::from_secs(5);
    latest.unwrap().set_modified(later).unwrap();
    // However many trials there are, they never displace the others.
    let trial = format!("{work}/mc_1/trial_1/tran.raw");
    ws.write(&trial, std::fs::read(ws.0.join("mixed.raw")).unwrap());
    let last = std::fs::File::options().write(true).open(ws.0.join(&trial));
    last.unwrap()
        .set_modified(later + Duration::from_secs(5))
        .unwrap();

    let mut found = ws.store().list("p1").unwrap();
    assert_eq!(found.pop().unwrap().path, trial);
    assert_eq!(found[0].path, "sub/samples.csv");
    assert_eq!(
        (found[0].format, found[0].size_bytes),
        (WaveformFormat::Csv, 15)
    );
    let mut paths: Vec<&str> = found.iter().map(|f| f.path.as_str()).collect();
    paths.sort_unstable();
    let run = format!("{work}/sim_tt/tran.raw");
    let expected = [
        &run,
        "ac.raw",
        "counter.fst",
        "counter.vcd",
        "mixed.raw",
        "nested.raw",
        "sub/samples.csv",
    ];
    assert_eq!(paths, expected);
    let labelled = found.iter().find(|f| f.path == run).unwrap();
    assert_eq!(labelled.label, "sim_tt/tran.raw");
}

#[test]
fn large_waveforms_are_answered_quickly() {
    let ws = TestWorkspace::new("large");
    let mut vcd = String::from(
        "$timescale 1ps $end $scope module t $end $var wire 1 ! c $end $var wire 16 # b [15:0] $end $upscope $end $enddefinitions $end\n",
    );
    for i in 0..400_000 {
        vcd += &format!("#{}\n{}!\nb{:b} #\n", i * 500, i % 2, i % 65_536);
    }
    ws.write("large.vcd", &vcd);
    let store = ws.store();
    let bounds = store.describe("large.vcd").unwrap().x_bounds;
    for signal in ["t.c", "t.b"] {
        query(&store, "large.vcd", signal, bounds, 4096);
        let start = Instant::now();
        for i in 0..20 {
            let range = [bounds[0], bounds[1] / f64::from(i + 1)];
            query(&store, "large.vcd", signal, range, 4096);
        }
        // Takes about 5 ms each without optimization, however long the waveform is.
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }
}

fn edge(
    store: &WaveformStore,
    document_id: &str,
    signal_id: &str,
    from_x: f64,
    direction: EdgeDirection,
) -> Option<(f64, String)> {
    let request = WaveformEdgeRequest {
        document_id: document_id.into(),
        signal_id: signal_id.into(),
        from_x,
        direction,
    };
    let edge = store.find_edge(&request).unwrap();
    assert_eq!(
        (edge.found, edge.found),
        (edge.x.is_some(), edge.value.is_some())
    );
    edge.x.zip(edge.value)
}

#[test]
fn edges_are_found_wherever_they_are() {
    use EdgeDirection::{Next, Prev};
    let ws = TestWorkspace::new("edge");
    // Changes every 5 ps, then nothing for a long time.
    let mut vcd = String::from(
        "$timescale 1ps $end $scope module t $end $var wire 4 ! c $end $upscope $end $enddefinitions $end\n",
    );
    for i in 0..100_000 {
        vcd += &format!("#{}\nb{:b} !\n", i * 5, i % 16);
    }
    vcd += "#900000000\nbx !\n#1000000000\n";
    ws.write("far.vcd", &vcd);
    let store = ws.store();
    let at = |from, direction| edge(&store, "far.vcd", "t.c", from, direction);
    let found = |x: f64, value: &str| Some((x, value.to_string()));
    // In microseconds.
    let (last, far) = (at(400.0, Prev).unwrap().0, 900.0);
    assert!(close(last, 0.499_995));
    assert_eq!(at(last, Next), found(far, "xxxx"));
    assert_eq!(at(far, Next), None);
    assert_eq!(at(1e300, Prev), found(far, "xxxx"));
    assert_eq!(at(far, Prev), found(last, "1111"));
    assert_eq!(at(0.0, Prev), None);
    assert_eq!(at(-1.0, Next), found(0.0, "0000"));

    // Going from one to the next leaves none out, in both directions.
    let mut x = 0.0;
    for i in 1..200 {
        let (next, value) = at(x, Next).unwrap();
        assert_eq!(value, format!("{:04b}", i % 16));
        assert_eq!(at(next, Prev).unwrap().0, x);
        x = next;
    }

    for file in ["counter.vcd", "counter.fst"] {
        let at = |from, direction| edge(&store, file, "tb.dut.count", from, direction);
        assert_eq!(at(30.0, Next), found(35.0, "00000010"), "{file}");
        assert_eq!(at(35.0, Next), found(45.0, "00000011"), "{file}");
        assert_eq!(at(35.0, Prev), found(25.0, "00000001"), "{file}");
        // 0.75 until 15 ns, then 1.0.
        let at = |from, direction| edge(&store, file, "tb.level", from, direction);
        assert_eq!(at(14.0, Next), found(15.0, "1"), "{file}");
        assert!(at(15.0, Prev).unwrap().0 < 15.0);
    }

    let request = |signal_id: &str, from_x| WaveformEdgeRequest {
        document_id: "far.vcd".into(),
        signal_id: signal_id.into(),
        from_x,
        direction: Next,
    };
    let unknown = store.find_edge(&request("t.d", 0.0));
    assert!(matches!(unknown, Err(CoreError::NotFound(_))));
    let nowhere = store.find_edge(&request("t.c", f64::NAN));
    assert!(matches!(nowhere, Err(CoreError::Config(_))));
}

#[test]
fn parameters_are_no_signals() {
    let ws = TestWorkspace::new("parameters");
    ws.write(
        "p.vcd",
        "$timescale 1ns $end $scope module t $end $var parameter 32 ! WIDTH $end\n\
         $var real_parameter 64 # RATIO $end $var parameter 1 % ON $end $var reg 1 \" clk $end\n\
         $upscope $end $enddefinitions $end\n#0\nb100 !\nr0.5 #\n1%\n0\"\n#5\n1\"\n",
    );
    let info = ws.store().describe("p.vcd").unwrap();
    for name in ["t.WIDTH", "t.RATIO", "t.ON"] {
        assert_eq!(signal(&info, name).kind, SignalKind::Other, "{name}");
    }
    assert_eq!(signal(&info, "t.clk").kind, SignalKind::Reg);
}
