import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name);
const { applyBounds, configValue, coreFor, replacedCore, syncBounds, updateConfig } = await load("floorplan.ts");
const { clockWarning, markUnclocked } = await load("flowHistory.ts");
const { runResult } = await load("jobStatus.ts");
const { sweepSource } = await load("netlistNodes.ts");
const { isInput, isSupply, outputNodes } = await load("nodeNames.ts");
const { initialSignals } = await load("waveformModel.ts");
const { nominalCorner, runWaveform } = await load("cornerWaveform.ts");
const { staleResults } = await load("runSnapshots.ts");
const { groupWarnings, isRoutine } = await load("logWarnings.ts");
const { matchPorts } = await load("rtlPorts.ts");
const { simWarnings } = await load("Verification.tsx");
const { histogramScale, tick } = await load("yieldHistogram.ts");
const { MockTransport } = await load("transport/mockClient.ts");

const backends = [["orfs", "die_area", "core_area"], ["librelane", "DIE_AREA", "CORE_AREA"]];

test("Flow Config shows the core that a run inherits from the floorplan", () => {
  for (const [backend_id, die, core] of backends) {
    const project = applyBounds({ backend_id, config: {} }, [0, 0, 240, 160], [5, 5, 230, 150]);
    assert.equal(configValue(project, core), "5 5 230 150");
    assert.equal(configValue({ ...project, config: { [core]: "9 9 99 99" } }, core), "9 9 99 99");
    // The backend ignores the floorplan's core once Flow Config has another die.
    assert.ok(!configValue({ ...project, config: { [die]: "0 0 100 100" } }, core));
  }
});

test("a smaller die moves the core inside and a die that still holds the core leaves it alone", () => {
  assert.deepEqual(coreFor([0, 0, 100, 100], { die: [0, 0, 200, 200], core: [10, 10, 190, 190] }), [10, 10, 90, 90]);
  assert.deepEqual(coreFor([0, 0, 195, 195], { die: [0, 0, 200, 200], core: [10, 10, 190, 190] }), [10, 10, 190, 190]);
  // Margins of 80 µm leave nothing of a 100 µm die, so the default inset applies.
  const small = coreFor([0, 0, 100, 100], { die: [0, 0, 400, 400], core: [80, 80, 320, 320] });
  assert.ok(small[0] > 0 && small[2] < 100 && small[2] - small[0] >= 50, String(small));

  for (const [backend_id, die, core] of backends) {
    const project = applyBounds({ backend_id, config: {} }, [0, 0, 200, 200], [10, 10, 190, 190]);
    const next = updateConfig(project, { [die]: "0 0 100 100" });
    assert.deepEqual(next.floorplan.die_area_um, [0, 0, 100, 100]);
    assert.deepEqual(next.floorplan.core_area_um, [10, 10, 90, 90]);
    assert.equal(configValue(next, core), "10 10 90 90");
    assert.deepEqual(replacedCore({ die: [0, 0, 200, 200], core: [10, 10, 190, 190] },
      { die: [0, 0, 100, 100], core: [10, 10, 90, 90] }), [10, 10, 190, 190]);

    // An explicit core in Flow Config follows as well.
    const explicit = updateConfig({ backend_id, config: { [die]: "0 0 200 200", [core]: "10 10 190 190" } },
      { [die]: "0 0 100 100", [core]: "10 10 190 190" });
    assert.equal(explicit.config[core], "10 10 90 90");
  }
});

test("half typed die coordinates leave no mark on the core", () => {
  const before = applyBounds({ backend_id: "orfs", config: {} }, [0, 0, 200, 200], [10, 10, 190, 190]);
  let project = before;
  for (const text of ["0 0 200 20", "0 0 200 2", "0 0 200 20", "0 0 200 200", "0 0 200 2000"])
    project = updateConfig(project, { ...project.config, die_area: text }, before);
  assert.deepEqual(project.floorplan.core_area_um, [10, 10, 190, 190]);
  project = updateConfig(project, { ...project.config, die_area: "0 0 200 150" }, before);
  assert.deepEqual(project.floorplan.core_area_um, [10, 10, 190, 140]);
});

test("taking over the bounds of the other page never leaves the core outside of the die", () => {
  const project = { ...applyBounds({ backend_id: "orfs", config: {} }, [0, 0, 200, 200], [10, 10, 190, 190]),
    config: { die_area: "0 0 120 120" } };
  const next = syncBounds(project, "config");
  assert.deepEqual(next.floorplan.die_area_um, [0, 0, 120, 120]);
  assert.deepEqual(next.floorplan.core_area_um, [10, 10, 110, 110]);
});

const signal = (name, domain, kind, scope = "cosim") => ({ id: name, scope, name, domain, kind });
const names = (signals, ...rest) => initialSignals(signals, "top", ...rest).ids;

test("Co-Sim shows a small bridge bus whole, in bit order and ahead of currents", () => {
  const currents = Array.from({ length: 12 }, (_, i) => signal("i(v" + i + ")", "analog", "current"));
  const digital = ["done", "result", "dac_3", "dac_1", "dac_0", "dac_2", "clk"].map(n => signal(n, "digital", "wire"));
  const out = signal("v(out)", "analog", "voltage");
  assert.deepEqual(names([...currents, out, ...digital]).slice(0, 8),
    ["clk", "dac_0", "dac_1", "dac_2", "dac_3", "result", "done", "v(out)"]);

  // Eight bits are a small bus. Of a wide one, the clock, the results and a voltage must stay visible.
  const bus = count => Array.from({ length: count }, (_, i) => signal("dac_" + i, "digital", "wire"));
  const eight = names([...currents, out, ...bus(8), signal("clk", "digital", "wire"), signal("done", "digital", "wire")]);
  for (let i = 0; i < 8; i++) assert.ok(eight.includes("dac_" + i), eight.join());
  assert.ok(eight.includes("clk") && eight.includes("done") && eight.includes("v(out)"));
  assert.ok(!eight.some(name => name.startsWith("i(")));
  const wide = names([...currents, out, ...bus(32), signal("clk", "digital", "wire"), signal("done", "digital", "wire")]);
  assert.ok(wide.includes("clk") && wide.includes("done") && wide.includes("v(out)") && wide.length <= 16, wide.join());
});

test("a new DC sweep starts with an input and never with a supply while another source exists", () => {
  const files = text => [{ path: "tb.spice", text }];
  assert.equal(sweepSource(files("* tb\nVdd vdd 0 1.8\nVss vss 0 0\nVin in 0 0.9\n")), "Vin");
  assert.equal(sweepSource(files("* tb\nVDDIO io 0 3.3\nVdd_core c 0 1.8\nV2 bias 0 0.6\n")), "V2");
  assert.equal(sweepSource(files("* tb\nV1 vdd 0 1.8\nV2 vin 0 0.9\n")), "V2");
  assert.equal(sweepSource(files("* tb\nVdd vdd 0 1.8\n")), "Vdd");
  for (const name of ["vdd", "vcc", "vss", "vdda", "vddio", "vdd_core", "gnd", "avdd", "Vvdd"]) assert.ok(isSupply(name), name);
  for (const name of ["vin", "v_in", "in", "inp", "vin1"]) assert.ok(isInput(name) && !isSupply(name), name);
  for (const name of ["v1", "v2", "vout", "vbias", "vsense"]) assert.ok(!isSupply(name) && !isInput(name), name);
});

test("a DC sweep shows the output instead of the swept input", () => {
  const dc = name => signal(name, "analog", "voltage", "dc1");
  assert.deepEqual(names([dc("v(in)"), dc("v(vdd)"), dc("v(out)")]), ["v(out)"]);
  assert.deepEqual(names([dc("v(vin)"), dc("v(tb_out)"), dc("v(x1.n1)")]), ["v(tb_out)"]);
  assert.deepEqual(names([dc("v(vin)"), dc("v(vout)"), dc("v(sense)")], ["sense"]), ["v(sense)"]);
  assert.deepEqual(outputNodes({ analog_setup: { analyses: [{ kind: "ac", output_node: "V(Sense)" }] }, config: { output_node: "out" } }),
    ["sense", "out"]);
});

test("each result is compared with the fingerprint of its own domain", () => {
  const from = { run: "digital", verify: "analog", cosim: "mixed" };
  const now = { sources_fingerprint: "digital", analog_verify_fingerprint: "analog", cosim_fingerprint: "mixed" };
  assert.deepEqual(staleResults(from, now), { run: false, verify: false, cosim: false });
  // An analog edit leaves the GDSII alone.
  assert.deepEqual(staleResults(from, { ...now, analog_verify_fingerprint: "edited", cosim_fingerprint: "edited" }),
    { run: false, verify: true, cosim: true });
  assert.deepEqual(staleResults(from, { ...now, sources_fingerprint: "edited" }), { run: true, verify: false, cosim: false });
  // Older servers have one fingerprint, and older results have none.
  assert.deepEqual(staleResults({ verify: "a", cosim: "b" }, { sources_fingerprint: "a", analog_verify_fingerprint: null }),
    { run: false, verify: false, cosim: true });
  assert.deepEqual(staleResults({}, now), { run: false, verify: false, cosim: false });
});

test("the mock fingerprints analog and digital inputs apart", async () => {
  const client = new MockTransport();
  const project = { id: "p", backend_id: "orfs", domain: "mixed_signal", pdk: "sky130hd", top_module: "top", config: {}, macros: [],
    source_files: ["rtl/top.v", "analog/dac.spice"], target: { kind: "local" } };
  const base = await client.fingerprintProject({ project });
  const op = await client.fingerprintProject({ project: { ...project, analog_setup: { analyses: [{ kind: "op" }] } } });
  assert.equal(op.sources_fingerprint, base.sources_fingerprint);
  const cosim = await client.fingerprintProject({ project: { ...project, cosim_setup: { vdd_v: 1.2, digital_sources: [], bridges: [] } } });
  assert.equal(cosim.sources_fingerprint, base.sources_fingerprint);
  assert.notEqual(cosim.cosim_fingerprint, base.cosim_fingerprint);
  assert.equal(cosim.analog_verify_fingerprint, base.analog_verify_fingerprint);
});

test("a missing clock turns the signoff amber and leaves other stages alone", () => {
  const text = "Configured clock port 'clk' was not found — timing metrics are unconstrained";
  assert.equal(clockWarning({ extra: { clock_warning: text } }), text);
  assert.equal(clockWarning({ extra: { clock_warning: null } }), undefined);
  assert.equal(clockWarning(undefined, []), undefined);
  assert.equal(clockWarning({ extra: {} }, [{ rule_id: "clock_port_not_found", title: "Clock port not found", summary: "No port clk." }]), "No port clk.");
  assert.equal(clockWarning({ extra: {} }, [{ rule_id: "timing.unconstrained", title: "Timing was not checked", summary: "No clock." }]), "No clock.");
  assert.equal(clockWarning({ extra: {} }, [{ rule_id: "drc", title: "DRC violations", summary: "" }]), undefined);
  const node = (id, group, kind, status = "succeeded") => ({ id, group, kind, label: id, status, produced_artifacts: [] });
  const nodes = [node("route", "Routing", "routing"), node("finish", "Signoff & GDSII", "finishing"),
    node("signoff", "Signoff", "finishing", "failed")];
  assert.deepEqual(markUnclocked(nodes).map(n => n.status), ["succeeded", "succeeded_with_warnings", "failed"]);
  const run = { run_id: "r", backend_id: "orfs", succeeded: true, label: "Run to GDSII", started_at: "2026-01-01T00:00:00Z",
    metrics: { extra: { clock_warning: text }, analog_corners: [] } };
  const result = runResult(run);
  assert.equal(result.level, "warning");
  assert.match(result.text, /Clock missing/);
});

test("bridges that were typed before the scan take the direction and width of their port", () => {
  const pin = (name, direction = "analog_to_digital", bit_width = 1) => ({ name, analog_node: "n", direction, bit_width });
  const ports = [{ name: "clk", direction: "input", width: 1 }, { name: "dac", direction: "output", width: 4 },
    { name: "code", direction: "input", width: 8 }];
  const { pins, matched } = matchPorts([pin("clk"), pin(" dac "), pin("code"), pin("other"), pin("dac", "digital_to_analog", 2)], ports);
  assert.deepEqual(matched, ["dac", "code"]);
  assert.deepEqual(pins.map(p => [p.direction, p.bit_width]), [["analog_to_digital", 1], ["digital_to_analog", 4],
    ["analog_to_digital", 8], ["analog_to_digital", 1], ["digital_to_analog", 2]]);
  // A row that was changed back on purpose survives a scan with the same port, but not one with another port.
  assert.deepEqual(matchPorts([pin("dac")], [...ports], ports).matched, []);
  assert.deepEqual(matchPorts([pin("dac")], [{ name: "dac", direction: "output", width: 6 }], ports).pins[0].bit_width, 6);
});

test("an outdated netlist is named even when the simulator passes", () => {
  const base = { succeeded: true, sim_mode_used: "post_synth" };
  assert.deepEqual(simWarnings(base), { stale: false, texts: [] });
  assert.ok(simWarnings({ ...base, stale_netlist: true }).texts[0].includes("netlist"));
  const text = "Stale netlist: RTL sources were modified after 'synth.v' was generated";
  assert.deepEqual(simWarnings({ ...base, stale_netlist: true, warnings: [text] }), { stale: true, texts: [text] });
  assert.deepEqual(simWarnings({ ...base, warnings: [text] }), { stale: true, texts: [text] });
  assert.deepEqual(simWarnings({ ...base, sim_mode_used: "rtl", warnings: ["No timescale"] }), { stale: false, texts: ["No timescale"] });
});

const stat = (fields) => ({ name: "gain", sample_count: 50, mean: 66, std_dev: .2, min: 65.8, max: 66.4, sigma3_low: 65.4, sigma3_high: 66.6,
  bins: [{ low: 65.8, high: 66.1, count: 30, pass_count: 30 }, { low: 66.1, high: 66.4, count: 20, pass_count: 20 }], ...fields });

test("the histogram keeps to its samples and names a far limit at the edge", () => {
  const far = histogramScale(stat({ limit_min: 60 }));
  assert.deepEqual(far.lines, []);
  assert.equal(far.edges.length, 1);
  assert.equal(far.edges[0].side, "left");
  assert.ok(Math.abs(far.edges[0].margin - 5.8) < 1e-9);
  assert.ok(far.min > 65.3 && far.min < 65.4 && far.max > 66.6 && far.max < 66.7, [far.min, far.max].join());
  // A limit that every sample misses lies on the other side.
  const missed = histogramScale(stat({ limit_min: 80 })).edges[0];
  assert.ok(missed.side === "right" && missed.margin < 0);
  const near = histogramScale(stat({ limit_min: 65.2, limit_max: 90 }));
  assert.deepEqual(near.lines, [65.2]);
  assert.ok(near.min < 65.2);
  assert.deepEqual(near.edges.map(e => [e.kind, e.side]), [["max", "right"]]);
  // Equal samples still give an axis with a width.
  const flat = histogramScale(stat({ min: 1, max: 1, mean: 1, std_dev: 0, sigma3_low: 1, sigma3_high: 1,
    bins: [{ low: 1, high: 1, count: 3, pass_count: 3 }] }));
  assert.ok(flat.min < 1 && flat.max > 1);
  assert.equal(+tick(65.41237, 1.3).toPrecision(6), 65.41);
  assert.equal(tick(5, 0), 5);
});

test("an analog run opens the nominal corner that it has written", () => {
  assert.equal(nominalCorner(["ss_125c", "tt_25c", "ff_m40c"], []), "tt_25c");
  assert.equal(nominalCorner(["ss_125c", "ff_m40c"], ["ff_m40c", "ss_125c"]), "ff_m40c");
  assert.equal(nominalCorner(["ss", "typical"], []), "typical");
  const start = "2026-06-01T10:00:00Z", now = "2026-06-01T10:00:30Z";
  const file = (corner, analysis, modified_at = now) => ({ path: `.openhighway-work/p/sim_${corner}/${analysis}.raw`, modified_at });
  const project = { config: { corners: "ss_125c,tt_25c" }, analog_setup: { analyses: [{ kind: "ac" }, { kind: "tran" }] } };
  const files = [file("ss_125c", "ac"), file("tt_25c", "tran"), file("tt_25c", "ac")];
  assert.equal(runWaveform(files, project, start), files[2].path);
  // An operating point has nothing to plot, even where it is the first analysis.
  const op = { ...project, analog_setup: { analyses: [{ kind: "op" }, ...project.analog_setup.analyses] } };
  assert.equal(runWaveform([file("tt_25c", "op"), ...files], op, start), files[2].path);
  // The corner that is open already stays open.
  assert.equal(runWaveform(files, project, start, files[0].path), files[0].path);
  assert.equal(runWaveform(files, project, start, "old.vcd"), files[2].path);
  assert.equal(runWaveform([file("tt_25c", "ac", "2026-06-01T09:00:00Z")], project, start), undefined);
  assert.equal(runWaveform([{ path: "cosim/cosim.raw", modified_at: now }], project, start), undefined);
});

test("routine PDK warnings are told apart from those about the design", () => {
  const line = (text, node_id = "synth", severity = "warning") => ({ text, node_id, severity });
  const log = [
    ...Array.from({ length: 600 }, (_, i) => line(`[WARNING ODB-0220] LEF58_SPACING on layer met${i % 5} in /pdk/sky130hd.tlef`, i % 2 ? "place" : "route")),
    ...Array.from({ length: 4 }, (_, i) => line(`[WARNING RSZ-0062] Unable to repair all setup violations on net n${i}.`, "cts")),
    line("Warning: wire counter.v:12 'unused' has no driver"),
    line("nothing to see", "synth", "info"),
  ];
  const { review, routine, toReview, ignorable } = groupWarnings(log, []);
  assert.deepEqual([toReview, ignorable], [5, 600]);
  assert.deepEqual(review.map(g => g.count), [4, 1]);
  assert.equal(routine.length, 1);
  assert.deepEqual(routine[0].stages.sort(), ["place", "route"]);
  // Problems with a macro are not those of the PDK.
  const pin = "Warning: LEF58_ENCLOSURE of sram_1kb is not supported";
  assert.ok(isRoutine(pin, []));
  assert.ok(!isRoutine(pin, ["sram_1kb"]));
});

test("the Warnings tab counts like the summary of the server", () => {
  // Messages of LibreLane, ORFS, Magic and Netgen, with what the server says about them.
  const lib = "/foss/pdks/sky130A/libs.ref/sky130_fd_io/lib/slices_stubs.lib.gz";
  for (const text of [
    `[12:25:40] WARNING  [STA-1140] ${lib} line 18, library slices_stubs already exists.          openroad.py:323`,
    "[12:25:40] WARNING  [ORD-2056] The following 2 liberty cell(s) do not have LEF masters and will be marked as dont-use:   openroad.py:323",
    "[12:25:40] WARNING  'PNR_SDC_FILE' is not defined. Using generic fallback SDC for OpenROAD PnR steps.      openroad.py:186",
    "[12:25:40] WARNING  The following warnings were generated by the flow:          flow.py:699",
    "[12:25:40] WARNING  [OpenROAD.CTS] [GPL-0302] Target density is too low (and 1 similar warnings)      flow.py:701",
    "WARNING: RLIMIT_NOFILE is above 1024 and Tcl_Version<9 this may cause runtime issues [rlim_cur=20000]",
    "Warning: Calma reading is not undoable!  I hope that's OK.",
    "[WARNING IFP-0028] Core area lower left (1.000, 1.000) snapped to (1.380, 2.720).",
    "[WARNING PDN-1051] No instances found for grid (CORE_macro_grid_1).",
  ]) assert.ok(isRoutine(text, []), text);
  for (const text of [
    "[12:25:40] WARNING  [GPL-0302] Target density 0.6309 is too low for the available free area.      openroad.py:323",
    "[WARNING STA-0366] port 'clkk' not found.",
    "Configured clock port 'clkk' was not found — timing metrics are unconstrained",
    "Warning: macros/sram.lib line 4 has an unknown attribute",
    "A message that nobody knows",
  ]) assert.ok(!isRoutine(text, []), text);
  assert.ok(!isRoutine("[WARNING PDN-1051] No instances found for grid (CORE_macro_grid_1).", ["sram_1kb"]));

  // The time and the line of LibreLane's own code do not make another kind.
  const lines = ["12:25:40", "12:27:29"].map(time => ({ severity: "warning", node_id: "place",
    text: `[${time}] WARNING  [GPL-0302] Target density 0.6309 is too low for the available free area.      openroad.py:323` }));
  const { review } = groupWarnings(lines, []);
  assert.deepEqual(review.map(g => [g.count, g.text]), [[2, "[GPL-0302] Target density 0.6309 is too low for the available free area."]]);
});
