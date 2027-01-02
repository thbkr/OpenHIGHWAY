"""Run against the production bundle with python -B tests/v099_browser.py."""
import re
import sys

from playwright.sync_api import expect
from v033_browser import bodies, frame_probe, project, responses, runs, sources
from v035_browser import click, fit
from v084_browser import started
from v085_browser import Disk, load, main
from v085ams_browser import Lab, chip, corner, layout, record
from v090_browser import floorplan, macro
from v090tools_browser import change
from v100w1_browser import deferred, prompt
from v100w2_browser import widths


def restore(page, url):
    before = dict(die_area_um=[0, 0, 400, 400], macro_placements=[], io_pin_groups=[], snap_grid_um=4)
    plan = dict(die_area_um=[0, 0, 300, 300], core_area_um=[5, 5, 295, 295], snap_grid_um=2,
                macro_placements=[dict(macro_name="ram", instance_name="u_ram", x_um=10, y_um=20,
                                       orientation="N", halo_um=[1, 2, 3, 4])],
                io_pin_groups=[dict(edge="north", patterns=["data*"])])
    history = [dict(runs[0], config_snapshot=dict(clock_period_ns=8), floorplan_snapshot=plan)]
    Disk(page, dict(project, floorplan=before), history)
    load(page, url)
    for expected in (plan, None):
        if expected is None:
            responses["/api/project/open"]["runs"][0]["floorplan_snapshot"] = None
            page.reload()
            expect(page.locator("footer")).to_contain_text("Ready")
        with page.expect_response("**/api/flow/plan"):
            click(page, "Restore Settings")
        expect(page.locator(".settings-undo")).to_contain_text("Flow Config, PDK, Floorplan")
        restored = bodies("flow/plan")[-1]
        assert restored["floorplan"] == expected and restored["config"] == dict(clock_period_ns=8)
        with page.expect_response("**/api/flow/plan"):
            click(page.locator(".settings-undo"), "Undo")
        undone = bodies("flow/plan")[-1]
        assert undone["floorplan"] == before and undone["config"] == project["config"]
        expect(page.get_by_label("Unsaved project")).to_have_count(0)
    print("Full floorplan and explicit null snapshots restore and undo with Flow Config")


def persistence(page, url):
    server = Disk(page)
    cdc = responses["/api/rtl/cdc-audit/latest"] = dict(sources_fingerprint="current", engine="saved CDC",
        duration_ms=3, clocks=[], matrix=[], violations=[], resets=[], passed=True)
    sdc = responses["/api/digital/sdc-audit/latest"] = dict(sources_fingerprint="current", defined_clocks=[],
        unconstrained_endpoints=0, issues=[], summary="Saved SDC", passed=True)
    responses["/api/signoff/lvs/mychip"] = dict(run_id=runs[-1]["run_id"], supported=True, passed=False, duration_ms=45,
        detail="Saved LVS", mismatches=[dict(kind="Pin", summary="Missing VSS")])
    load(page, url)
    audits = page.locator(".audit-panels")
    expect(audits).to_contain_text("saved CDC")
    expect(audits).to_contain_text("Saved SDC")
    expect(page.locator(".lvs-results")).to_contain_text("Missing VSS")
    assert not bodies("signoff/lvs") and not bodies("rtl/cdc-audit") and not bodies("digital/sdc-audit")
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="rtl-changed")
    # Let both refreshes consume the old reports before changing the server fixtures.
    with page.expect_response("**/api/rtl/cdc-audit/latest"), page.expect_response("**/api/digital/sdc-audit/latest"):
        change(server, sources[0])
    expect(audits.locator(".stale-badge")).to_have_count(2)
    cdc.update(sources_fingerprint="resized")
    sdc.update(sources_fingerprint="resized")
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="resized")
    click(page, "Flow Config")
    page.get_by_label("Die Area", exact=True).fill("0 0 200 200")
    click(page, "PPA & Timing")
    expect(audits.locator(".stale-badge")).to_have_count(0)
    for route in ("rtl/cdc-audit/latest", "digital/sdc-audit/latest"):
        assert bodies(route)[-1]["project"]["config"]["die_area"] == "0 0 200 200"
    widths(page)
    print("Persisted CDC, SDC and LVS hydrate and the server refreshes audits after a die edit")


def analog(page, url):
    samples = [corner("tt", 1.8, custom_specs={f"measure_{i}": i for i in range(20)})]
    server = Lab(page, chip(analog_setup=dict(layout_path=layout), config=dict(corners="tt ss")), [record("pvt", samples)])
    responses["/api/analog/pex/mychip"] = dict(supported=True, mode="rc", pex_netlist_path="out.spice",
        parasitic_caps=42, parasitic_resistors=10, port_order_matched=True, duration_ms=900, sources_fingerprint="pex")
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="pex", analog_verify_fingerprint="changed")
    load(page, url)
    panel = page.locator(".signoff-grid .ade-card").filter(has_text="Post-Layout PEX")
    expect(panel).to_contain_text("42 capacitors")
    expect(panel.locator(".stale-badge")).to_be_visible()
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="unrelated", analog_verify_fingerprint="pex")
    change(server, "sources/analog/dac.spice")
    expect(panel.locator(".stale-badge")).to_have_count(0)
    matrix = page.get_by_role("table", name="PVT corner matrix")
    for width in (900, 1280, 1600):
        fit(page, width)
        assert matrix.evaluate("""table => table.parentElement.scrollWidth > table.parentElement.clientWidth &&
            table.rows[0].cells.length >= 25 && [...table.rows[0].cells].every(c =>
            c.clientWidth && getComputedStyle(c).whiteSpace === 'nowrap' && c.scrollWidth <= c.clientWidth)""")
    click(page, "Sweep")
    click(page, "Monte Carlo")
    form = page.locator(".ade-mc form")
    edits = {"Trials": "12", "Max parallel": "4", "Seed": "123"}
    for name, value in edits.items():
        form.get_by_label(name).fill(value)
    form.get_by_label("Corner").select_option("ss")
    form.get_by_label("Mode").select_option("both")
    click(page, "Parameter Sweep")
    click(page, "Monte Carlo")
    for name, value in dict(edits, Corner="ss", Mode="both").items():
        expect(form.get_by_label(name)).to_have_value(value)
    print("Analog PEX freshness, wide PVT scrolling and Monte Carlo form remount passed")


def editing(page, url):
    source = "sources/missing.v"
    stub = "core.bb.v"
    floorplan()
    Disk(page, dict(project, macros=[macro("core", "digital")], source_files=sources + [source, stub]))
    responses["/api/files/tree"].append(dict(name=stub, path=stub, is_dir=False))
    load(page, url)
    click(page, "Flow Config")
    clock = page.get_by_label("Clock Period", exact=True)
    clock.fill("7")
    expect(page.get_by_label("Unsaved project")).to_be_visible()
    clock.fill("10")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    click(page, "Sources")
    expect(page.get_by_role("button", name="Open " + source)).to_contain_text("Missing")
    click(page, "Sweep")
    field = page.get_by_label("Sweep name")
    dispatch = """(el, inputType) => el.dispatchEvent(new InputEvent('beforeinput',
        {inputType, bubbles:true, cancelable:true}))"""
    assert field.evaluate(dispatch, "historyUndo")
    click(page, "Layout")
    click(page, "Floorplan Editor")
    for event in ("historyUndo", "historyRedo"):
        assert not field.evaluate(dispatch, event)
    with page.expect_response("**/api/flow/plan"):
        click(page, "Remove core")
    assert bodies("flow/plan")[-1]["source_files"] == sources + [source]
    with page.expect_response("**/api/flow/plan"):
        page.locator(".floorplan .undo-controls").get_by_role("button", name=re.compile("^Undo")).first.click()
    assert bodies("flow/plan")[-1]["source_files"] == sources + [source, stub]
    print("Dirty reset, reopened missing file, hidden history guard, macro removal and Undo passed")


def live(page, url):
    page.add_init_script(frame_probe)
    deferred(page)
    server = Disk(page, history=[])
    checkpoints = "/api/project/mychip/checkpoints"
    responses[checkpoints] = []
    load(page, url)
    click(page, "Layout")
    click(page, "Run to GDSII")
    with page.expect_response("**" + checkpoints):
        started(page, server)
    responses[checkpoints] = [dict(node_id="place", label="Place", def_path="live.def", odb_path="live.odb")]
    server.send(event="node_status_changed", run_id="live", node_id="place", status="succeeded")
    for extension in ("def", "odb"):
        expect(page.get_by_label("Stage checkpoint").locator(f'option[value="live.{extension}"]')).to_have_count(1)
    click(page, "PPA & Timing")
    server.send(event="run_metrics_updated", run_id="live", metrics=runs[0]["metrics"])
    inspector = page.get_by_role("button", name="Open Synthesis Netlist Inspector")
    expect(inspector).to_be_visible()
    for width in (900, 1280, 1600):
        fit(page, width)
        assert inspector.evaluate("e => e.getBoundingClientRect().bottom <= document.querySelector('.comparison').getBoundingClientRect().top")
        assert page.locator(".run-comparison th").evaluate_all("cells => cells.every(c => c.scrollWidth <= c.clientWidth)")
    responses["/api/flow/cancel"] = dict(cancelled=False)
    click(page, "Cancel")
    prompt(page, "running flow")
    with page.expect_response("**/api/flow/cancel"):
        page.evaluate("reply(true)")
    expect(page.get_by_role("button", name="Cancel", exact=True)).to_be_enabled()
    expect(page.locator("main > .error")).to_have_count(0)
    click(page, "Cancel")
    prompt(page, "running flow")
    metrics = dict(runs[0]["metrics"], extra=dict(whs_ns=-29.5, max_slew_violations=2))
    server.send(event="run_finished", record=dict(runs[0], run_id="live", metrics=metrics))
    expect(page.locator("footer")).to_contain_text("Hold violation")
    expect(page).to_have_title(re.compile("WHS -29.5 ns.*2 Slew"))
    page.evaluate("reply(true)")
    expect(page.locator("main > .error")).to_have_count(0)
    assert bodies("flow/cancel") == [dict(run_id="live")]
    print("Open Layout stage refresh, inspector spacing, status and late cancellation passed")


def feedback(page, url):
    server = Lab(page, chip())
    load(page, url)
    click(page, "Flow Config")
    controls = page.locator(".config")
    top = controls.bounding_box()["y"]
    server.send(event="run_started", run_id="active", graph=responses["/api/flow/plan"])
    server.send(event="run_finished", record=record("active", [corner("slow", 1.6, passed=False)]))
    expect(page.locator(".run-banner")).to_contain_text("PVT run finished")
    assert controls.bounding_box()["y"] == top
    click(page, "Dismiss run result")
    click(page, "+ Add .meas")
    expect(page.locator(".config-feedback")).to_contain_text("every .meas")
    widths(page)
    assert page.locator(".config-feedback").evaluate("e => e.scrollHeight <= e.clientHeight")
    print("PVT and measurement feedback keeps the Flow Config controls stable")


def cursors(page, url):
    Disk(page)
    signal = dict(id="tb.out", scope="tb", name="out", bit_width=1, domain="analog", kind="voltage", unit="V")
    responses["/api/waveform/info"] = dict(document_id="analog", format="spice_raw", signals=[signal],
        x_bounds=[0, 100], x_unit="ns", x_axis_label="Time", x_is_log=False)
    series = dict(domain="analog", signal_id=signal["id"], unit="V", y_bounds=[0, 1],
                  buckets=[dict(x=0, first=0, last=1, min=0, max=1)])
    responses["/api/waveform/query"] = dict(document_id="analog", series=[series], x_range=[0, 100],
                                            cursor_values={"tb.out": ["1.8762e-12"]})
    load(page, url)
    click(page, "Waveforms")
    page.get_by_label("Waveform path").fill("tran.raw")
    click(page.locator(".waveforms"), "Open")
    cursor = page.locator(".trace-row code").first
    expect(cursor).to_have_text("1.8762e-12V")
    for width in (900, 1280, 1600):
        fit(page, width)
        assert cursor.evaluate("""e => e.scrollWidth <= e.clientWidth && e.scrollHeight <= e.clientHeight &&
            e.getBoundingClientRect().bottom <= e.parentElement.getBoundingClientRect().bottom""")
    print("Scientific notation fits in waveform cursor cells at all widths")


cases = restore, persistence, analog, editing, live, feedback, cursors
if __name__ == "__main__":
    main([case for case in cases if len(sys.argv) == 1 or case.__name__ in sys.argv[1:]])
