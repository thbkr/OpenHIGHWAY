import { technicalInput } from "./desktopInput";
import { modes } from "./regressionModel";
import { Regression, type RegressionProps } from "./Regression";
import { JobNotice, isCancelled, jobFailure, recoverJob } from "./JobNotice";
import { useEffect, useRef, useState, type RefObject } from "react";
import { Play, RotateCw, Settings, Square } from "lucide-react";
import type { LogLine, ProjectManifest, RtlSimResult, SimProfile, TestbenchInfo } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import type { SourceLocation } from "./Sources";
import { isPackageOrHeader, pathKey, simSettings, simulationErrors, simulationRequest, sourceLinks, withProfile } from "./hdl";
import { Modal } from "./Modal";
import { useRunGuard } from "./SaveGuard";
import { SimWarnings, simWarnings } from "./Verification";
import { projectScope } from "./projectFile";

export type RunnerProps = {
  client: OpenHighwayClient;
  project: ProjectManifest;
  projectPath: string;
  locked: boolean;
  /** A sweep, tuning run, Monte Carlo analysis or regression is running. */
  jobsActive: boolean;
  busyChanged: (value: boolean) => void;
  save: (profiles: SimProfile[]) => Promise<void>;
  stream: RefObject<((lines: LogLine[]) => void) | null>;
  jump: (location: SourceLocation) => void;
};


type SettingsState = ReturnType<typeof simSettings>;

function Console({ text, files, jump }: Pick<RunnerProps, "jump"> & { text: string; files: string[] }) {
  const element = useRef<HTMLPreElement>(null);
  useEffect(() => {
    if (element.current) element.current.scrollTop = element.current.scrollHeight;
  }, [text]);
  let offset = 0;
  const parts = sourceLinks(text, files).map(link => {
    const before = text.slice(offset, link.index);
    offset = link.index + link.text.length;
    return <span key={link.index}>{before}<button type="button" onClick={() => jump(link)}>{link.text}</button></span>;
  });
  return <pre className="sim-console" role="log" ref={element}>{parts}{text.slice(offset) || (!text && "Ready for simulation.")}</pre>;
}

export function SimulationRunner({ client, project, projectPath, locked, jobsActive, busyChanged, stream, save, jump, open, active,
  suite, toggle, regressions, merge, connected }: RunnerProps & RegressionProps & {
  suite: boolean;
  toggle: () => void;
  active: boolean;
  open: (id: string, bench: string) => void;
}) {
  const guard = useRunGuard();
  const [benches, setBenches] = useState<TestbenchInfo[]>([]);
  const [files, setFiles] = useState<string[]>([]);
  const [loading, setLoading] = useState(true);
  const [config, configure] = useState(false);
  const [settings, setSettings] = useState(() => simSettings(project, ""));
  const [clean, setClean] = useState(false);
  const [result, setResult] = useState<RtlSimResult>();
  const [running, setRunning] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [notice, setNotice] = useState<JobNotice>({});
  const [error, fail] = useState("");
  const [logs, setLogs] = useState("");
  const { path, simulator, mode, build, args, top, design, extras } = settings;
  const bench = benches.find(tb => tb.path === path);
  const patch = (value: Partial<SettingsState>) => setSettings(old => ({ ...old, ...value }));

  useEffect(() => {
    let active = true;
    setLoading(true);
    client.inspectTestbenches({ project }).then(({ testbenches }) => {
      if (!active) return;
      const sorted = [...testbenches].sort((a, b) => +a.is_legacy - +b.is_legacy ||
        +(b.target_dut === project.top_module) - +(a.target_dut === project.top_module));
      setBenches(sorted);
      setSettings(prev => {
        const tb = sorted.find(t => t.path === prev.path) ?? sorted[0];
        const file = tb?.path ?? project.sim_profiles?.[0]?.testbench_file ?? "";
        return simSettings(project, file, tb);
      });
    }, e => { if (active) fail(String(e)); }).finally(() => { if (active) setLoading(false); });
    client.listWorkspaceTree().then(entries => {
      if (!active) return;
      // Files of another project in this workspace are not candidates, unless this project lists them.
      const { has } = projectScope(projectPath, entries);
      const listed = new Set([...project.source_files, ...(project.sim_files ?? [])]);
      setFiles(entries.filter(e => !e.is_dir && /\.s?v$/i.test(e.path) && (has(e.path) || listed.has(e.path))).map(e => e.path));
    }, () => { /* Manual paths and inspector recommendations remain available. */ });
    return () => { active = false; };
  }, [client, project.id, projectPath, project.source_files, project.sim_files, project.top_module]);

  function choose(file: string, chip?: string) {
    const next = file === path ? settings : simSettings(project, file, benches.find(t => t.path === file));
    const arg = "+" + chip;
    setSettings(chip && !next.args.split(/\s+/).some(v => v.split("=")[0] === arg)
      ? { ...next, args: [next.args.trim(), arg].filter(Boolean).join(" ") } : next);
    if (file !== path) {
      setResult(undefined);
      setClean(false);
      setLogs("");
    }
    fail("");
  }

  // Preserve profile order even after deselecting and rechecking an earlier file.
  const saved = project.sim_profiles?.find(p => pathKey(p.testbench_file) === pathKey(path));
  const recommended = bench?.recommended_sources ?? [];
  const helpers = bench?.recommended_helpers ?? [];
  const used = new Set([pathKey(path.trim())]);
  const unique = (paths: string[]) => paths.filter(file => {
    const key = pathKey(file);
    if (used.has(key)) return false;
    used.add(key);
    return true;
  });
  const helperKeys = new Set([...helpers, ...extras].map(pathKey));
  const rtl = unique([...(saved?.source_files_override ?? []), ...recommended, ...project.source_files, ...design]
    .filter(f => !helperKeys.has(pathKey(f))));
  benches.forEach(tb => { if (!helperKeys.has(pathKey(tb.path))) used.add(pathKey(tb.path)); });
  const candidates = unique([...(saved?.extra_sources ?? []), ...helpers, ...(project.sim_files ?? []), ...extras, ...files]);
  function checked(paths: string[], selection: string[]) {
    const keys = new Set(selection.map(pathKey));
    return paths.filter(p => keys.has(pathKey(p)));
  }
  const checkedExtras = checked(candidates, extras);
  const checkedDesign = checked(rtl, design);
  const request = {
    ...simulationRequest(project, simulator, path, top, args, checkedExtras, checkedDesign),
    sim_mode: mode, build_profile: build, clean_build: clean,
  };
  const { topError, argsError } = simulationErrors(request);
  const invalid = topError || argsError;
  const regressing = regressions.some(r => !r.completed && !r.cancelled);
  const disabled = locked || regressing || running || loading || stopping;

  useEffect(() => () => { stream.current = null; }, [stream]);
  async function run() {
    if (invalid || disabled || !request.testbench_file) return;
    setNotice({});
    setRunning(true);
    busyChanged(true);
    setLogs("");
    fail("");
    setResult(undefined);
    // The executor streams the same cancellation that the response reports.
    stream.current = lines => setLogs(prev => (prev + lines
      .filter(l => l.severity !== "error" || !isCancelled(l.text))
      .map(l => l.text + "\n").join("")).slice(-100000));
    const profiles = withProfile(project, request);
    const saving = save(profiles).catch(e => fail("Profile not saved to disk. " + String(e)));
    try {
      const response = await client.runRtlSim({ ...request, project: { ...project, sim_profiles: profiles } });
      if (isCancelled(response)) {
        setNotice({ status: "cancelled" });
        return;
      }
      setResult(response);
      const reason = response.error || (!response.succeeded ? "Simulation failed." :
        !response.waveform_path ? "No waveform generated. Check $dumpfile and $dumpvars." : "");
      const output = [reason, response.stderr, response.stdout].filter(Boolean).join("\n");
      if (output) setLogs(prev => [prev.trimEnd(), output].filter(Boolean).join("\n"));
      if (response.waveform_path && (response.succeeded || /\.(vcd|fst)$/i.test(response.waveform_path))) {
        configure(false);
        open(response.waveform_path, request.testbench_file);
      } else configure(true);
    } catch (e) {
      const outcome = jobFailure(e);
      setNotice(outcome);
      if (outcome.error) setLogs(prev => prev + "\n" + outcome.error);
      if (outcome.status !== "cancelled") configure(true);
    } finally {
      stream.current = null;
      await saving;
      busyChanged(false);
      setRunning(false);
      setStopping(false);
    }
  }
  async function cancel() {
    setStopping(true);
    if (notice.status === "conflict") {
      setNotice(await recoverJob(() => client.cancelRtlSim(project.id)));
      setStopping(false);
      return;
    }
    try {
      const { cancelled } = await client.cancelRtlSim(project.id);
      if (!cancelled) setStopping(false);
    } catch (e) { fail(String(e)); setStopping(false); }
  }
  const feedback = <JobNotice {...notice} job="RTL simulation" stopping={stopping} cancel={cancel} />;
  const action = (inline: boolean) => running
    ? <button type="button" className="cancel" disabled={stopping} onClick={cancel}><Square />{stopping ? "Cancelling…" : "Cancel"}</button>
    : <button type="button" className="primary" disabled={disabled || !!invalid || !path.trim()}
      title={regressing ? "Available after the regression finishes" : undefined} onClick={() => guard("The simulation", () => void run())}>
        {result ? <RotateCw /> : <Play />}{inline ? result ? "Re-run" : "Run" : "Run simulation"}
      </button>;
  const modePicker = <select aria-label="SimMode" value={mode} disabled={running || (suite && jobsActive)}
    onChange={e => patch({ mode: e.target.value as SettingsState["mode"] })}>
    {Object.entries(modes).map(([key, name]) => <option value={key} key={key}>{name}</option>)}
  </select>;
  const plusargs = <input {...technicalInput} aria-label="Plusargs" placeholder="Plusargs · +TRACE" disabled={running} value={args}
    aria-invalid={!!argsError} onChange={e => patch({ args: e.target.value })} />;
  const warned = !!result && simWarnings(result).texts.length > 0;
  const status = result && <small className={!result.succeeded ? "red" : warned ? "amber" : "green"}>
    {modes[result.sim_mode_used ?? request.sim_mode]} · {result.simulator_used} · {result.cache_hit && "Cached build · "}
    {!result.succeeded ? "Failed · " : warned && "Passed with warnings · "}{result.duration_ms} ms
  </small>;
  const warnings = result && <SimWarnings result={result} />;

  function checklist(paths: string[], group: "design" | "extras") {
    const selected = group === "design" ? checkedDesign : checkedExtras;
    return paths.map(file => <label key={file}>
      <input type="checkbox" checked={selected.includes(file)} onChange={e =>
        patch({ [group]: paths.filter(p => p === file ? e.target.checked : selected.includes(p)) })} />
      <span><b>{group === "extras" ? "Helper" : isPackageOrHeader(file) ? "Package / header" : "RTL"}</b> {file}</span>
    </label>);
  }
  return <>
    <div className="strip sim-runner">
      <select aria-label="Active testbench" title={path} value={path} disabled={loading || running} onChange={e => choose(e.target.value)}>
        {!path && <option value="">{loading ? "Inspecting…" : "Select testbench"}</option>}
        {path && !bench && <option>{path}</option>}
        {benches.map(tb => <option key={tb.path} value={tb.path}>{tb.path}{tb.is_legacy && " · legacy"}</option>)}
      </select>
      {modePicker}{plusargs}
      <div className="actions">{action(true)}</div>
      <button onClick={() => configure(true)}><Settings />Configure</button>
      <button aria-pressed={suite} className="purple" onClick={toggle}>Regression &amp; Coverage</button>
      {status}
      {running && <small className="sim-progress" role="status">{logs.trim().split("\n").at(-1) || "Running simulation…"}</small>}
      {!config && warnings}
      {!config && feedback}
      {!config && (error || invalid) && <small className="red" role="alert">{error || invalid}</small>}
    </div>
    <Regression {...{ mode, suite, client, project, locked, jobsActive, jump, benches, loading, open, regressions, merge, connected }} />
    {config && active && <Modal title="Configure Simulation" close={() => configure(false)}>
      <div className="sim-setup">
        <fieldset disabled={running || loading} className="sim-inputs">
          <fieldset className="testbenches">
            <legend>Testbenches</legend>
            {!benches.length && <small>{loading ? "Inspecting…" : "Enter a workspace path below."}</small>}
            {benches.map(tb => <div key={tb.path} className={tb.is_legacy ? "legacy" : ""}>
              <button type="button" aria-pressed={tb.path === path} onClick={() => choose(tb.path)}>
                <code>{tb.path}</code>
                <span className="dut" title="Target DUT">→ {tb.target_dut || "Unknown DUT"}</span>
                {tb.is_legacy && <span>legacy</span>}
                {tb.has_dumpfile && <span className="green">$dumpfile</span>}
              </button>
              {tb.detected_plusargs.map(arg => <button key={arg} className="plusarg" type="button"
                onClick={() => choose(tb.path, arg)}>+{arg}</button>)}
            </div>)}
          </fieldset>
          <label>Workspace path<input {...technicalInput} list="sim-files" value={path} onChange={e => choose(e.target.value)} /></label>
          <datalist id="sim-files">{files.map(f => <option key={f} value={f} />)}</datalist>
          <div className="project-options">
            <label>Simulator<select value={simulator} onChange={e => patch({ simulator: e.target.value as SettingsState["simulator"] })}>
              {["auto", "iverilog", "verilator"].map(s => <option key={s}>{s}</option>)}
            </select></label>
            <label>Simulation mode{modePicker}</label>
            <label>Build profile<select value={build} onChange={e => patch({ build: e.target.value as SettingsState["build"] })}>
              <option value="fast_debug">Fast Debug -O0</option><option value="fast_run">Fast Run -O3</option>
            </select></label>
            <label>Top module<input {...technicalInput} value={top} placeholder={bench?.top_module || "Auto"} onChange={e => patch({ top: e.target.value })} /></label>
          </div>
          <label>Plusargs{plusargs}</label>
          <label className="inline-check"><input type="checkbox" checked={clean} onChange={e => setClean(e.target.checked)} />Clean Build</label>
        </fieldset>
        <section>
          <fieldset className="sim-extras" disabled={running || loading}>
            <legend>Compile Sources Checklist</legend>
            <button type="button" className="auto-dut" disabled={!bench}
              onClick={() => patch({ design: recommended, extras: helpers })}>Auto-select DUT files</button>
            {mode !== "rtl" && <small>Gate netlist and cell models replace design RTL. Packages, helpers and TB remain.</small>}
            <div>
              {checklist(rtl, "design")}
              {checklist(candidates, "extras")}
              {path && <label><input type="checkbox" checked disabled /><span><b>TB</b> {path}</span></label>}
            </div>
          </fieldset>
          <h3>Live / Error Console</h3>
          <Console text={logs} files={[...design, ...extras, path]} jump={location => { configure(false); jump(location); }} />
        </section>
      </div>
      {warnings}
      {feedback}
      {(error || invalid) && <div className="error" role="alert">{error || invalid}</div>}
      <div className="actions">{status}{action(false)}</div>
    </Modal>}
  </>;
}
