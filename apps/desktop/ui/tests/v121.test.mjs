import assert from "node:assert/strict";
import { after, test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, esbuild: { jsx: "automatic" },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name);
const { Audits } = await load("Audits.tsx");
const { TrustNote } = await load("TrrReport.tsx");
const { seedNoiseText } = await load("runDiffModel.ts");
const { seedBand } = await load("transport/mockRunDiff.ts");
const { MockTransport, projects } = await load("transport/mockClient.ts");

function renderAudits(cdc, sdc) {
  return renderToStaticMarkup(createElement(Audits, { audits: { cdc: { result: cdc }, sdc: { result: sdc } } }));
}

test("CDC reports incomplete coverage even with no violations or legacy warning", () => {
  const audit = { engine: "rust_structural", clocks: [], resets: [], matrix: [], violations: [], passed: false,
    incomplete: true, coverage_note: "Unexpanded macros can hide registers." };
  const html = renderAudits(audit);
  assert.match(html, /rust_structural<\/code><span[^>]*>Advisory<\/span><span[^>]*>Incomplete/);
  assert.match(html, /<small class="muted">Unexpanded macros can hide registers\./);
  assert.doesNotMatch(html, />Pass</);
  assert.match(renderAudits({ ...audit, passed: true }), />Incomplete</);
});

test("CDC only infers incomplete from missing sources for older responses", () => {
  const legacy = { clocks: [], resets: [], matrix: [], violations: [], passed: false, warnings: ["Child not in the sources"] };
  assert.match(renderAudits(legacy), />Incomplete</);
  assert.match(renderAudits({ ...legacy, incomplete: false }), />Fail</);
  assert.doesNotMatch(renderAudits({ ...legacy, incomplete: false }), />Incomplete</);
});

test("SDC shows the advisory scope alongside a failing false-path issue", () => {
  const html = renderAudits(undefined, { defined_clocks: [], passed: false, coverage_note: "Verify timing in OpenSTA.",
    issues: [{ severity: "error", title: "Blanket false path", code: "overbroad_false_path", detail: "All clocks masked" }] });
  assert.match(html, />Fail<\/span><span[^>]*>Advisory/);
  assert.match(html, /<small class="muted">Verify timing in OpenSTA\./);
  assert.match(html, /digital-badge red">error[\s\S]*overbroad_false_path[\s\S]*All clocks masked/);
});

test("both mock CDC engines and SDC describe the limits of each check", async () => {
  const client = new MockTransport();
  for (const project of projects.slice(0, 2)) {
    const cdc = await client.runCdcAudit({ project });
    assert.equal(cdc.incomplete, false);
    assert.match(cdc.coverage_note, cdc.engine === "rust_structural" ? /without a synthesized netlist/ : /formal CDC/);
    assert.match((await client.runSdcAudit({ project })).coverage_note, /OpenSTA/);
  }
});

test("Student-t bands use the finite sample count, sample variance and full range floor", () => {
  assert.equal(seedBand([1, 2, NaN, Infinity]), undefined);
  assert.equal(seedBand([.1, .1, .1]), 0);
  const close = (actual, expected) => assert.ok(Math.abs(actual - expected) < 1e-8, String(actual));
  close(seedBand([1, 2, 3, NaN]), 4.30265273 * Math.SQRT2);
  close(seedBand([1, 2, 3, 4, 5]), 2.776445105 * Math.sqrt(5));
  assert.equal(seedBand([...Array(20).fill(0), 10]), 10);
  close(seedBand(Array.from({ length: 32 }, (_, i) => i % 2)), 1.96 * Math.sqrt(16 / 31));
});

test("seed band wording respects optional confidence and method and the five-run cutoff", () => {
  const noise = { sample_count: 3, method: "student_t_95", confidence_pct: 95 };
  const { label, help } = seedNoiseText(noise);
  assert.equal(label, "95% seed noise band (N=3, advisory)");
  assert.match(help, /Empirical advisory threshold from 3 seed-only runs.*Student-t.*5\+ seed runs/);
  assert.doesNotMatch(seedNoiseText({ ...noise, sample_count: 5 }).help, /5\+/);
  const legacy = seedNoiseText({ sample_count: 4 });
  assert.equal(legacy.label, "Seed noise band (N=4, advisory)");
  assert.match(legacy.help, /5\+/);
  assert.doesNotMatch(legacy.help, /95%|Student-t/);
});

test("TRR distinguishes external signoff engines from built-in advisory checks", () => {
  const note = renderToStaticMarkup(createElement(TrustNote));
  assert.match(note, /External signoff engines.*OpenSTA, Magic\/KLayout, Netgen, Yosys LEC/);
  assert.match(note, /Built-in advisory pre-checks.*CDC\/RDC, SDC/);
});
