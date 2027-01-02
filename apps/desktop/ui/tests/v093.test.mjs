import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { MockTransport, projects: [project] } = await load("transport/mockClient.ts");
const { stalePower } = await load("runSnapshots.ts");
const { lowActivity } = await load("powerModel.ts");
const req = { project, activity_path: "wave.vcd" };

test("#154 power prefers the checkpoint fingerprint and falls back for older servers", () => {
  const result = { sources_fingerprint: "saved" };
  const now = { sources_fingerprint: "rtl", dynamic_power_fingerprint: "saved" };
  assert.equal(stalePower(undefined, now), false);
  assert.equal(stalePower(result, undefined), false);
  assert.equal(stalePower(result, now), false);
  assert.equal(stalePower(result, { sources_fingerprint: "saved", dynamic_power_fingerprint: "eco" }), true);
  assert.equal(stalePower(result, { sources_fingerprint: "saved", dynamic_power_fingerprint: null }), false);
  assert.equal(stalePower(result, { sources_fingerprint: "rtl" }), true);
});

test("#154 completed ECO and ordinary runs invalidate saved power without changing RTL", async t => {
  globalThis.window = { setTimeout: fn => setTimeout(fn, 0), clearTimeout };
  t.after(() => { delete globalThis.window; });
  const client = new MockTransport();
  for (const resume of [{ from_node_id: "cts", eco_tcl: "repair_timing" }, undefined]) {
    const result = await client.runDynamicPower(req);
    const before = await client.fingerprintProject({ project });
    assert.notEqual(before.dynamic_power_fingerprint, before.sources_fingerprint);
    assert.equal(stalePower(result, before), false);
    const finished = new Promise(resolve => {
      const unsubscribe = client.subscribeEvents(event => {
        if (event.event === "run_finished") {
          unsubscribe();
          resolve(event.record);
        }
      });
    });
    await client.runFlow(project, "route", resume);
    assert.ok((await finished).succeeded);
    const after = await client.fingerprintProject({ project });
    assert.equal(after.sources_fingerprint, before.sources_fingerprint);
    assert.equal(stalePower(await client.getDynamicPower(project.id), after), true);
  }
});

test("#154 mock power tracks settings, RTL, netlists, OpenDB and parasitics", async () => {
  const client = new MockTransport();
  const read = async (p = project) => (await client.fingerprintProject({ project: p })).dynamic_power_fingerprint;
  let previous = await read();
  assert.notEqual(await read({ ...project, config: { ...project.config, clock_period_ns: 123 } }), previous);
  for (const path of [project.source_files[0], ...["6_final.v", "6_final.odb", "6_final.spef"].map(
    file => ".openhighway-work/" + project.id + "/" + file)]) {
    await client.writeWorkspaceFile(path, "changed");
    const current = await read();
    assert.notEqual(current, previous, path);
    previous = current;
  }
});

test("#155 mock results echo and persist the analyzed window, including a zero start and full trace", async () => {
  const client = new MockTransport();
  for (const time_window_ns of [[0, 150.5], null]) {
    const result = await client.runDynamicPower({ ...req, time_window_ns });
    assert.deepEqual(result.time_window_ns, time_window_ns ?? undefined);
    assert.deepEqual((await client.getDynamicPower(project.id)).time_window_ns, result.time_window_ns);
  }
});

test("#156 very low coverage uses independent percentage and matched-net thresholds", () => {
  for (const toggle_coverage_pct of [0, 3.1, 4.999]) assert.ok(lowActivity({ toggle_coverage_pct }));
  assert.ok(lowActivity({ toggle_coverage_pct: 10, annotated_nets: 2, total_nets: 20 }));
  assert.ok(lowActivity({ toggle_coverage_pct: null, annotated_nets: 0, total_nets: 20 }));
  for (const stats of [{}, { toggle_coverage_pct: 5 }, { toggle_coverage_pct: 5.4, annotated_nets: 39, total_nets: 719 },
    { annotated_nets: null, total_nets: 20 }, { annotated_nets: 1, total_nets: null },
    { annotated_nets: 2, total_nets: 19 }, { annotated_nets: 3, total_nets: 20 }])
    assert.equal(lowActivity(stats), false);
});
