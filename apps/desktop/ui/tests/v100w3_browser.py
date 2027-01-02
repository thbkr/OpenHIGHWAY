"""Wave 3 desktop regressions. Run after npm run build with python -B tests/v100w3_browser.py."""
import sys

from playwright.sync_api import expect
from v033_browser import exercise_tauri, frame_probe, project, responses, runs, stamp
from v035_browser import click, fit
from v085_browser import Disk, load, main
from v085ams_browser import Lab, chip, corner


def widths(page):
    for width in (900, 1280, 1600):
        fit(page, width)
        assert page.evaluate("document.documentElement.scrollWidth - innerWidth") == 0


def technical(field):
    for name, value in [("autocapitalize", "off"), ("autocorrect", "off"), ("spellcheck", "false")]:
        expect(field).to_have_attribute(name, value)


def ruler(page, url):
    page.add_init_script(frame_probe)
    Disk(page)
    load(page, url)
    click(page, "Layout")
    page.get_by_label("Stage checkpoint").select_option("3_place.def")
    page.wait_for_function("framesSent.at(-1)?.document_id === '3_place.def' && draws > 0")
    canvas = page.get_by_label("Binary RGBA8 layout")
    toggle = page.get_by_role("button", name="Ruler", exact=True)
    key = dict(key="ㄱ", code="KeyR", bubbles=True, isComposing=True)
    field = page.get_by_label("Workspace artifact path")
    field.focus()
    field.dispatch_event("keydown", key)
    expect(toggle).to_have_attribute("aria-pressed", "false")
    canvas.click()
    page.wait_for_timeout(200)
    page.evaluate("framesSent = []; draws = 0")
    for modifier in ("ctrlKey", "metaKey", "altKey"):
        canvas.dispatch_event("keydown", {**key, modifier: True})
        expect(toggle).to_have_attribute("aria-pressed", "false")
    canvas.dispatch_event("keydown", key)
    expect(toggle).to_have_attribute("aria-pressed", "true")
    page.keyboard.press("Escape")
    expect(toggle).to_have_attribute("aria-pressed", "false")
    klayout = page.get_by_role("button", name="Edit in KLayout", exact=True)
    expect(klayout).to_be_disabled()
    responses["/api/viewers/status"] = [dict(viewer="k_layout", available=True)]
    with page.expect_response("**/api/viewers/status"):
        click(page, "Refresh checkpoints")
    expect(klayout).to_be_enabled()
    page.wait_for_timeout(250)
    assert page.evaluate("framesSent.length") == 0
    widths(page)
    click(page, "Netlist Inspector")
    technical(page.get_by_label("Search cells"))
    print("Korean KeyR and viewer refresh add zero Layout frames. Search disables corrections.", flush=True)


def inputs(page, url):
    page.add_init_script("Object.defineProperty(navigator,'platform',{value:'MacIntel'})")
    Disk(page, dict(project, config=dict(custom_sdc_file="user.sdc", die_area="0 0 500 500")))
    fields = responses["/api/schema/orfs"]["sections"][0]["fields"]
    fields.extend([dict(key="clock_port", label="Clock Port", field_type=dict(type="string")),
                   dict(key="extra_variables", label="Extra Variables", field_type=dict(type="key_value_map"))])
    load(page, url)
    page.locator(".file-button").click()
    expect(page.locator("#file-menu")).to_contain_text("⌘S")
    expect(page.locator("#file-menu")).to_contain_text("⌘⇧S")
    page.keyboard.press("Escape")
    click(page, "Flow Config")
    technical(page.locator("#design-top"))
    technical(page.get_by_label("Clock Port", exact=True))
    technical(page.get_by_label("Extra Variables", exact=True))
    expect(page.locator(".config")).to_contain_text("Die Area overrides Core Utilization")
    widths(page)
    click(page, "Sweep")
    warning = page.get_by_text("Custom SDC (user.sdc) overrides clock_period_ns", exact=False)
    expect(warning).to_be_visible()
    widths(page)
    page.get_by_title("Remove axis").click()
    expect(warning).to_have_count(0)
    print("Mac shortcuts, technical fields, Die Area and conditional custom SDC notices passed", flush=True)


def warnings(page, url):
    Disk(page)
    lines = ["[WARNING ODB-0220] LEF58_SPACING of met1 is not supported"] * 11
    lines[-4:] = ["Cell pad references unknown site IO.", "DEF units does not match reader DBU",
                  "No mapping for purpose drawing", "1 Lint warnings found."]
    lines.append("[WARNING RSZ-0062] Unable to repair all setup violations on net n1.")
    log = [dict(timestamp=stamp, seq=i, severity="warning", node_id="place", text=text)
           for i, text in enumerate(lines)]
    log.append(dict(timestamp=stamp, seq=12, severity="stdout",
                    text="%Warning-TIMESCALEMOD: tmp/0ab38f8d401648898261a8b5beb37252.bb.v:3:8: Timescale missing"))
    log += [dict(timestamp=stamp, seq=13, severity="stderr", text="Elapsed time: 0:18.03"),
            dict(timestamp=stamp, seq=14, severity="error", text="Genuine error")]
    page.context.route("**/api/**/r2/logs", lambda route: route.fulfill(json=log))
    load(page, url)
    technical(page.get_by_label("Filter logs"))
    logs = page.locator(".logs")
    expect(logs.locator(".log.info")).to_contain_text("Elapsed time")
    expect(logs.locator(".log.error")).to_contain_text("Genuine error")
    dock = page.locator(".dock-head")
    dock.get_by_role("button", name="Warnings").click()
    kinds = page.get_by_label("Kinds of warnings")
    kinds.get_by_role("button", name="Routine").click()
    expect(kinds).to_contain_text("Routine 11")
    expect(logs).to_contain_text("1 Lint warnings found.")
    dock.get_by_role("button", name="Diagnostics").click()
    click(page.get_by_label("Log warning summary"), "Open Warnings (12)")
    expect(kinds.get_by_role("button", name="All")).to_have_attribute("aria-pressed", "true")
    expect(logs).to_contain_text("Unable to repair")
    widths(page)
    print("Elapsed time is neutral and Open Warnings resets Routine", flush=True)


def artifacts(page, url):
    page.add_init_script(frame_probe)
    Disk(page, history=[dict(runs[-1], layout_snapshot_path="runs/r2/final.gds")])
    responses["/api/flow/plan"]["artifacts"] = [dict(id="text", kind="report", relative_path="timing.rpt")]
    responses["/api/project/mychip/clean"] = dict(cleaned=True, removed_bytes=1234)
    load(page, url)
    summary = page.locator(".navigator .progress")
    expect(summary).to_contain_text("Flow complete")
    click(page, "Artifacts")
    files = page.locator(".logs")
    for path in ("timing.rpt", "3_place.def", "runs/r2/final.gds"):
        expect(files.get_by_role("button", name=path)).to_be_visible()
    widths(page)
    files.get_by_role("button", name="3_place.def").click()
    page.wait_for_function("framesSent.at(-1)?.document_id === '3_place.def'")
    expect(page.get_by_label("Workspace artifact path")).to_have_value("3_place.def")
    page.locator(".file-button").click()
    click(page, "Clean Build")
    click(page.locator("dialog"), "Clean Build")
    expect(page.locator("dialog")).to_contain_text("History retained")
    expect(summary).not_to_contain_text("Flow complete")
    expect(summary).to_contain_text("0 / 3")
    print("Plan, checkpoint and snapshot files open from Artifacts. Clean resets the retained run summary.", flush=True)


def new_file(page, url):
    Disk(page)
    responses["/api/project/create"] = dict(path="blank.ohw", project=dict(project, source_files=[], sim_files=[]), runs=[])
    page.goto(url)
    click(page, "Create New Project")
    form = page.locator(".create-project")
    form.get_by_label("Project name").fill("Blank")
    form.get_by_label("Project location").fill("chips")
    click(form, "Create & Open")
    expect(page.locator(".sources")).to_be_visible()
    page.get_by_title("New File", exact=True).click()
    dialog = page.locator("dialog")
    field = dialog.get_by_label("Workspace path")
    technical(field)
    check = dialog.get_by_label("Add to Design Sources")
    expect(check).to_be_checked()
    for name in ("bad file.v", "bad#name.v"):
        field.fill(name)
        expect(dialog.get_by_role("alert")).to_be_visible()
        expect(dialog.get_by_role("button", name="Create", exact=True)).to_be_disabled()
    for name in ("tb_core.v", "rtl/CORE_tb.sv", "sim/fixture.v"):
        field.fill(name)
        expect(check).not_to_be_checked()
    field.fill("rtl/core.sv")
    expect(check).to_be_checked()
    assert check.evaluate("el => getComputedStyle(el.parentElement).display === 'flex'")
    widths(page)
    path = "My Designs/회로/sim/tb_core.sv"
    field.fill(path)
    expect(dialog.get_by_role("alert")).to_have_count(0)
    with page.expect_response("**/api/files/write") as write:
        click(dialog, "Create")
    assert write.value.request.post_data_json["path"] == path
    expect(dialog).to_have_count(0)
    print("Empty project starts in Sources. File validation, testbench defaults and creation passed.", flush=True)


def analog(page, url):
    Lab(page, chip(analog_setup=dict(analyses=[dict(kind="noise", output_node="out", input_source="Vin")],
                                      measurements=[dict(name="tphl", analysis="tran", expression="max v(out)")])))
    responses["/api/schema/spice"] = dict(backend_id="spice", sections=[dict(id="spice", title="Supply", fields=[
        dict(key="vdd_v", label="VDD", field_type=dict(type="float", min=.5, max=5, step=.1))])])
    sample = corner("tt", 1.8, dc_gain_db=None, custom_specs=dict(tphl=4, tplh=5, vout=1.2))
    responses["/api/sweeps/mychip"] = [dict(sweep_id="meas", project_id="mychip", backend_id="spice",
        pdk="sky130A", name="Delay", started_at=stamp, completed=True, axes=[], points=[
            dict(index=0, status="succeeded", overrides={}, label="Nominal", metrics=dict(extra={}, analog_corners=[sample]))])]
    mc = dict(mc_id="first", project_id="mychip", started_at=stamp, corner="tt", mode="process", seed=1,
              completed_trials=0, total_trials=3, overall_yield_pct=0, completed=False, cancelled=False, stats=[], trials=[])
    responses["/api/analog/monte-carlo"] = [mc, dict(mc, mc_id="stop", cancelled=True),
        dict(mc, mc_id="empty", completed=True),
        dict(mc, mc_id="failed", completed=True, completed_trials=2, warning="Specifications that no trial measured: tphl.", trials=[
            dict(index=1, seed=1, succeeded=True, passed=False, measurements={}),
            dict(index=2, seed=2, succeeded=True, passed=False, measurements={}, error="tphl: not measured")])]
    page.goto(url)
    page.locator(".recents button").click()
    expect(page.locator("footer")).to_contain_text("Monte Carlo")
    click(page, "Flow Config")
    setup = page.locator(".ade-setup")
    for label in ("Output node", "Input source", "Name"):
        technical(setup.get_by_label(label, exact=True))
    click(page, "Sweep")
    expect(page.get_by_label("vdd_v values")).to_have_value("1.62, 1.71, 1.8, 1.89, 1.98")
    expect(page.locator(".sweep-results circle")).to_have_count(1)
    expect(page.locator(".sweep-results th")).to_have_text(["Point", "State", "tphl", "tplh"])
    page.get_by_label("Y axis", exact=True).select_option(label="vout ↓")
    expect(page.locator(".sweep-results tbody")).to_contain_text("1.2")
    widths(page)
    click(page, "Monte Carlo")
    history = page.get_by_label("Monte Carlo history")
    expect(page.locator(".ade-mc")).to_contain_text("Overall yield Pending")
    history.select_option("stop")
    expect(page.locator(".ade-mc")).to_contain_text("Overall yield Cancelled")
    history.select_option("empty")
    expect(page.locator(".ade-mc")).to_contain_text("Failed to start")
    expect(page.locator(".ade-mc")).not_to_contain_text("Pending")
    history.select_option("failed")
    page.get_by_label("Inspect trial").select_option("1")
    notes = page.locator(".ade-mc .ade-row .amber")
    expect(notes).to_have_text(["Unmeasured: tphl"])
    page.get_by_label("Inspect trial").select_option("2")
    expect(notes).to_have_text(["tphl: not measured"])
    widths(page)
    print("Analog fields, supply range, custom axes, trial notes and yield states passed", flush=True)


def shortcuts(page, url):
    exercise_tauri(page, url)
    prevented = page.evaluate("""() => [
      {key:'F5'}, {key:'r',ctrlKey:true}, {key:'r',metaKey:true}, {key:'R',ctrlKey:true,shiftKey:true},
      {key:'j',ctrlKey:true}, {key:'ㄱ',code:'KeyR'}, {key:'r',altKey:true}
    ].map(options => !window.dispatchEvent(new KeyboardEvent('keydown', {...options, cancelable:true})))""")
    assert prevented == [True] * 5 + [False, False], prevented
    print("Tauri prevents WebView reload and downloads without intercepting unmodified R", flush=True)


def runtime(page, url):
    server = Disk(page)
    load(page, url)
    start = page.evaluate("new Date(Date.now() - 20000).toISOString()")
    graph = responses["/api/flow/plan"]
    nodes = [dict(node, status="running", started_at=start) for node in graph["nodes"]]
    server.send(event="run_started", graph=dict(graph, nodes=nodes), run_id="parallel")
    expect(page.locator(".navigator .progress")).to_contain_text("Running")
    total = page.locator(".navigator .progress code").last
    page.wait_for_function("""() => document.querySelector('.navigator .progress div:last-child code')
        .textContent.startsWith('00:2')""")
    assert total.inner_text().startswith("00:2"), total.inner_text()
    for node in nodes:
        server.send(event="node_status_changed", run_id="parallel", node_id=node["id"], status="succeeded")
    server.send(event="run_finished", record=dict(runs[-1], run_id="parallel", duration_ms=20000))
    expect(page.locator(".navigator .progress")).to_contain_text("Flow complete")
    with page.expect_response("**/api/flow/run"):
        click(page, "Run to GDSII")
    expect(page.locator(".navigator .progress")).to_contain_text("Running")
    expect(total).to_have_text("00:00")
    server.send(event="run_started", graph=graph, run_id="live")
    expect(total).not_to_have_text("00:00")
    print("Parallel stages use wall time and a new run waits for its own clock", flush=True)


cases = ruler, inputs, warnings, artifacts, new_file, analog, shortcuts, runtime
if __name__ == "__main__":
    main([case for case in cases if len(sys.argv) == 1 or case.__name__ in sys.argv[1:]])
