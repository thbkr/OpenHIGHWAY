"""Run against the production bundle with python -B tests/v0911_browser.py."""
import json

from playwright.sync_api import expect
from v033_browser import bodies, frame_probe, project, responses, runs, sources, stamp
from v035_browser import click, fit, popup
from v084_browser import started
from v085_browser import Disk, load, main
from v090_browser import floorplan
from v100w2_browser import widths


def first_run(page, url):
    page.context.add_init_script(frame_probe)
    floorplan()
    server = Disk(page, history=[])
    responses["/api/project/mychip/checkpoints"] = []
    load(page, url)
    click(page, "Layout")
    expect(page.locator(".layout-tab .layout-message")).to_contain_text("Select a checkpoint")
    click(page, "Run to GDSII")
    started(page, server)
    # Deliver events only to the owner so the pop-out must use the shared context.
    owner = server.sockets[-1]

    def publish(path, finish=False, node=None):
        if node:
            responses["/api/project/mychip/checkpoints"].append(dict(node_id=node, label=node, def_path=path))
            owner.send(json.dumps(dict(event="node_status_changed", run_id="live", node_id=node, status="succeeded")))
            return
        metrics = dict(runs[0]["metrics"], extra=dict(layout_document=path))
        event = dict(event="run_finished", record=dict(runs[0], run_id="live", metrics=metrics)) if finish else dict(
            event="run_metrics_updated", run_id="live", metrics=metrics)
        owner.send(json.dumps(event))

    return publish


def displayed(page, path):
    expect(page.get_by_label("Workspace artifact path")).to_have_value(path)
    expect(page.locator(".layout-tab .document-id")).to_have_text(path)
    page.wait_for_function("path => framesSent.some(frame => frame.document_id === path)", arg=path)


def live(page, url):
    publish = first_run(page, url)
    publish("2_floorplan.def", node="floorplan")
    displayed(page, "2_floorplan.def")
    child = popup(page, "Layout")
    displayed(child, "2_floorplan.def")
    stages = ["2_floorplan.def", "3_place.def", "4_cts.def", "5_route.def", "6_final.gds"]
    for path in stages[1:]:
        publish(path, node="place" if path == "3_place.def" else None)
        for window in (page, child):
            displayed(window, path)
    page.wait_for_timeout(250)
    for window in (page, child):
        assert window.evaluate("framesSent.map(frame => frame.document_id)") == stages
        window.evaluate("framesSent = []")
    publish("6_final.gds")
    publish("6_final.gds", finish=True)
    expect(page.locator("footer")).not_to_contain_text("Running")
    page.wait_for_timeout(350)
    for window in (page, child):
        expect(window.locator(".layout-tab .document-id")).to_have_text("6_final.gds")
        assert window.evaluate("framesSent.length") == 0
        widths(window)
    print("First run and mid-run pop-out follow every stage with no duplicate frames at finish")


def editors(page, url):
    publish = first_run(page, url)
    child = popup(page, "Layout")
    click(page, "Netlist Inspector")
    click(child, "Floorplan Editor")
    click(child, "I/O Padring")
    publish("2_floorplan.def")
    expect(page.get_by_role("button", name="Run result")).to_have_attribute("title", "2_floorplan.def")
    expect(page.locator(".netlist")).to_be_visible()
    click(page, "GDS/DEF Viewer")
    displayed(page, "2_floorplan.def")
    click(page, "Floorplan Editor")
    click(page, "Bounds")
    page.evaluate("framesSent = []")
    publish("3_place.def")
    publish("6_final.gds", finish=True)
    expect(page.locator("footer")).not_to_contain_text("Running")
    expect(child.get_by_label("Enable Full-Chip Padring")).to_be_enabled()
    expect(page.get_by_label("Die area", exact=True)).to_be_visible()
    for window in (page, child):
        assert window.evaluate("framesSent.length") == 0
        click(window, "GDS/DEF Viewer")
        displayed(window, "6_final.gds")
        assert window.evaluate("framesSent.every(f => f.document_id === '6_final.gds')")
    print("Inspector, Bounds and I/O Padring stay selected and return directly to the current document")


def pin(page, url):
    publish = first_run(page, url)
    publish("2_floorplan.def")
    displayed(page, "2_floorplan.def")
    field = page.get_by_label("Workspace artifact path")
    field.fill("manual.gds")
    field.press("Enter")
    displayed(page, "manual.gds")
    publish("3_place.def")
    expect(page.get_by_role("button", name="Run result")).to_have_attribute("title", "3_place.def")
    expect(field).to_have_value("manual.gds")
    click(page, "Run result")
    displayed(page, "3_place.def")
    publish("6_final.gds", finish=True)
    displayed(page, "6_final.gds")
    print("Manual selection stays pinned until Run result resumes tracking")


def padring(page, url):
    floorplan()
    Disk(page, history=[dict(runs[-1], sources_fingerprint="current")])

    def fingerprint(route):
        plan = route.request.post_data_json["project"].get("floorplan")
        route.fulfill(json=dict(sources_fingerprint="current" if plan is None else "edited"))

    page.route("**/api/project/fingerprint", fingerprint)
    load(page, url)
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "I/O Padring")
    toggle = page.get_by_label("Enable Full-Chip Padring")
    progress = page.locator(".navigator .progress")
    page.route("**/api/flow/plan", lambda r: r.fulfill(status=400, json=dict(error="Invalid padring plan")))
    top = toggle.bounding_box()["y"]
    toggle.check()
    expect(page.locator(".flow-feedback")).to_contain_text("Invalid padring plan")
    assert toggle.bounding_box()["y"] == top
    expect(page.get_by_label("Unsaved project")).to_be_visible()
    expect(progress).to_contain_text("Outdated")
    page.unroute("**/api/flow/plan")
    with page.expect_response("**/api/flow/plan"):
        toggle.uncheck()
    assert bodies("flow/plan")[-1]["floorplan"] is None
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    expect(progress).not_to_contain_text("Outdated")
    assert toggle.bounding_box()["y"] == top
    widths(page)
    print("Padring validation stays in place and disabling an empty plan restores saved inputs")


def undo(page, url):
    floorplan()
    instance = dict(macro_name="ram", instance_name="u0", x_um=10, y_um=20, orientation="N")
    plan = dict(die_area_um=[0, 0, 300, 300], macro_placements=[instance], io_pin_groups=[])
    Disk(page, dict(project, floorplan=plan), [dict(runs[-1], config_snapshot=dict(clock_period_ns=7))])
    load(page, url)
    click(page, "Restore Settings")
    toast = page.locator(".settings-undo")
    expect(toast).to_be_visible()
    for width in (900, 1280, 1600):
        fit(page, width)
        for action in ("Collapse console", "Expand console", "Maximize dock", "Restore dock"):
            click(page, action)
            box = toast.bounding_box()
            assert box["y"] + box["height"] <= page.locator(".dock-head").bounding_box()["y"]
    click(toast, "Undo")
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "Inspector")
    button = page.locator(".fp-legend").get_by_role("button", name="Undo", exact=True)
    x = button.bounding_box()["x"]
    name = page.get_by_label("RTL instance name")
    name.fill("very_long_selected_macro_instance_name")
    name.press("Tab")
    expect(button).to_be_enabled()
    assert button.bounding_box()["x"] == x
    button.click()
    expect(name).to_have_value("u0")
    assert button.bounding_box()["x"] == x
    print("Settings undo clears the log controls and macro undo stays fixed")


def reports(page, url):
    Disk(page)
    responses["/api/rtl/cdc-audit/latest"] = dict(engine="CDC", duration_ms=2, clocks=[], resets=[], matrix=[],
        passed=False, violations=[], warnings=["Submodule fifo is not in the sources"])
    responses["/api/rtl/lint"] = dict(tool_used="Verilator", passed=True, duration_ms=2, error_count=0,
        warning_count=1, issues=[dict(code="UNUSEDSIGNAL", severity="warning", file_path=sources[0],
                                     line=1, column=1, message="Unused signal")])
    point = dict(index=0, label="6 ns", overrides={}, status="failed", error="Failed\n" + "long-path/" * 50)
    responses["/api/sweeps/mychip"] = [dict(project_id="mychip", backend_id="orfs", pdk="sky130hd",
        started_at=stamp, completed=True, cancelled=False, name="Clock", sweep_id="s", axes=[], points=[point])]
    load(page, url)
    expect(page.locator(".audit .digital-badge.amber")).to_have_text("Incomplete")
    page.locator(".navigator").get_by_text("Lint RTL").click()
    badge = page.locator(".lint-results b")
    expect(badge).to_have_text("UNUSEDSIGNAL")
    expect(badge).to_have_css("white-space", "nowrap")
    page.locator(".cm-content").click()
    page.keyboard.press("Control+f")
    fields = page.locator(".cm-search input.cm-textfield")
    expect(fields).to_have_count(2)
    for field in fields.all():
        for attr, value in (("autocapitalize", "off"), ("autocorrect", "off"), ("spellcheck", "false")):
            expect(field).to_have_attribute(attr, value)
    widths(page)
    click(page, "Sweep")
    headers = page.locator(".sweep-results th:nth-child(n+3)")
    expect(headers).to_have_count(2)
    for width in (900, 1280, 1600):
        fit(page, width)
        for header in headers.all():
            expect(header).to_have_css("white-space", "nowrap")
            assert header.bounding_box()["width"] >= 76
    print("Incomplete CDC, lint badges, technical search inputs and numeric sweep headers passed")


if __name__ == "__main__":
    main((live, editors, pin, padring, undo, reports))
