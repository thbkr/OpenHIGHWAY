"""v0.8.7 bounds, warnings, badges and default traces against a stubbed HTTP server.

Run after npm run build: python -B tests/v087hardening_browser.py. Names of cases select some of them.
"""
import copy
import sys

from playwright.sync_api import expect
from v033_browser import bodies, calls, project, responses, runs, stamp
from v035_browser import click, fit, popup, run_unsaved
from v084_browser import dialog
from v085_browser import Disk, load, main, start as open_chip
from v085ams_browser import Lab, chip, corner, netlist, record, reload, widths
from v086reliability_browser import waveform


def bounds(page, url):
    responses["/api/rtl/deep-scan"] = dict(engine="rust_fallback", cache_hit=False, duration_ms=1, warnings=[],
                                           report=dict(macro_instances=[], top_ports=[], detected_modules=[]))
    responses["/api/floorplan/validate"] = dict(valid=True, issues=[], macro_area_um2=0)
    plan = dict(die_area_um=[0, 0, 400, 400], core_area_um=[10, 10, 390, 390], placements=[], halos=[], io_pin_groups=[],
                snap_grid_um=.005)
    server = open_chip(page, url, dict(project, config={}, floorplan=plan))
    click(page, "Flow Config")
    die, core = page.get_by_label("Die Area", exact=True), page.get_by_label("Core Area", exact=True)
    expect(die).to_have_value("0 0 400 400")
    expect(core).to_have_value("10 10 390 390")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)

    # Digit by digit, as a user types. The core follows the final die and not the ones in between.
    die.click()
    page.keyboard.press("Control+a")
    page.keyboard.type("0 0 200 200")
    notice = page.locator(".core-notice").locator("visible=true")
    expect(notice).to_have_text("Core Area moved inside the new die: 10 10 190 190 (was 10 10 390 390).")
    expect(core).to_have_value("10 10 190 190")
    widths(page)
    die.press("Tab")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    saved = server.disk()["floorplan"]
    assert (saved["die_area_um"], saved["core_area_um"]) == ([0, 0, 200, 200], [10, 10, 190, 190]), saved

    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "Bounds")
    page.get_by_label("Die area", exact=True).fill("0 0 100 120")
    expect(page.get_by_label("Core area", exact=True)).to_have_value("10 10 90 110")
    expect(notice).to_contain_text("was 10 10 190 190")
    widths(page)
    click(page, "Apply bounds")
    click(page, "Flow Config")
    expect(die).to_have_value("0 0 100 120")
    expect(core).to_have_value("10 10 90 110")
    print("The effective core is visible and follows a smaller die, with a notice")


def quick_fix(page, url):
    server = open_chip(page, url, dict(project, config=dict(core_utilization=40)))
    label = "Set core utilization to 15%"

    def check(route):
        value = route.request.post_data_json["project"]["config"].get("core_utilization")
        calls.append(("/api/preflight", value))
        route.fulfill(json=dict(ready=True, issues=[] if value == 15 else [dict(
            code="small_design_utilization", severity="warning", title="Utilization too high", detail="PDN-0185",
            quick_fix=dict(id="util", label=label, description="Use a larger die",
                           action=dict(kind="set_config", key="core_utilization", value=15)))]))

    page.context.route("**/api/project/preflight", check)
    calls.clear()
    click(page, "Run to GDSII")
    click(dialog(page, "Preflight"), label)
    # The run that the user asked for goes on with the fixed setting.
    expect(page.locator("dialog[open]")).to_have_count(0)
    expect(page.locator("footer")).to_contain_text("Running")
    assert bodies("preflight") == [40, 15], bodies("preflight")
    assert [b["project"]["config"]["core_utilization"] for b in bodies("flow/run")] == [15]
    assert server.disk()["config"]["core_utilization"] == 15
    expect(page.locator("main")).to_contain_text(label)

    # Opened without a run, the dialog stays and reports the new state.
    server.send(event="run_started", run_id="live", graph=responses["/api/flow/plan"])
    server.send(event="run_finished", record=dict(copy.deepcopy(runs[1]), run_id="live"))
    server.external(config=dict(core_utilization=40))
    reload(page)
    calls.clear()
    page.locator(".file-button").click()
    click(page, "Preflight")
    box = dialog(page, "Preflight")
    click(box, label)
    expect(box).to_contain_text("Applied · " + label)
    expect(box).to_contain_text("Ready to run")
    expect(box.get_by_role("button", name=label)).to_have_count(0)
    assert not bodies("flow/run")
    widths(page)
    click(box, "Run Flow")
    expect(page.locator("footer")).to_contain_text("Running")
    print("A Preflight fix checks again and continues with the run")


def fingerprints(page, url):
    now = dict(sources_fingerprint="d1", analog_verify_fingerprint="a1", cosim_fingerprint="c1")
    value = chip("mixed_signal", source_files=[netlist, "core.v"], analog_setup=dict(layout_path="sources/analog/dac.gds", top_cell="dac4"))
    server = Lab(page, value, [record("r1", [corner("tt", 1.8)], sources_fingerprint="d1")])
    page.context.route("**/api/project/fingerprint", lambda r: r.fulfill(json=now))
    server.verify = dict(supported=True, cell_name="dac4", layout_path="sources/analog/dac.gds", passed=True, duration_ms=42,
                         drc=dict(supported=True, passed=True, violation_count=0, rules=[], detail="Clean"),
                         detail="Checked with Magic and Netgen", sources_fingerprint="a1")
    server.cosim = dict(succeeded=True, engine="ngspice", duration_ms=77, warnings=[], measurements={}, sources_fingerprint="c1")
    load(page, url)
    signoff, card = page.get_by_label("Analog Signoff"), page.get_by_label("Co-Simulation summary")
    result = page.get_by_label("Co-simulation result")
    stale = page.locator(".stale-badge").locator("visible=true")
    expect(signoff).to_contain_text("DRC · 0 violations")
    expect(card).to_contain_text("Succeeded")
    expect(stale).to_have_count(0)

    # Only the results whose inputs have changed are outdated.
    now.update(analog_verify_fingerprint="a2", cosim_fingerprint="c2")
    page.evaluate("window.dispatchEvent(new Event('focus'))")
    expect(signoff.locator(".stale-badge")).to_have_text("Outdated")
    expect(signoff.locator(".green")).to_have_count(0)
    expect(card.locator(".stale-badge")).to_have_text("Outdated")
    expect(stale).to_have_count(2)
    expect(page.locator(".navigator")).not_to_contain_text("Outdated")
    colour = stale.first.evaluate("e => getComputedStyle(e).color")
    assert colour == "rgb(255, 201, 112)", colour
    widths(page)
    child = popup(page, "PPA & Timing")
    expect(child.locator(".stale-badge")).to_have_count(2)
    for width in (520, 1120):
        fit(child, width)
    child.close()
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    expect(result.locator(".stale-badge")).to_have_text("Outdated")
    expect(result).to_contain_text("Run Co-Sim again")
    widths(page)

    now.update(sources_fingerprint="d2", analog_verify_fingerprint="a1", cosim_fingerprint="c1")
    page.evaluate("window.dispatchEvent(new Event('focus'))")
    expect(result.locator(".stale-badge")).to_have_count(0)
    click(page, "PVT Corners")
    expect(signoff.locator(".stale-badge")).to_have_count(0)
    expect(card.locator(".stale-badge")).to_have_count(0)
    expect(page.locator(".navigator")).to_contain_text("Outdated · inputs changed since latest run")

    # An older server has one fingerprint for everything.
    for key in ("analog_verify_fingerprint", "cosim_fingerprint"):
        del now[key]
    now["sources_fingerprint"] = "a1"
    page.evaluate("window.dispatchEvent(new Event('focus'))")
    expect(card.locator(".stale-badge")).to_have_text("Outdated")
    expect(signoff.locator(".stale-badge")).to_have_count(0)
    print("Runs, DRC/LVS and co-simulations go out of date by their own inputs")


def clock(page, url):
    text = "Configured clock port 'clk' was not found — timing metrics are unconstrained"
    digital = dict(synth_area_um2=523.75, wns_ns=0, tns_ns=0, fmax_mhz=812.5, utilization_pct=41, die_area_um2=900, total_power_mw=.2)
    responses["/api/flow/plan"]["nodes"] = [
        dict(id=i, group=group, kind=kind, label=label, status="pending", produced_artifacts=[], depends_on=[])
        for i, group, kind, label in (("synth", "Synthesis", "synthesis", "Synthesis"),
                                      ("finish", "Signoff & GDSII", "finishing", "Signoff"))]
    clean = dict(runs[0], label="Run to GDSII", metrics=dict(extra={}, analog_corners=[], digital=digital))
    bad = dict(clean, run_id="r2", metrics=dict(analog_corners=[], digital=dict(digital), extra=dict(clock_warning=text)))
    open_chip(page, url, history=[clean, bad])
    badges = page.locator(".metric .stale-badge")
    expect(badges).to_have_count(2)
    expect(page.locator(".metric").filter(has_text="WNS / TNS")).to_contain_text("Clock missing · Unconstrained")
    expect(page.locator(".metric").filter(has_text="Fmax")).to_contain_text("Clock missing · Unconstrained")
    expect(page.locator(".metric strong.green")).to_have_count(0)
    expect(page.locator(".unclocked")).to_have_text(text)
    expect(page.locator(".stage .succeeded_with_warnings")).to_have_count(1)
    expect(page.locator(".stage .succeeded")).to_have_count(1)
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")
    page.get_by_label("Review run").select_option("0")
    expect(badges).to_have_count(0)
    expect(page.locator(".unclocked")).to_have_count(0)

    # The server leaves the numbers out when no clock constrains them. The badges stay.
    for key in ("wns_ns", "tns_ns", "fmax_mhz"):
        del bad["metrics"]["digital"][key]
    responses["/api/project/open"]["runs"] = [clean, bad]
    reload(page)
    expect(badges).to_have_count(2)
    expect(page.locator(".metric").filter(has_text="Fmax").locator("strong")).to_have_text("— MHz")
    expect(page.locator(".stage .succeeded_with_warnings")).to_have_count(1)
    print("A run without a clock is amber in the navigator and beside its timing")


def sweep(page, url):
    server = Lab(page, chip(analog_setup=dict(analyses=[dict(kind="ac", points_per_decade=10, start_hz=1, stop_hz=1e9, output_node="v(sense)")])))
    server.files[netlist] = "* tb\nVdd vdd 0 1.8\nVss vss 0 0\nV1 bias 0 0.6\nVin in 0 0.9\nR1 in sense 1k\n.end"
    load(page, url)
    held = []
    page.context.route("**/api/files/read?**", lambda r: held.append(r))
    click(page, "Flow Config")
    setup = page.locator(".ade-setup")
    setup.get_by_role("checkbox", name="DC", exact=True).check()
    source = setup.get_by_label("Source", exact=True)
    expect(source).to_have_value("")
    page.wait_for_timeout(300)
    page.context.unroute("**/api/files/read?**")
    assert held
    for route in held:
        server.api(route)
    # The netlist arrives after the sweep was switched on.
    expect(source).to_have_value("Vin")
    source.fill("")
    page.wait_for_timeout(100)
    expect(source).to_have_value("")
    setup.get_by_role("checkbox", name="DC", exact=True).uncheck()
    setup.get_by_role("checkbox", name="DC", exact=True).check()
    expect(source).to_have_value("Vin")

    path = "outputs/dc.raw"
    waveform(path, [(f"v({name})", "voltage") for name in ("in", "vdd", "out", "sense")])
    for signal in responses["/api/waveform/info"]["signals"]:
        signal.update(scope="dc1", id="dc1." + signal["name"])
    click(page, "Waveforms")
    page.get_by_label("Waveform path").fill(path)
    page.get_by_label("Waveform path").press("Enter")
    expect(page.locator(".trace-row .signal-name")).to_have_text(["dc1.v(sense)"])
    print("A DC sweep starts with the input source and shows the output node")


def ports(page, url):
    value = chip("mixed_signal", source_files=[netlist, "core.v"])
    held, report = [], dict(report=dict(top_ports=[
        dict(name="clk", direction="input", width=1), dict(name="dac", direction="output", width=4)]))
    Lab(page, value)
    page.context.route("**/api/rtl/deep-scan", lambda r: held.append(r))
    load(page, url)
    page.wait_for_timeout(400)
    assert len(held) == 1, "The scan starts with the project"
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    panel = page.locator(".cosim")
    cue = panel.locator(".port-scan")
    expect(cue).to_have_text("Scanning RTL ports…")
    widths(page)
    port, width, direction = (panel.get_by_label(name, exact=True) for name in ("Port", "Width", "Direction"))
    port.fill("dac")
    expect(width).to_have_value("1")
    held.pop().fulfill(json=report)
    expect(width).to_have_value("4")
    expect(direction).to_have_value("digital_to_analog")
    expect(cue).to_have_text("Direction and width set from RTL · dac")
    widths(page)

    # The user has the last word.
    width.fill("1")
    direction.select_option("analog_to_digital")
    click(page, "Waveform Viewer")
    click(page, "Co-Simulation")
    page.wait_for_timeout(400)
    expect(width).to_have_value("1")
    assert not held

    # A saved project with such a row is not changed until the page is in view.
    page.on("dialog", lambda d: d.accept())
    reload(page)
    page.wait_for_timeout(400)
    held.pop().fulfill(json=report)
    page.wait_for_timeout(200)
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    print("RTL ports are scanned when the project opens and complete rows that were typed earlier")


def netlist_age(page, url):
    text = "Stale netlist: RTL sources were modified after 'outputs/synth.v' was generated — re-run Synthesis/PnR."
    waveform("outputs/gate.vcd", [("clk", "wire")])
    result = dict(succeeded=True, waveform_path="outputs/gate.vcd", duration_ms=42, simulator_used="iverilog", stdout="", stderr="",
                  sim_mode_used="post_synth", stale_netlist=True, warnings=[text])
    responses["/api/sim/rtl"] = result
    open_chip(page, url)
    click(page, "Waveforms")
    bar = page.locator(".sim-runner")
    click(bar, "Run")
    warned = bar.get_by_label("Simulation warnings")
    expect(warned.locator(".stale-badge")).to_have_text("Outdated netlist")
    expect(warned).to_contain_text(text)
    expect(bar).to_contain_text("Passed with warnings · 42 ms")
    expect(bar.locator(".green")).to_have_count(0)
    widths(page)
    click(bar, "Configure")
    box = page.get_by_role("dialog")
    expect(box.get_by_label("Simulation warnings")).to_contain_text(text)
    expect(box.locator(".actions .green")).to_have_count(0)
    widths(page)
    page.keyboard.press("Escape")
    result.update(stale_netlist=False, warnings=[])
    click(bar, "Re-run")
    expect(bar.locator("small.green")).to_contain_text("Post-Synth · iverilog · 42 ms")
    expect(warned).to_have_count(0)
    print("A pass on an outdated netlist is amber and says why")


def histogram(page, url):
    bins = [dict(low=65.8 + i * .06, high=65.86 + i * .06, count=n, pass_count=n) for i, n in enumerate([2, 4, 9, 14, 17, 15, 11, 5, 2, 1])]
    stat = dict(name="dc_gain_db", unit="dB", mean=66.08, std_dev=.12, min=65.8, max=66.4, p05=65.9, median=66.1, p95=66.3,
                sigma3_low=65.72, sigma3_high=66.44, sample_count=80, yield_pct=100, passed_count=80, bins=bins, limit_min=60)
    tight = dict(stat, name="tight", limit_min=65.75, limit_max=66.5)
    skewed = dict(stat, name="outlier", limit_min=None, limit_max=70, sigma3_low=66.0, sigma3_high=66.05, mean=66.02)
    run = dict(mc_id="mc1", project_id="mychip", started_at=stamp, corner="tt", mode="both", completed_trials=80, total_trials=80,
               overall_yield_pct=100, completed=True, cancelled=False, seed=1, stats=[stat, tight, skewed],
               trials=[dict(index=i, seed=i, succeeded=True, passed=True, measurements={}) for i in range(80)])
    server = Lab(page, chip())
    responses["/api/analog/monte-carlo"] = [run]
    load(page, url)
    click(page, "Sweep")
    click(page, "Monte Carlo")
    chart = page.locator(".ade-hist")
    expect(page.locator(".limit-left")).to_have_text("← Spec ≥ 60 dB (+5.8 dB margin)")
    share = """svg => { const all = [...svg.querySelectorAll('g[role=button]')].map(g => g.getBoundingClientRect());
      return (all.at(-1).right - all[0].left) / svg.getScreenCTM().a / 600; }"""
    assert chart.evaluate(share) > .6, chart.evaluate(share)
    overlaps = """svg => { const all = [...svg.querySelectorAll('text')].map(t => [t.textContent, t.getBoundingClientRect()]);
      const box = svg.getBoundingClientRect();
      return all.flatMap(([a, r], i) => [
        ...all.slice(i + 1).filter(([, q]) => r.left < q.right && q.left < r.right && r.top < q.bottom && q.top < r.bottom).map(([b]) => a + '/' + b),
        ...(r.left < box.left - 1 || r.right > box.right + 1 || r.top < box.top - 1 ? [a + ' is cut off'] : [])]); }"""
    for name, edges in (("dc_gain_db", 1), ("tight", 0), ("outlier", 1)):
        page.get_by_label("Measured spec").select_option(name)
        expect(chart.locator("text").filter(has_text="σ")).to_have_count(2)
        expect(page.locator(".limit-edges span")).to_have_count(edges)
        for width in (900, 1366, 1600):
            fit(page, width)
            assert not chart.evaluate(overlaps), (name, width, chart.evaluate(overlaps))
    expect(page.locator(".limit-right")).to_have_text("Spec ≤ 70 dB (+3.6 dB margin) →")
    print("The histogram fills its width, far limits stand at the edge and labels never overlap")


def nominal(page, url):
    server = Lab(page, chip(config=dict(corners="ss_125c,tt_25c,ff_m40c")))
    load(page, url)
    click(page, "PVT Corners")
    click(page, "Run PVT")
    expect(page.locator("footer")).to_contain_text("Running")
    path = ".openhighway-work/mychip/sim_{}/ac.raw"
    waveform(path.format("tt_25c"), [("v(in)", "voltage"), ("v(out)", "voltage")])
    responses["/api/waveforms/mychip"] = [
        dict(path=path.format(name), label=name, format="spice_raw", size_bytes=9, modified_at="2030-01-01T00:00:00Z")
        for name in ("ss_125c", "tt_25c", "ff_m40c")]
    server.send(event="run_started", run_id="live", graph=responses["/api/flow/plan"])
    done = record("live", [corner(name, 1.8) for name in ("ss_125c", "tt_25c", "ff_m40c")])
    server.send(event="run_finished", record=done)
    expect(page.get_by_label("PVT corner matrix")).to_be_visible()
    click(page, "Waveforms")
    expect(page.get_by_label("Waveform", exact=True)).to_have_value(path.format("tt_25c"))
    expect(page.locator(".trace-row").first).to_be_visible()
    widths(page)

    # A choice of the user stays for this run and for a refresh of the page state.
    page.get_by_label("Waveform", exact=True).select_option(path.format("ss_125c"))
    click(page, "PVT Corners")
    click(page, "Waveforms")
    expect(page.get_by_label("Waveform", exact=True)).to_have_value(path.format("ss_125c"))
    print("The nominal corner is open in Waveforms when a PVT run ends")


def warnings(page, url):
    lines = [f"[WARNING ODB-0220] LEF58_SPACING of met{i % 5} is not supported" for i in range(600)]
    lines += [f"[WARNING RSZ-0062] Unable to repair all setup violations on net n{i}." for i in range(5)]
    Disk(page)
    page.context.route("**/api/**/r2/logs", lambda r: r.fulfill(json=[
        dict(timestamp=stamp, seq=i, severity="warning", node_id="place", text=text) for i, text in enumerate(lines)]))
    load(page, url)
    dock = page.locator(".dock-head")
    dock.get_by_role("button", name="Diagnostics").click()
    summary = page.get_by_label("Log warning summary")
    expect(summary).to_contain_text("605 warnings in the log")
    expect(summary).to_contain_text("1 kind to review (5 lines)")
    expect(summary).to_contain_text("600 routine PDK and tool warnings")
    expect(summary).to_contain_text("5× place · [WARNING RSZ-0062]")
    expect(summary.get_by_text("[WARNING ODB-0220]")).to_be_hidden()
    widths(page)
    summary.locator("summary").click()
    expect(summary.get_by_text("[WARNING ODB-0220]")).to_be_visible()
    widths(page)
    click(summary, "Open Warnings (605)")
    kinds = page.get_by_role("group", name="Kinds of warnings")
    expect(kinds.get_by_role("button")).to_have_text(["All 605", "To review 5", "Routine 600"])
    kinds.get_by_role("button", name="To review").click()
    expect(page.locator(".logs .log")).to_have_count(5)
    widths(page)

    # Routine warnings alone need no attention.
    del lines[600:]
    reload(page)
    dock.get_by_role("button", name="Diagnostics").click()
    expect(summary).to_contain_text("Only routine PDK and tool warnings")
    expect(summary.locator(".amber")).to_have_count(0)

    # A server that summarizes the warnings itself has the only word.
    responses["/api/diagnostics/analyze"] = dict(diagnostics=[dict(
        id="w", rule_id="flow.warning_summary", severity="info", title="None of the 600 warnings is about the design",
        summary="600 routine\nLEF: 600", quick_fixes=[])])
    reload(page)
    dock.get_by_role("button", name="Diagnostics").click()
    expect(page.locator(".fix-list")).to_contain_text("None of the 600 warnings is about the design")
    expect(summary).to_have_count(0)
    widths(page)
    click(page.locator(".fix-list"), "Open Warnings")
    expect(kinds).to_be_visible()
    print("Hundreds of warnings are grouped, and those about the design come first")


def mixed_traces(page, url):
    path = "outputs/cosim.raw"
    server = Lab(page, chip("mixed_signal", source_files=[netlist, "core.v"]))
    server.cosim = dict(succeeded=True, engine="ngspice", duration_ms=42, waveform_path=path, digital_signals=["clk", "dac"])
    waveform(path, [(f"i(v{i})", "current") for i in range(8)] + [("v(out)", "voltage")] +
             [(name, "wire") for name in ("clk", "done", "result", "dac_0", "dac_1", "dac_2", "dac_3")])
    load(page, url)
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    click(page, "Open Synchronized Waveform")
    traces = page.locator(".trace-row .signal-name")
    expect(traces).to_have_text(["top." + name for name in ("clk", "dac_0", "dac_1", "dac_2", "dac_3", "result", "done", "v(out)")])
    widths(page)
    print("Co-Sim opens with every bit of the small bridge bus")


cases = (bounds, quick_fix, fingerprints, clock, sweep, ports, netlist_age, histogram, nominal, warnings, mixed_traces)

if __name__ == "__main__":
    main([case for case in cases if len(sys.argv) < 2 or case.__name__ in sys.argv[1:]])
