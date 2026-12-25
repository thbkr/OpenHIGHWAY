import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path + ".ts");
const { createClient } = await load("transport/client");
const { MockTransport, projects: [project] } = await load("transport/mockClient");
const { patchPlan } = await load("floorplan");
const { addPad, movePad, onEdge, initialRing } = await load("padringModel");
const { mergeTunes, validKnobs } = await load("autoTuneModel");
const target = { kind: "local" };
const cosim = { project, digital_top: project.top_module, analog_netlist: "amp.spice", tran_stop_ns: 120,
  tran_step_ns: .1, vdd_v: 1.2, bridges: [{ name: "clk", analog_node: "sense", direction: "analog_to_digital" },
    { name: "code", analog_node: "out", direction: "digital_to_analog", bit_width: 2 }] };

test("all eight v0.8 HTTP payloads, escaped IDs and snake_case Tauri IPC arguments", async t => {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, { method, body }) => {
    calls.push([method, path, body && JSON.parse(body)]);
    return Response.json({});
  });
  const http = await createClient();
  globalThis.window = { __TAURI_INTERNALS__: { invoke: async (cmd, args) => calls.push([cmd, args]) } };
  t.after(() => { delete globalThis.window; });
  const ipc = await createClient();
  const id = "p/2 #1", project_id = id;
  for (const [method, req, path, command, ipcArgs, body] of [
    ["runMixedSignalCosim", cosim, "ams/cosim", "run_mixed_signal_cosim"],
    ["cancelMixedSignalCosim", id, "ams/cosim/cancel", "cancel_mixed_signal_cosim", { project_id }, { project_id }],
    ["generatePadring", { project, write_files: false }, "floorplan/generate-padring", "generate_padring"],
    ["getSlurmStatus", { target, user_only: false }, "hpc/slurm/status", "get_slurm_status"],
    ["cancelSlurmJob", { target, job_id: "121_3" }, "hpc/slurm/cancel", "cancel_slurm_job"],
    ["startAutoTune", { project, objective: "max_fmax", max_trials: 5 }, "autotune/start", "start_auto_tune"],
    ["cancelAutoTune", id, "autotune/p%2F2%20%231/cancel", "cancel_auto_tune", { tune_id: id }],
    ["listAutoTunes", id, "autotune?project_id=p%2F2%20%231", "list_auto_tunes", { project_id }],
  ]) {
    await http[method](req);
    assert.deepEqual(calls.pop(), [method === "listAutoTunes" ? "GET" : "POST", "/api/" + path, ipcArgs ? body : req]);
    await ipc[method](req);
    assert.deepEqual(calls.pop(), [command, ipcArgs ?? { req }]);
  }
});

test("co-sim streams scoped logs, blocks overlap/clean and returns a shared transient axis and wrapper", async () => {
  const c = new MockTransport(), batches = [];
  const off = c.subscribeEvents(e => batches.push(e));
  const first = c.runMixedSignalCosim(cosim);
  await assert.rejects(c.runMixedSignalCosim(cosim), /active/);
  await assert.rejects(c.cleanProjectWork(project.id), /active/);
  assert.ok((await c.cancelMixedSignalCosim(project.id)).cancelled);
  assert.equal((await first).succeeded, false);
  const result = await c.runMixedSignalCosim(cosim);
  off();
  assert.ok(batches.length >= 4 && batches.every(e => e.run_id === "cosim-" + project.id && e.lines[0].node_id === "cosim"));
  assert.match((await c.readWorkspaceFile(result.bridge_spice_path)).content, /A_dig \[clk\] \[code_0 code_1\]/);
  assert.equal(result.measurements.peak_v, 1.2);
  const info = await c.describeWaveform(result.waveform_path);
  assert.deepEqual(info.x_bounds, [0, 120]);
  const { series } = await c.queryWaveform({ document_id: info.document_id, signal_ids: info.signals.map(s => s.id),
    x_range: info.x_bounds, max_buckets: 96 });
  assert.equal(series[0].domain, "analog");
  assert.equal(series.at(-1).bit_width, 2);
  assert.equal(series.at(-1).transitions[0].x, 15);
});

test("padring derives existing bounds, reorders locally, moves across edges and survives first macro placement", () => {
  const plan = initialRing({ ...project, config: { die_area: "20 10 1020 610", core_area: "70 60 970 560" } });
  assert.deepEqual([plan.die_width_um, plan.die_height_um, plan.pad_ring_margin_um], [1000, 600, 50]);
  const pads = addPad(addPad([], "east"), "east");
  const reversed = movePad(pads, pads[1], "east", 0);
  assert.deepEqual(onEdge(reversed, "east").map(p => p.instance_name), ["u_pad_2", "u_pad_1"]);
  plan.pads = movePad(reversed, reversed[0], "north");
  assert.deepEqual(plan.pads.map(p => p.order), [0, 0]);
  const floorplan = patchPlan(project, { padring: plan });
  assert.deepEqual(patchPlan({ ...project, floorplan }, { macro_placements: [{ instance_name: "u0" }] }).padring, plan);
});

test("preview writes nothing, unsafe plans report issues, generation writes all three files", async () => {
  const c = new MockTransport();
  const padring = { enabled: true, die_width_um: 800, die_height_um: 650, pad_ring_margin_um: 70,
    pads: addPad([], "south").map(p => ({ ...p, signal_name: "clk", cell_name: "CUSTOM" })) };
  const preview = await c.generatePadring({ project, padring, write_files: false });
  assert.ok(preview.valid && preview.issues.some(i => i.code === "missing_power_pad"));
  assert.deepEqual(preview.core_bounds_um, [70, 70, 730, 580]);
  await assert.rejects(c.readWorkspaceFile(preview.wrapper_verilog_path));
  const invalid = await c.generatePadring({ project, write_files: true,
    padring: { ...padring, pads: [...padring.pads, ...padring.pads], pad_pitch_um: 500 } });
  for (const code of ["duplicate_pad_instance", "duplicate_pad_signal", "padring_edge_overflow"])
    assert.ok(invalid.issues.some(i => i.code === code && i.severity === "error"));
  await assert.rejects(c.readWorkspaceFile(preview.wrapper_verilog_path));
  const written = await c.generatePadring({ project: { ...project, floorplan: { padring } }, write_files: true });
  assert.match(written.files[written.wrapper_verilog_path], /CUSTOM u_pad_1/);
  await c.saveProject("ring.ohw", { ...project, floorplan: patchPlan(project, { padring }) });
  assert.deepEqual((await c.openProject("ring.ohw")).project.floorplan.padring, padring);
  assert.equal(Object.keys(written.files).length, 3);
  for (const [path, content] of Object.entries(preview.files)) assert.equal((await c.readWorkspaceFile(path)).content, content);
});

test("Slurm filters users, rejects invalid IDs and scopes cancellation by target", async () => {
  const c = new MockTransport();
  const mine = await c.getSlurmStatus({ target });
  assert.ok(mine.available && mine.jobs.every(j => j.is_openhighway));
  assert.ok((await c.getSlurmStatus({ target, user_only: false })).jobs.length > mine.jobs.length);
  const job_id = mine.jobs[1].job_id;
  await assert.rejects(c.cancelSlurmJob({ target, job_id: "123; bad" }));
  assert.ok((await c.cancelSlurmJob({ target, job_id })).cancelled);
  assert.ok(!(await c.getSlurmStatus({ target })).jobs.some(j => j.job_id === job_id));
  const ssh = { kind: "ssh_remote", host: "lab", user: "eda", port: 22 };
  assert.ok((await c.getSlurmStatus({ target: ssh })).jobs.some(j => j.job_id === job_id));
  assert.equal((await c.getSlurmStatus({ target: { kind: "docker" } })).available, false);
});

test("adaptive trials stream immutable progress, close timing, retain history and cannot rewind after cancellation", async () => {
  const c = new MockTransport(), events = [];
  let complete;
  const done = new Promise(resolve => { complete = resolve; });
  c.subscribeEvents(e => {
    if (e.event !== "auto_tune_updated") return;
    events.push(e.run);
    if (e.run.converged) complete(e.run);
  });
  const knob = { key: "clock_period_ns", label: "Clock", min: 8, max: 12, step: .25 };
  assert.ok(!validKnobs([knob, knob]) && !validKnobs([{ ...knob, step: 0 }]));
  await assert.rejects(c.startAutoTune({ project, knobs: [{ ...knob, key: "bad" }] }));
  const start = await c.startAutoTune({ project, knobs: [knob], max_trials: 90 });
  assert.equal(start.max_trials, 50);
  await assert.rejects(c.startAutoTune({ project }), /active/);
  await assert.rejects(c.cleanProjectWork(project.id), /active/);
  const cancelled = await c.cancelAutoTune(start.tune_id);
  assert.ok(cancelled.cancelled && cancelled.completed);
  assert.deepEqual(mergeTunes([cancelled], [start, { ...start, project_id: "other" }], project.id), [cancelled]);
  await c.startAutoTune({ project, knobs: [knob] });
  const final = await done;
  assert.equal(events[0].completed_trials, 0);
  assert.ok(final.completed && final.best_overrides.clock_period_ns > 10);
  assert.ok(final.trials.find(t => t.index === final.best_trial_index)?.constraints_met);
  assert.equal(new Set(final.trials.map(t => JSON.stringify(t.overrides))).size, final.trials.length);
  await c.cleanProjectWork(project.id, true);
  assert.deepEqual(await c.listAutoTunes(project.id), [final, cancelled]);
  await c.cleanProjectWork(project.id, false);
  assert.deepEqual(await c.listAutoTunes(project.id), []);
});
