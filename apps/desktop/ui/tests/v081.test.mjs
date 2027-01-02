import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer as upstreamServer } from "node:http";
import { once } from "node:events";
import { createServer, loadConfigFromFile, preview } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const { createBackendSwitcher } = await vite.ssrLoadModule("/src/backendSwitch.ts");
const { layoutCellName } = await vite.ssrLoadModule("/src/signoffModel.ts");
const { overallYield } = await vite.ssrLoadModule("/src/MonteCarlo.tsx");
const { createClient } = await vite.ssrLoadModule("/src/transport/client.ts");
const { jobFailure, recoverJob, isCancelled } = await vite.ssrLoadModule("/src/JobNotice.tsx");

test("backend settings round-trip by project, mapping aliases and preferring exact matches", () => {
  const swap = createBackendSwitcher();
  const orfs = { id: "orfs", supported_pdks: ["asap7", "gf180", "sky130hd", "ihp-sg13g2"] };
  const spice = { id: "spice", supported_pdks: ["sky130A", "ihp-sg13g2", "gf180mcuD"] };
  const a = { id: "a", backend_id: "spice", pdk: "gf180mcuD", config: { vdd_v: 3.3 } };
  assert.equal(swap(a, orfs, () => false), undefined);
  const digital = swap(a, orfs, () => true);
  assert.equal(digital.pdk, "gf180");
  assert.deepEqual(digital.config, {});
  const b = { ...a, id: "b", config: { vdd_v: 3 } };
  assert.deepEqual(swap(swap(b, orfs, () => true), spice, assert.fail),
    { ...b, backend_configs: { spice: b.config, orfs: {} } });
  const edited = { ...digital, config: { clock: 5 } };
  const restored = swap(edited, spice, assert.fail);
  assert.deepEqual(restored, { ...a, backend_configs: { spice: a.config, orfs: edited.config } });
  assert.deepEqual(swap(restored, orfs, assert.fail), { ...edited, backend_configs: restored.backend_configs });
  for (const [pdk, expected] of [["sky130A", "sky130hd"], ["ihp-sg13g2", "ihp-sg13g2"]]) {
    const original = { ...a, id: pdk, pdk, config: {} };
    const mapped = swap(original, orfs, assert.fail);
    assert.equal(mapped.pdk, expected);
    assert.deepEqual(swap(mapped, spice, assert.fail), { ...original, backend_configs: { spice: {}, orfs: {} } });
  }
  assert.equal(swap(a, { id: "both", supported_pdks: ["gf180", "gf180mcuD"] }, () => true).pdk, a.pdk);
  assert.equal(swap({ ...digital, pdk: "asap7" }, spice, message => {
    assert.match(message, /asap7.*gf180mcuD/);
    return false;
  }), undefined);
  assert.deepEqual(swap(restored, orfs, assert.fail), { ...edited, backend_configs: restored.backend_configs });
});

test("HTTP status survives JSON messages, and unsuccessful recovery remains retryable", async t => {
  t.mock.method(globalThis, "fetch", async () => Response.json({ error: "busy" }, { status: 409 }));
  globalThis.location = { search: "?mode=http" };
  t.after(() => { delete globalThis.location; });
  const client = await createClient();
  await assert.rejects(client.runRtlSim({}), e => jobFailure(e).status === "conflict");
  assert.deepEqual(await recoverJob(async () => ({ cancelled: false })), { status: "idle" });
  assert.deepEqual(await recoverJob(async () => ({ cancelled: true })), { status: "cancelled" });
  const failed = await recoverJob(async () => { throw Error("offline"); });
  assert.equal(failed.status, "conflict");
  assert.match(failed.error, /offline/);
  for (const reply of ["Cancelled", Error("LVS cancelled."), { detail: "LEC was cancelled" },
    { error: "Cancelled by user" }, { cancelled: true }]) assert.ok(isCancelled(reply));
  assert.equal(isCancelled({ cancelled: false }), false);
  assert.equal(isCancelled(Error("Job could not be cancelled")), false);
  assert.match(jobFailure(Error("Missing netlist")).error, /Missing netlist/);
});

test("layout cell hint uses the file stem for testbenches only", () => {
  assert.equal(layoutCellName("inv_tb", "cells/inv.rev2.mag"), "inv.rev2");
  assert.equal(layoutCellName("inv_TB", "cells\\inv.gds"), "inv");
  assert.equal(layoutCellName("inv", "cells/revision.gds"), "inv");
});

test("Monte Carlo handles missing limits, zero-valued limits and partial runs independently", () => {
  const run = { overall_yield_pct: 100, cancelled: true, completed_trials: 2, total_trials: 4 };
  for (const stats of [[], [{}], [{ limit_min: null, limit_max: null }]])
    assert.deepEqual(overallYield({ ...run, stats }), { value: "N/A (No specs)", partial: true });
  for (const stats of [[{}, { limit_min: 0 }], [{ limit_max: 0 }]]) {
    assert.deepEqual(overallYield({ ...run, stats }), { value: "100.0%", partial: true });
    assert.equal(overallYield({ ...run, stats, completed_trials: 4 }).partial, false);
    assert.equal(overallYield({ ...run, stats, completed_trials: 0 }).value, "N/A");
  }
});

for (const mode of ["server", "preview"]) {
  test(mode + " proxy preserves a completed POST body and closes an abandoned job upstream", { timeout: 10000 }, async t => {
    const upstream = upstreamServer();
    upstream.listen(0, "127.0.0.1");
    await once(upstream, "listening");
    t.after(() => { upstream.closeAllConnections(); upstream.close(); });
    const { config } = await loadConfigFromFile({ command: "serve", mode: "test" });
    const proxy = { ...config[mode].proxy["/api"], target: "http://127.0.0.1:" + upstream.address().port };
    const options = { configFile: false, logLevel: "silent", optimizeDeps: { noDiscovery: true },
      [mode]: { port: 0, host: "127.0.0.1", proxy: { "/api": proxy }, hmr: false, watch: null } };
    const server = mode === "preview" ? await preview(options) : await (await createServer(options)).listen();
    t.after(() => server.close());
    const url = "http://127.0.0.1:" + server.httpServer.address().port + "/api/sim/rtl";
    upstream.once("request", (req, res) => {
      req.resume();
      req.on("end", () => setTimeout(() => res.end("complete"), 50));
    });
    assert.equal(await (await fetch(url, { method: "POST", body: "{}" })).text(), "complete");

    const controller = new AbortController();
    const pending = fetch(url, { method: "POST", body: "{}", signal: controller.signal });
    const [req, res] = await once(upstream, "request");
    req.resume();
    await once(req, "end");
    const closed = once(res, "close");
    controller.abort();
    await assert.rejects(pending, { name: "AbortError" });
    await closed;
    assert.equal(res.writableEnded, false);
  });
}
