import { useEffect, useState } from "react";
import { Play, Square } from "lucide-react";
import type { CoverageSummary, RegressionRecord, SimMode, TestbenchInfo } from "./contracts/protocol";
import type { RunnerProps } from "./SimulationRunner";
import { Badge, DigitalTable } from "./DigitalTable";
import { useRunGuard } from "./SaveGuard";
import { modes, regressionTests } from "./regressionModel";

export type RegressionProps = {
  regressions: RegressionRecord[];
  merge: (runs: RegressionRecord[]) => void;
  connected: boolean;
};

const percent = (value: number) => value.toFixed(1) + "%";

function Coverage({ coverage, jump }: Pick<RunnerProps, "jump"> & { coverage: CoverageSummary }) {
  const metrics = [
    ["Line", coverage.line_coverage_pct, coverage.total_lines_hit, coverage.total_lines],
    ["Toggle", coverage.toggle_coverage_pct, coverage.total_toggles_hit, coverage.total_toggles],
  ] as const;
  return <section className="panel">
    <h3 className="panel-title">Code Coverage</h3>
    {coverage.warning && <p className="amber">{coverage.warning}</p>}
    <div className="coverage-bars">
      {metrics.map(([label, value, hit, total]) => <div key={label}>
        <div className="digital-row">{label} <strong>{total ? percent(value) : "—"}</strong>
          <small className="push">{hit} / {total}</small></div>
        <progress aria-label={label + " coverage"} value={value} max={100} />
      </div>)}
    </div>
    <DigitalTable title="File coverage" columns={["File", "Line %", "Toggle %", "Uncovered Lines"]}
      rows={coverage.files.map(f => [f.file_path, f.lines_total ? percent(f.line_pct) : "—",
        f.toggles_total ? percent(f.toggle_pct) : "—", f.uncovered_lines?.length ?
          <div className="uncovered">{f.uncovered_lines.map(line => <button key={line}
            title={f.file_path + ":" + line} onClick={() => jump({ path: f.file_path, line })}>{line}</button>)}</div> : "—"])} />
  </section>;
}

function status(run: RegressionRecord) {
  return run.cancelled ? "Cancelled" : !run.completed ? "Running" : run.failed_tests ? "Fail" : "Pass";
}

type Props = RegressionProps & Pick<RunnerProps, "client" | "project" | "locked" | "jobsActive" | "jump"> & {
  suite: boolean;
  mode: SimMode;
  benches: TestbenchInfo[];
  loading: boolean;
  open: (path: string, bench: string) => void;
};

export function Regression({ mode, suite, client, project, locked, jobsActive, jump, benches, loading, open, regressions, merge, connected }: Props) {
  const guard = useRunGuard();
  const [excluded, exclude] = useState<string[]>([]);
  const [coverage, collect] = useState(false);
  const [jobs, setJobs] = useState("2");
  const [selected, select] = useState("");
  const [pending, setPending] = useState(false);
  const [error, fail] = useState("");
  const [historyError, historyFail] = useState("");
  const tests = regressionTests(project, benches, mode);
  const enabled = tests.filter(t => !excluded.includes(t.testbench_file));
  const active = regressions.find(run => !run.completed);
  const current = active ?? regressions.find(run => run.reg_id === selected) ?? regressions[0];
  const busy = pending || !!active;

  useEffect(() => {
    if (!suite) return;
    let valid = true;
    client.listRtlRegressions(project.id).then(data => {
      if (valid) { merge(data); historyFail(""); }
    }, e => { if (valid) historyFail(String(e)); });
    return () => { valid = false; };
  }, [suite, client, project.id, connected, merge]);

  async function run() {
    setPending(true);
    fail("");
    try {
      const record = active ? await client.cancelRtlRegression(active.reg_id)
        : await client.startRtlRegression({ project, tests: enabled, collect_coverage: coverage, max_parallel: Number(jobs) });
      select(record.reg_id);
      merge([record]);
    } catch (e) { fail(String(e)); }
    finally { setPending(false); }
  }

  if (!suite) return null;
  return <div className="regression">
    <section className="panel">
      <h3 className="panel-title">Testbenches <small>{enabled.length} / {tests.length} selected</small></h3>
      <fieldset className="tb-list" disabled={busy || loading}>
        {tests.map(t => <label key={t.testbench_file}>
          <input type="checkbox" checked={!excluded.includes(t.testbench_file)}
            onChange={e => exclude(e.target.checked ? excluded.filter(f => f !== t.testbench_file) : [...excluded, t.testbench_file])} />
          <code>{t.testbench_file}</code><small>{modes[mode]} · {t.simulator}</small>
        </label>)}
        {!tests.length && <small>{loading ? "Inspecting…" : "Add simulation paths in Sources or save a simulation profile."}</small>}
      </fieldset>
      <div className="digital-row">
        <label><input type="checkbox" disabled={busy} checked={coverage} onChange={e => collect(e.target.checked)} />
          Collect Coverage (Verilator)</label>
        <label>Parallel Jobs<input type="number" min={1} max={16} step={1} value={jobs}
          disabled={busy} onChange={e => setJobs(e.target.value)} /></label>
        {active ? <button className="cancel push" disabled={pending} onClick={run}><Square />Cancel</button>
          : <button className="primary push" onClick={() => guard("The regression", () => void run())} disabled={locked || jobsActive || pending || loading || !enabled.length ||
            !Number.isInteger(+jobs) || +jobs < 1 || +jobs > 16}><Play />Run Regression</button>}
      </div>
    </section>
    {(error || historyError) && <div className="error" role="alert">{error || historyError}</div>}
    {current && <section className="panel">
      <div className="digital-row">
        <label>Regression history
          <select value={current.reg_id} onChange={e => select(e.target.value)} disabled={busy}>
            {regressions.map(r => <option key={r.reg_id} value={r.reg_id}>
              {new Date(r.started_at).toLocaleString()} · {status(r)} · {r.reg_id}
            </option>)}
          </select>
        </label>
        <Badge status={status(current)} />
        <span role="status">{current.completed_tests} / {current.total_tests} completed</span>
        <small>{current.passed_tests} passed · {current.failed_tests} failed</small>
        {!current.completed && <progress max={current.total_tests} value={current.completed_tests} aria-label="Regression progress" />}
      </div>
      <DigitalTable title="Testbench results" columns={["Testbench", "Status", "Simulator", "Duration", "Error", "Waveform"]}
        rows={current.results.map(r => [r.testbench_file, <Badge status={r.status} />, r.simulator_used,
          r.duration_ms == null ? "—" : r.duration_ms + " ms", r.error || "—",
          r.waveform_path && <button className="purple push" onClick={() => open(r.waveform_path!, r.testbench_file)}>Open Waveform</button>])} />
    </section>}
    {current?.coverage && <Coverage coverage={current.coverage} jump={jump} />}
    {current?.completed && current.collect_coverage && !current.coverage && !current.cancelled &&
      <small>No coverage reported. Check the simulator and test outcomes.</small>}
  </div>;
}
