"""Run after npm run build with python -B tests/v088_browser.py."""
import sys

from playwright.sync_api import expect
from v033_browser import bodies, calls, project, responses, runs, stamp
from v035_browser import click, fit
from v084_browser import dialog
from v085_browser import Disk, load, main, start
from v085ams_browser import Lab, chip, netlist, reload
from v086reliability_browser import waveform


def settings(page, url):
    digital = dict(project, domain="mixed_signal", config=dict(clock_period_ns=13, place_density=.65),
                   source_files=project["source_files"] + [netlist])
    server = Lab(page, digital)
    page.on("dialog", lambda d: d.accept())
    load(page, url)
    backend = page.get_by_label("Backend", exact=True)
    backend.select_option("spice")
    click(page, "Flow Config")
    page.get_by_label("Specifications", exact=True).fill("dc_gain_db >= 55")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk()["backend_configs"]["orfs"] == digital["config"]
    reload(page)
    backend.select_option("orfs")
    click(page, "Flow Config")
    expect(page.get_by_label("Clock Period", exact=True)).to_have_value("13")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk()["backend_configs"]["spice"]["specs"] == "dc_gain_db >= 55"
    assert server.disk()["config"] == digital["config"]
    print("Both backend configurations survive saving and reopening")


def analog(page, url):
    value = chip(analog_setup=dict(analyses=[dict(kind="ac", output_node="sense")]))
    server = Lab(page, value)
    path = "blocks/dac/dac.ohw"
    server.files[path] = server.ohw(value)
    page.context.route("**/api/project/open", lambda r: r.fulfill(json=dict(project=value, path=path, runs=[])))
    files = [dict(path=f"sim_{key}/dc.raw", label=key, format="spice_raw", size_bytes=9) for key in ("ss", "tt")]
    responses["/api/waveforms/mychip"] = files
    waveform(files[0]["path"], [(f"v({name})", "voltage") for name in ("in", "out", "sense")])
    for signal in responses["/api/waveform/info"]["signals"]:
        signal.update(scope="dc1", id="dc1." + signal["name"])
    responses["/api/waveforms/overlay"] = dict(x_bounds=[0, 100], x_range=[0, 100], traces=[])
    load(page, url)
    click(page, "Hard Macro Packager")
    box = dialog(page, "Hard Macro Packager")
    name, folder = box.get_by_label("Macro name"), box.get_by_label("Output folder")
    name.fill("dac4")
    expect(folder).to_have_value("blocks/dac/macros/dac4")
    folder.fill("ip/custom")
    name.fill("dac8")
    expect(folder).to_have_value("ip/custom")
    click(box, "Cancel")
    click(page, "Waveforms")
    with page.expect_request("**/api/waveforms/overlay") as request:
        click(page, "Overlay Corners")
    assert [s["signal_id"] for s in request.value.post_data_json["sources"]] == ["dc1.v(sense)"] * 2
    page.get_by_label("Overlay signal").select_option("dc1.v(in)")
    expect(page.get_by_label("Overlay signal")).to_have_value("dc1.v(in)")
    fit(page, 900)
    print("Nested project folder, override and DC output across both corners passed")


def tapeout(page, url):
    responses["/api/project/mychip/checkpoints"][-1]["gds_path"] = "6_final.gds"
    detail = "Analog DRC and LVS have not been verified for integrated macro 'dac4'."
    responses["/api/digital/tapeout-export"] = dict(
        ready_for_tapeout=False, zip_path="chip.zip", archive_sha256="f" * 64, size_bytes=12, files=[],
        warnings=["Check package contents"], checklist=[
            dict(name="STA", status="warn", detail="Timing is outdated"),
            dict(name="Final GDS", status="pass", detail="Present"),
            dict(name="Analog signoff", status="fail", detail=detail)])
    start(page, url, dict(project, domain="mixed_signal"))
    click(page, "Export Tapeout ZIP")
    box = dialog(page, "Tapeout package")
    click(box, "Export Tapeout ZIP")
    banner = box.locator(".tapeout > :first-child")
    for text in ("Signoff Issues Found", detail, "Timing is outdated", "Check package contents"):
        expect(banner).to_contain_text(text)
    expect(banner).not_to_contain_text("Final GDS")
    fit(page, 900)
    assert box.evaluate("el => el.scrollWidth === el.clientWidth")
    print("Analog failures, warning checks and archive caveats precede the checklist")


fix = dict(id="resize", label="Fit hard macro", description="Enlarge die and core",
           action=dict(kind="set_config", key="die_area", value="0 0 150 150"))
design = dict(project, config=dict(core_utilization=40), macros=[dict(name="dac4", lef_path="dac.lef", gds_path="dac.gds")])


def check_bounds(value):
    assert value["config"] == dict(die_area="0 0 150 150", core_area="7.5 7.5 142.5 142.5"), value
    assert value["floorplan"]["die_area_um"] == [0, 0, 150, 150]
    assert value["floorplan"]["core_area_um"] == [7.5, 7.5, 142.5, 142.5]


def failure(page, url):
    failed = dict(runs[0], succeeded=False, target_node_id="floorplan")
    server = Disk(page, design, [failed, dict(runs[1], pdk="asap7")])
    logs = [dict(timestamp=stamp, seq=1, severity="error", text="PDN-0185", node_id="floorplan")]
    page.context.route("**/api/runs/mychip/r1/logs", lambda r: r.fulfill(json=logs))
    responses["/api/diagnostics/analyze"] = dict(diagnostics=[
        dict(id="small", rule_id="pdn", severity="error", title="Macro does not fit", summary="", quick_fixes=[fix])])
    load(page, url)
    banner = page.locator(".run-banner")
    expect(banner).to_contain_text("Run failed · Macro does not fit")
    calls.clear()
    reload(page)
    expect(banner).to_contain_text("Run failed · Macro does not fit")
    analyzed = bodies("diagnostics/analyze")
    assert len(analyzed) == 1 and analyzed[0]["logs"] == logs and analyzed[0]["failed_node_id"] == "floorplan", analyzed
    fit(page, 900)
    click(banner, fix["label"])
    expect(banner).to_contain_text("Applied Fit hard macro")
    expect(page.get_by_label("Core Area", exact=True)).to_have_value("7.5 7.5 142.5 142.5")
    click(page.locator(".settings-undo"), "Undo")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    expect(banner.get_by_role("button", name=fix["label"])).to_be_visible()
    click(banner, "Open Diagnostics (1)")
    click(page, "Apply & run to floorplan")
    expect(page.locator("footer")).to_contain_text("Running")
    assert len(bodies("flow/run")) == 1
    sent = bodies("flow/run")[0]
    assert sent["target_node_id"] == "floorplan"
    check_bounds(sent["project"])
    check_bounds(server.disk())
    print("Archived failure and Quick Fix restored without visiting Diagnostics, reran the requested target once")


def cancelled(page, url):
    failed = dict(runs[0], succeeded=False)
    Disk(page, project, [failed])
    lines = [dict(seq=1, severity="warning", text="Run cancelled by user", timestamp=stamp)]
    page.context.route("**/api/runs/mychip/r1/logs", lambda r: r.fulfill(json=lines))
    with page.expect_request("**/api/diagnostics/analyze"):
        load(page, url)
    expect(page.locator(".run-banner")).to_have_count(0)
    responses["/api/project/open"]["runs"].append(runs[1])
    with page.expect_request("**/api/runs/mychip/r2/logs"):
        reload(page)
    expect(page.locator(".run-banner")).to_have_count(0)
    print("Cancellation and newer successful runs do not restore a failure")


def preflight(page, url, manual=False):
    server = start(page, url, design)
    def check(route):
        applied = "die_area" in route.request.post_data_json["project"]["config"]
        route.fulfill(json=dict(ready=applied, issues=[] if applied else [
            dict(code="macro", severity="error", title="Core too small", detail="Resize", quick_fix=fix)]))
    page.context.route("**/api/project/preflight", check)
    if manual:
        page.locator(".file-button").click()
        click(page, "Preflight")
        click(dialog(page, "Preflight"), "Apply & run")
    else:
        click(page, "Run to GDSII")
        click(dialog(page, "Preflight"), fix["label"])
    expect(page.locator("footer")).to_contain_text("Running")
    expect(page.locator(".settings-undo")).to_contain_text("Die 0 0 150 150")
    check_bounds(server.disk())
    check_bounds(bodies("flow/run")[0]["project"])
    print("Preflight applied the same macro bounds before continuing the run")


def manual_preflight(page, url):
    preflight(page, url, manual=True)


cases = settings, analog, tapeout, failure, cancelled, preflight, manual_preflight
if __name__ == "__main__":
    main([case for case in cases if len(sys.argv) == 1 or case.__name__ in sys.argv])
