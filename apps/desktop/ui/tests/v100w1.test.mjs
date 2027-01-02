import { after, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "vite";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = name => vite.ssrLoadModule("/src/" + name + ".ts");
const { createBackendSwitcher } = await load("backendSwitch");
const { confirmAction } = await load("confirmAction");
const { leaveWarning, guardClose, createDockBack, closeNativePanel } = await load("windowSafety");
const { readSource, externalSource, diskText } = await load("sourceText");
const { jobProgress } = await load("jobStatus");

function dialogs(t) {
  const prompts = [];
  globalThis.window = { confirm: message => new Promise(resolve => prompts.push({ message, resolve })) };
  t.after(() => { delete globalThis.window; });
  return prompts;
}

test("backend changes wait for approval, ignore a second click and respect async cancellation", async t => {
  const prompts = dialogs(t);
  const change = createBackendSwitcher();
  const project = { id: "chip", backend_id: "orfs", pdk: "asap7", config: { clock_period_ns: 6 } };
  const libre = { id: "librelane", supported_pdks: ["sky130A"] };
  let current = project;
  async function switchBackend() {
    const next = await change(project, libre, confirmAction);
    if (next) current = next;
  }
  const cancelled = switchBackend();
  await switchBackend();
  assert.equal(prompts.length, 1);
  assert.equal(current, project);
  prompts.shift().resolve(false);
  await cancelled;
  assert.equal(current, project);
  const accepted = switchBackend();
  await Promise.resolve();
  assert.equal(current, project);
  prompts.shift().resolve(true);
  await accepted;
  assert.equal(current.backend_id, "librelane");
  assert.equal(current.config.CLOCK_PERIOD, 6);
});

test("Tauri uses a native warning and treats Cancel as false", async t => {
  const prompts = dialogs(t);
  const calls = [];
  window.__TAURI_INTERNALS__ = { async invoke(command, args) {
    calls.push({ command, args });
    return "Cancel";
  } };
  assert.equal(await confirmAction("Reset?"), false);
  assert.equal(calls.length, 1);
  const [{ command, args }] = calls;
  assert.equal(command, "plugin:dialog|message");
  assert.equal(args.message, "Reset?");
  assert.equal(args.title, "OpenHIGHWAY");
  assert.equal(args.kind, "warning");
  assert.equal(prompts.length, 0);
});

test("switch warnings name only active jobs and include both kinds of edits", () => {
  const jobs = jobProgress({ sweeps: [{ points: [] }, { cancelled: true }], mcRuns: [{ completed_trials: 1, total_trials: 5 }],
    tunes: [{ trials: [], max_trials: 5 }], regressions: [{ completed_tests: 3, total_tests: 4 }, { completed: true }] });
  assert.equal(jobs.length, 4);
  const message = leaveWarning("Switch projects", true, true, jobs);
  for (const name of ["unsaved project", "unsaved source", "Sweeping", "Monte Carlo", "Auto-Tuning", "Regression"])
    assert.ok(message.includes(name), message);
  for (const job of ["Flow", "LEC", "Dynamic Power"])
    assert.ok(leaveWarning("Close", false, false, [job]).includes(job));
  assert.equal(leaveWarning("Switch projects", false, false, []), "");
});

test("native close reads current risks, prevents immediately and destroys once after approval", async t => {
  const prompts = dialogs(t);
  let handler, prevented = 0, destroyed = 0, stopped = 0;
  const win = {
    async onCloseRequested(fn) { handler = fn; return () => stopped++; },
    async destroy() { destroyed++; },
  };
  const event = { preventDefault() { prevented++; } };
  let warning = "";
  const stop = guardClose(win, () => warning, assert.fail);
  await handler(event);
  assert.equal(prevented, 0);
  warning = leaveWarning("Close", false, true, []);
  const pending = handler(event);
  assert.equal(prevented, 1);
  await handler(event);
  assert.equal(prevented, 2);
  assert.equal(prompts.length, 1);
  assert.equal(destroyed, 0);
  prompts.shift().resolve(false);
  await pending;
  assert.equal(destroyed, 0);
  warning = leaveWarning("Close", false, false, ["Dynamic Power"]);
  const accepted = handler(event);
  assert.match(prompts[0].message, /Dynamic Power/);
  assert.equal(destroyed, 0);
  prompts.shift().resolve(true);
  await accepted;
  assert.equal(destroyed, 1);
  stop();
  await Promise.resolve();
  assert.equal(stopped, 1);
});

test("a close approval from a disposed workbench cannot destroy the next project", async t => {
  const prompts = dialogs(t);
  let handler;
  const stop = guardClose({ async onCloseRequested(fn) { handler = fn; return () => {}; }, destroy: assert.fail },
    () => "Close?", assert.fail);
  const pending = handler({ preventDefault() {} });
  stop();
  prompts.shift().resolve(true);
  await pending;
});

test("dock back sends once, quiesces, waits for WebKit and closes even when hide is denied", async () => {
  const order = [];
  const win = { async hide() { order.push("hide"); throw Error("denied"); }, async close() { order.push("close"); } };
  const dock = createDockBack();
  const start = performance.now();
  const run = () => dock(() => order.push("dock"), hidden => order.push(hidden), () => closeNativePanel(win));
  const pending = run();
  await run();
  assert.deepEqual(order, ["dock", true]);
  await pending;
  assert.ok(performance.now() - start >= 50);
  assert.deepEqual(order, ["dock", true, "hide", "close"]);
});

test("a failed dock restores the panel and allows retry", async () => {
  const dock = createDockBack();
  const modes = [];
  const run = close => dock(() => {}, hidden => modes.push(hidden), close);
  await assert.rejects(run(async () => { throw Error("failed"); }), /failed/);
  await run(async () => {});
  assert.deepEqual(modes, [true, false, true]);
});

for (const eol of ["\r\n", "\n"]) test((eol.length === 2 ? "CRLF" : "LF") + " open, external reload, edit and save", () => {
  const open = { ...readSource("a" + eol + "b" + eol), version: 1 };
  assert.equal(open.text, "a\nb\n");
  assert.equal(open.text, open.saved);
  assert.equal(externalSource(open, diskText(open)), open);
  const fresh = externalSource(open, "c" + eol + "d");
  assert.equal(fresh.version, 2);
  assert.equal(fresh.saved, "c\nd");
  assert.equal(fresh.text, fresh.saved);
  const edited = { ...fresh, text: "x\nc\nd" };
  assert.notEqual(edited.text, edited.saved);
  assert.equal(diskText(edited), ["x", "c", "d"].join(eol));
  assert.equal(externalSource(edited, "other"), undefined);
  const synced = externalSource(edited, diskText(edited));
  assert.equal(synced.text, synced.saved);
  assert.equal(synced.version, 2);
});

test("an EOL-only disk change preserves local edits without raising a conflict", () => {
  const edited = { ...readSource("a\nb"), text: "new\nb", version: 1 };
  const next = externalSource(edited, "a\r\nb");
  assert.equal(next.text, edited.text);
  assert.equal(next.saved, edited.saved);
  assert.equal(diskText(next), "new\r\nb");
});
