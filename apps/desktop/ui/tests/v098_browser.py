"""Run python -B tests/v098_browser.py against the production build."""
import re

from playwright.sync_api import expect
from v033_browser import bodies, frame_probe, project, responses, runs, stamp
from v035_browser import click, fit, run_unsaved
from v085_browser import Disk, load, main
from v085ams_browser import Lab, chip
from v092_browser import PowerDisk, power_url, result


def timing(page, url):
    metrics = dict(digital=dict(wns_ns=0.37, tns_ns=0, hold_wns_ns=-0.015), extra={}, analog_corners=[])
    run = dict(runs[0], metrics=metrics)
    server = Disk(page, history=[run])
    report = responses["/api/project/mychip/report"]
    report["sta_corners"] = [dict(corner_name="ss", passed=False, max_slew_violations=3, max_cap_violations=2)]
    load(page, url)
    expect(page.locator(".metrics small.red")).to_have_text("Hold WHS -0.015 ns")
    expect(page.locator(".checks")).to_contain_text("Slew 3")
    expect(page.locator(".checks")).to_contain_text("Capacitance 2")
    assert page.locator(".snapshot").bounding_box()["width"] >= 150
    click(page, "PVT corners")
    table = page.get_by_label("Multi-Corner STA")
    expect(table).to_contain_text("Fail")
    # A finish can arrive after reconnect without a visible start transition.
    report["sta_corners"] = [dict(corner_name="tt", passed=True, hold_wns_ns=0.2)]
    server.send(event="run_finished", record=dict(run, run_id="rerun"))
    expect(table).to_contain_text("Pass")
    expect(table).not_to_contain_text("Fail")
    server.send(event="run_started", run_id="stopped", graph=responses["/api/flow/plan"])
    expect(page.locator(".comparison")).to_contain_text("Run in progress")
    report["sta_corners"] = [dict(corner_name="tt", passed=True)]
    server.send(event="node_status_changed", run_id="stopped", node_id="place", status="cancelled")
    server.send(event="run_finished", record=dict(run, run_id="stopped", succeeded=False))
    expect(table).to_contain_text("Cancelled")
    expect(table).not_to_contain_text("Pass")
    for width in (900, 1280, 1600):
        fit(page, width)
        assert table.locator("th").evaluate_all("cells => cells.every(c => getComputedStyle(c).whiteSpace === 'nowrap')")
    print("Run overview, immediate PVT refresh, incomplete results and table widths passed")


def shortcuts(page, url):
    page.goto(url.replace("mode=http", "mode=mock"))
    click(page, "Sweep")
    field = page.locator(".sweep-axes input").first
    field.fill("40, 50")
    # Switch without moving focus with the mouse first.
    page.get_by_role("button", name="Layout", exact=True).evaluate("b => b.click()")
    click(page, "Floorplan Editor")
    assert field.evaluate("e => !!e.closest('[inert]') && e !== document.activeElement")
    page.evaluate("document.execCommand('undo')")
    expect(field).to_have_value("40, 50")
    page.get_by_label("LEF abstract").fill("macros/sram.lef")
    page.get_by_label("GDS layout").fill("macros/sram.gds")
    click(page, "+ Add Macro")
    click(page, "+ Place Instance")
    editor = page.locator(".floorplan")
    for code, key, expected in [("KeyR", "ㄱ", "E"), ("KeyH", "ㅗ", "FE"), ("KeyV", "ㅍ", "W")]:
        editor.dispatch_event("keydown", dict(code=code, key=key))
        expect(page.get_by_role("combobox", name="Orientation")).to_have_value(expected)
    page.get_by_label("X (µm)", exact=True).dispatch_event("keydown", dict(code="KeyR", key="ㄱ"))
    expect(page.get_by_role("combobox", name="Orientation")).to_have_value("W")
    print("Hidden Sweep focus and Korean IME orientation passed")


def overlay(page, url):
    page.goto(url.replace("mode=http", "mode=mock"))
    page.get_by_label("Project", exact=True).select_option("demo-opamp_top")
    click(page, "Waveforms")
    click(page, "Overlay Corners")
    kind = page.get_by_label("Overlay analysis")
    kind.select_option("ac")
    readings = page.get_by_label("Corner readings")
    expect(readings).to_be_visible()
    button = page.get_by_role("button", name=re.compile("^A ·"))
    before = button.inner_text()
    page.locator(".ade-plot").click(position=dict(x=188, y=38))
    after = button.inner_text()
    assert before != after
    click(page, "Single View")
    click(page, "Overlay Corners")
    expect(kind).to_have_value("ac")
    expect(button).to_have_text(after)
    print("Overlay cursor and analysis restored after Single View")


def clean(page, url):
    Lab(page, chip(analog_setup=None))
    load(page, url)
    click(page, "Flow Config")
    ac = page.locator('[data-analysis="ac"]')
    ac.check()
    expect(page.get_by_label("Unsaved project")).to_be_visible()
    ac.uncheck()
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    print("Removed analysis restores a clean manifest")


def physical(page, url):
    page.add_init_script(frame_probe)
    previous = dict(runs[0], layout_snapshot_path="snapshot/old.gds")
    latest = dict(runs[1], layout_snapshot_path="snapshot/new.gds")
    PowerDisk(page, history=[previous, latest])
    responses["/api/backends"].append(dict(id="librelane", supported_domains=["digital"], supported_pdks=["sky130hd"]))
    responses["/api/schema/librelane"] = dict(backend_id="librelane", sections=[])
    responses["/api/project/mychip/checkpoints"].append(dict(node_id="finish", label="Final", gds_path="6_final.gds"))
    responses["/api/signoff/lvs"] = dict(supported=True, passed=False, error_count=1, duration_ms=23,
        detail="Supply mismatch", mismatches=[dict(kind="Pin", summary="Missing VSS")])
    responses[power_url] = result
    page.route("**/api/**/r2/logs", lambda r: r.fulfill(json=[
        dict(node_id="place", timestamp=t, text="Placement", seq=i, severity="info")
        for i, t in enumerate([stamp, "2026-06-01T00:00:19Z"])]))
    load(page, url)
    place = page.locator(".stage").filter(has_text="3_place")
    expect(place).to_contain_text("00:19")
    click(page, "Run LVS")
    details = page.locator(".lvs-results")
    expect(details).to_contain_text("Missing VSS")
    page.on("dialog", lambda d: d.accept())
    backend = page.get_by_label("Backend", exact=True)
    backend.select_option("librelane")
    expect(backend).to_have_value("librelane")
    backend.select_option("orfs")
    expect(details).to_contain_text("Missing VSS")
    expect(place).to_contain_text("00:19")
    card = page.locator(".dynamic-power")
    card.get_by_label("Activity file").fill("sim/top.saif")
    card.get_by_label("Run Dynamic IR Drop (PDNSim)").check()
    run_unsaved(card, "Run Dynamic Power")
    expect(card).to_contain_text("View Dynamic IR Heatmap")
    click(page, "Layout")
    page.get_by_label("Run layout", exact=True).select_option("snapshot/old.gds")
    expect(page.locator(".layout-tab .document-id")).to_have_text("snapshot/old.gds")
    click(page, "PPA & Timing")
    click(card, "View Dynamic IR Heatmap")
    expect(page.locator(".layout-tab .document-id")).to_have_text("snapshot/new.gds")
    expect(page.get_by_role("combobox", name="Heatmap")).to_have_value("dynamic_ir_drop")
    page.locator('.stage-files button[title="3_place.odb"]').click()
    expect(page.locator(".layout-tab")).to_contain_text("Showing DEF for 3_place")
    expect(page.locator(".layout-tab .document-id")).to_have_text("3_place.def")
    print("LVS details, duration history, analyzed layout and ODB fallback passed")


def imports(page, url):
    Disk(page)
    responses["/api/files/import"] = dict(imported_paths=["sources/amp.sp", "sources/logic.v"], skipped=[])
    responses["/api/rtl/import-filelist"] = dict(source_files=["sources/core.v", "missing.v"], defines=[],
        include_dirs=[], warnings=["'missing.v' does not exist"])
    load(page, url)
    click(page, "Sources")
    click(page, "Import Folder…")
    dialog = page.get_by_role("dialog")
    dialog.locator("textarea").fill("test")
    dialog.get_by_role("button", name=re.compile("^Copy to")).click()
    expect(dialog).to_contain_text("Skipped for digital compilation · sources/amp.sp")
    click(dialog, "Done")
    click(page, "Import .f Filelist")
    dialog.get_by_placeholder("rtl/design.f").fill("sources/filelist.f")
    click(dialog, "Read")
    click(dialog, "Apply Filelist")
    expect(page.locator(".compile-order")).to_contain_text("Missing · .f")
    print("Mixed folder notice and retained filelist warnings passed")


def analog_layout(page, url):
    page.add_init_script(frame_probe)
    Lab(page, chip(analog_setup=dict(layout_path="design/amp.mag")))
    load(page, url)
    click(page, "Layout")
    expect(page.locator(".layout-tab .document-id")).to_have_text("design/amp.mag")
    print("Configured analog layout opened")


def settings(page, url):
    before = dict(die_area_um=[0, 0, 400, 400], core_area_um=[10, 10, 390, 390], macro_placements=[], io_pin_groups=[])
    pins = [dict(edge="west", patterns=["a*"])]
    snapshot = dict(die_area="0 0 200 200", core_area="5 5 195 195", floorplan=dict(io_pin_groups=pins))
    server = Disk(page, dict(project, floorplan=before), [dict(runs[0], config_snapshot=snapshot)])
    responses["/api/project/mychip/checkpoints"] = []
    load(page, url)
    with page.expect_response("**/api/flow/plan"):
        click(page, "Restore Settings")
    note = page.locator(".settings-undo")
    expect(note).to_contain_text("Flow Config, PDK, Die area, Core area, I/O pins")
    assert bodies("flow/plan")[-1]["floorplan"] == dict(before, die_area_um=[0, 0, 200, 200],
        core_area_um=[5, 5, 195, 195], io_pin_groups=pins)
    click(note, "Undo")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    with page.expect_response("**/api/project/mychip/checkpoints"):
        server.send(event="run_started", run_id="active", graph=responses["/api/flow/plan"])
    responses["/api/project/mychip/checkpoints"] = [dict(node_id="place", label="Place", def_path="live.def")]
    click(page, "Layout")
    expect(page.get_by_label("Stage checkpoint").locator("option").last).to_have_attribute("value", "live.def")
    print("Restore Settings, Undo and live checkpoint refresh passed")


if __name__ == "__main__":
    main([timing, shortcuts, overlay, clean, physical, imports, analog_layout, settings])
