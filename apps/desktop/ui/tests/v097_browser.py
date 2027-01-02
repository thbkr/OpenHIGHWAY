"""v0.9.7 desktop safety and engineering checks. Run after npm run build."""
import math
import sys

from playwright.sync_api import expect
from v033_browser import project, responses, runs, stamp, tb
from v035_browser import click
from v085_browser import Disk, load, main
from v085ams_browser import Lab, chip
from v086reliability_browser import waveform
from v090tools_browser import native_tools
from v100w1_browser import native_bridge, prompt
from v100w3_browser import widths


def native(page, url):
    native_bridge(page)
    page.goto(url)
    page.locator(".recents button").click()
    expect(page.get_by_role("button", name="Run to GDSII", exact=True)).to_be_enabled()
    page.wait_for_function("typeof requestClose === 'function' && !!listeners['app-event']")
    page.evaluate("""() => {
      window.quit = () => listeners['openhighway://quit-requested']({});
      listeners['app-event']({payload:{event:'run_started', run_id:'live', graph:fixture.plan_flow}});
    }""")
    expect(page.get_by_label("Backend", exact=True)).to_be_disabled()
    page.evaluate("void quit(); void quit(); void requestClose()")
    prompt(page, "will cancel running jobs: Flow")
    page.evaluate("reply('Cancel')")
    page.evaluate("""() => {
      fixture.take_launch_project = 'designs/other.ohw';
      listeners['launch-project']({});
    }""")
    action = page.get_by_role("button", name="Open other.ohw")
    expect(action).to_be_disabled()
    page.evaluate("""record => {
      fixture.take_launch_project = null;
      listeners['app-event']({payload:{event:'run_finished', record}});
    }""", dict(runs[-1], run_id="live"))
    expect(action).to_be_enabled()
    expect(page.locator(".file-button")).to_have_attribute("title", "designs/mychip.ohw")
    click(page, "Dismiss open request")
    click(page, "Flow Config")
    page.locator("#project-name").fill("Draft")
    page.evaluate("void quit()")
    prompt(page, "unsaved project changes")
    assert page.evaluate("quitCount + destroyed") == 0
    page.evaluate("reply('Ok')")
    page.wait_for_function("quitCount === 1")
    print("Native quit, single confirmation, cancellation wording and deferred Finder action passed")


def config(page, url):
    plan = dict(die_area_um=[0, 0, 500, 500], core_area_um=[10, 10, 490, 490],
                macro_placements=[], io_pin_groups=[])
    server = Disk(page, dict(project, floorplan=plan))
    responses["/api/schema/orfs"]["sections"][0]["fields"].extend([
        dict(key="density", label="Placement Density", required=True, default_value=.5,
             field_type=dict(type="float", min=.1, max=1)),
        dict(key="core_utilization", label="Core Utilization", default_value=50,
             field_type=dict(type="integer", min=1, max=100))])
    load(page, url)
    click(page, "Flow Config")
    density = page.get_by_label("Placement Density", exact=True)
    run = page.get_by_role("button", name="Run to GDSII", exact=True)
    density.fill("1.5")
    density.blur()
    expect(run).to_be_disabled()
    expect(page.locator(".range-error")).to_be_visible()
    widths(page)
    clock = page.get_by_label("Clock Period", exact=True)
    clock.fill("1500")
    density.fill("0.65")
    expect(run).to_be_disabled()
    clock.fill("9")
    expect(run).to_be_enabled()
    click(page, "Sweep")
    expect(page.locator(".sweep")).to_contain_text("Explicit Die Area overrides Core Utilization")
    click(page, "Auto-Tune")
    expect(page.locator(".tuner")).to_contain_text("Custom SDC (user.sdc)")
    page.get_by_label("Lock Clock Period").check()
    expect(page.locator(".tuner")).not_to_contain_text("Custom SDC")
    click(page, "Flow Config")
    page.get_by_label("Die Area", exact=True).fill("")
    expect(page.get_by_label("Core Area", exact=True)).to_have_value("")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    saved = server.disk()
    assert saved["floorplan"] is None
    assert "die_area" not in saved["config"]
    responses["/api/project/preflight"] = dict(ready=False, issues=[
        dict(code="missing", severity="error", title="Missing tool", detail="Install the tool")])
    run.click()
    expect(page.get_by_role("button", name="Continue Run")).to_be_disabled()
    print("Number blocking, automatic sizing, sweep warnings and hard preflight errors passed")


def audits(page, url):
    Disk(page, dict(project, target=dict(kind="docker", image="openroad/orfs:latest", mounts=[])))
    responses["/api/backends"].append(dict(id="librelane", supported_domains=["digital"], supported_pdks=["sky130hd"]))
    responses["/api/schema/librelane"] = dict(backend_id="librelane", sections=[])
    responses["/api/rtl/cdc-audit"] = dict(sources_fingerprint="current", engine="rust_structural", duration_ms=3,
                                           clocks=[], matrix=[], violations=[], resets=[], passed=True)
    responses["/api/digital/sdc-audit"] = dict(sources_fingerprint="current", defined_clocks=[], unconstrained_endpoints=0,
                                               issues=[], summary="Checked constraints", passed=True)
    load(page, url)
    click(page, "Run CDC Audit")
    click(page, "Audit SDC")
    panel = page.locator(".audit-panels")
    expect(panel).to_contain_text("Checked constraints")
    click(page, "Design Report")
    click(page, "Run overview")
    expect(panel).to_contain_text("rust_structural")
    backend = page.get_by_label("Backend", exact=True)
    page.on("dialog", lambda d: d.accept())
    backend.select_option("librelane")
    expect(backend).to_have_value("librelane")
    click(page, "Edit execution target")
    click(page, "Use hpretl/iic-osic-tools:latest")
    expect(page.get_by_label("Image", exact=True)).to_have_value("hpretl/iic-osic-tools:latest")
    click(page.locator("dialog"), "Cancel")
    backend.select_option("orfs")
    expect(panel).to_contain_text("Checked constraints")
    expect(panel.locator(".stale-badge")).to_have_count(0)
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="changed")
    click(page, "Flow Config")
    page.get_by_label("Clock Period", exact=True).fill("7")
    click(page, "PPA & Timing")
    expect(panel.locator(".stale-badge")).to_have_count(2)
    widths(page)
    print("Both audits survive report and backend changes, then show Outdated on edit")


def analog(page, url):
    Lab(page, chip())
    cause = "could not find a valid modelname"
    responses["/api/analog/monte-carlo"] = [dict(mc_id="failed", project_id="mychip", started_at=stamp,
        corner="tt", mode="process", seed=1, completed_trials=1, total_trials=1, overall_yield_pct=0,
        completed=True, cancelled=False, stats=[], trials=[
            dict(index=1, seed=1, succeeded=False, passed=False, measurements={}, error=cause)])]
    load(page, url)
    click(page, "TRR Report")
    expect(page.locator("dialog")).not_to_contain_text("Audit")
    page.keyboard.press("Escape")
    click(page, "Sweep")
    click(page, "Monte Carlo")
    panel = page.locator(".ade-mc")
    expect(panel).to_contain_text("Failed to run (0/1 simulated)")
    expect(panel).not_to_contain_text("0.0%")
    expect(panel.get_by_role("alert")).to_contain_text(cause)
    widths(page)
    click(page, "Sources")
    page.get_by_title("New File", exact=True).click()
    page.get_by_label("Workspace path", exact=True).fill("sim/tb_dac.spice")
    expect(page.get_by_label("Add to Design Sources")).to_be_checked()
    print("Analog TRR, simulator errors and SPICE testbench defaults passed")


def overlay(page, url):
    Lab(page, chip())
    path = "sim_tt/ac.raw"
    responses["/api/waveforms/mychip"] = [dict(path=path, label="tt", format="spice_raw", size_bytes=9)]
    waveform(path, [("db(v(out))", "real"), ("phase(v(out))", "real")])
    info = responses["/api/waveform/info"]
    info.update(x_is_log=True, x_bounds=[1, 1e8], x_unit="Hz", x_axis_label="Frequency")
    for signal in info["signals"]:
        signal.update(scope="ac1", id="ac1." + signal["name"])
    requests = []

    def query(route):
        req = route.request.post_data_json
        requests.append(req["cursor_x"])
        traces = [dict(source, unit="dB", buckets=[], y_bounds=[0, 10], cursor_values=[7.25, 3.125])
                  for source in req["sources"]]
        route.fulfill(json=dict(x_bounds=info["x_bounds"], x_range=req.get("x_range") or info["x_bounds"],
                                x_is_log=True, traces=traces))

    page.route("**/api/waveforms/overlay", query)
    load(page, url)
    click(page, "Waveforms")
    click(page, "Bode View")
    readings = page.get_by_label("Corner readings")
    expect(readings).to_contain_text("7.25")
    assert all(math.isclose(a, b) for a, b in zip(requests[-1], (100, 1e6))) and len(requests[-1]) == 2
    with page.expect_response("**/api/waveforms/overlay"):
        page.locator(".ade-plot").click(position=dict(x=205, y=45))
    assert requests[-1][0] != requests[0][0]
    with page.expect_response("**/api/waveforms/overlay"):
        click(page, "Overlay zoom in")
    assert requests[-1] == requests[-2]
    expect(readings).to_contain_text("3.125")
    widths(page)
    print("Overlay sends linear Hz and holds exact A/B values across zoom")


def macro(page, url):
    page.goto(url.replace("mode=http", "mode=mock"))
    click(page, "Layout")
    click(page, "Floorplan Editor")
    page.get_by_label("LEF abstract").fill("macros/sram.lef")
    page.get_by_label("GDS layout").fill("macros/sram.gds")
    click(page, "+ Add Macro")
    click(page, "+ Place Instance")
    page.get_by_label("Halo Left").fill("8")
    click(page, "Library")
    edit = page.get_by_role("button", name="Edit views", exact=False)
    edit.click()
    page.get_by_label("Liberty (optional)").fill("macros/rev.lib")
    page.get_by_label("GDS layout").fill("macros/rev.gds")
    click(page, "Update views")
    expect(edit).to_have_attribute("title", "macros/sram.lef\nmacros/rev.gds\nmacros/rev.lib")
    click(page, "Inspector")
    expect(page.get_by_label("Halo Left")).to_have_value("8")
    click(page, "Bounds")
    click(page, "Clear bounds · Use Core Utilization")
    expect(page.get_by_label("Die area", exact=True)).to_have_value("")
    print("Replacing macro views retains halo and automatic bounds remain clear")


def probes(page, url):
    path = "amp.sch"
    server = Lab(page, chip(source_files=[path], analog_setup=dict(layout_path="amp.mag", top_cell="amp")))
    server.files[path] = "xschem"
    native_tools()
    warning = "Host PDK not found"
    responses["/api/viewer/open"]["command"] = "tool · " + warning
    responses["/api/analog/schematic-preview"] = dict(schematic_path=path, duration_ms=10, cache_hit=True,
        svg='<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 160 100"><rect width="10" height="10"/></svg>',
        probes=[dict(kind="device", name="M1", bbox=[20, 20, 30, 20])])
    load(page, url)
    click(page, "Edit in Magic")
    expect(page.locator(".signoff")).to_contain_text(warning)
    click(page, "Sources")
    click(page, "Schematic")
    click(page, "Edit in Xschem")
    expect(page.locator(".editor")).to_contain_text(warning)
    page.route("**/api/analog/op-report*", lambda route: route.fulfill(json=dict(
        source_path="other.spice", top_cell="other", devices=[dict(instance="M1", model="unrelated", region="cutoff")])))
    click(page, "Inspect device M1")
    card = page.locator(".probe-card")
    expect(card).to_contain_text("other.spice")
    expect(card).to_contain_text("has not been simulated")
    expect(card).not_to_contain_text("unrelated")
    widths(page)
    print("Magic and Xschem report host PDK warnings and probes reject unrelated bias data")


def regression(page, url):
    Disk(page, dict(project, sim_profiles=[dict(testbench_file=tb, simulator="auto", sim_mode="post_pnr")]))
    responses["/api/rtl/regression/start"] = dict(reg_id="started", project_id="mychip", started_at=stamp,
        total_tests=1, passed_tests=1, failed_tests=0, completed_tests=1, completed=True, results=[])
    page.context.route("**/api/**/r2/logs", lambda route: route.fulfill(json=[
        dict(timestamp=stamp, seq=i, severity=kind, node_id="synth", text=kind) for i, kind in enumerate(["warning", "error"])]))
    load(page, url)
    page.get_by_label("Filter logs").fill("unmatched")
    for tab in ("Warnings", "Errors"):
        expect(page.locator(".dock-head button").filter(has_text=tab).locator("small")).to_have_text("1")
    click(page, "Sources")
    editor = page.locator(".cm-content")
    editor.click()
    page.keyboard.press("Control+Home")
    page.keyboard.type("// draft")
    page.keyboard.press("Control+z")
    expect(editor).not_to_contain_text("draft")
    page.keyboard.press("Control+Shift+z")
    expect(editor).to_contain_text("draft")
    page.keyboard.press("Control+z")
    click(page, "Waveforms")
    mode = page.get_by_label("SimMode", exact=True)
    expect(mode).to_have_value("post_pnr")
    mode.select_option("rtl")
    click(page, "Regression & Coverage")
    expect(page.locator(".tb-list")).to_contain_text("RTL · auto")
    with page.expect_request("**/api/rtl/regression/start") as started:
        click(page, "Run Regression")
    assert all(test["sim_mode"] == "rtl" for test in started.value.post_data_json["tests"])
    print("Search keeps total counts, Ctrl+Shift+Z redoes edits and Regression runs the selected mode")


cases = native, config, audits, analog, overlay, macro, probes, regression
if __name__ == "__main__":
    main([case for case in cases if not sys.argv[1:] or case.__name__ in sys.argv[1:]])
