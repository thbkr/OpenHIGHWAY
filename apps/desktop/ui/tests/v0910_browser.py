"""Run against the production bundle with python -B tests/v0910_browser.py."""
import re

from playwright.sync_api import expect
from v033_browser import bodies, frame_probe, project, responses, runs, sources, stamp
from v035_browser import click, fit, popup, run_unsaved
from v084_browser import started
from v085_browser import Disk, load, main
from v085ams_browser import Lab, chip, corner, netlist, record
from v090_browser import floorplan
from v090tools_browser import change
from v100w2_browser import widths


def lvs(page, url):
    latest = dict(runs[-1], metrics=dict(runs[-1]["metrics"], digital=dict(lvs_errors=None)))
    server = Disk(page, history=[runs[0], latest])
    saved = responses["/api/signoff/lvs/mychip"] = dict(supported=True, passed=True, error_count=0,
        detail="Bound to this run", mismatches=[], duration_ms=5, run_id="r1")
    card = page.locator(".lvs-results")
    load(page, url)
    expect(card).to_have_count(0)
    del saved["run_id"]
    page.reload()
    expect(page.locator("footer")).to_contain_text("Ready")
    expect(card).to_have_count(0)
    digital = responses["/api/project/open"]["runs"][-1]["metrics"]["digital"]
    digital["lvs_errors"] = 0
    page.reload()
    expect(card).to_contain_text("Circuits match")
    digital["lvs_errors"] = None
    saved.update(run_id="r2", sources_fingerprint="old")
    page.reload()
    expect(card.locator("summary .stale-badge")).to_have_text("Outdated")
    expect(page.locator("footer")).to_contain_text("Ready")
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="old")
    change(server, sources[0])
    expect(card.locator(".stale-badge")).to_have_count(0)
    click(page, "Flow Config")
    page.locator("#design-top").fill("another_top")
    click(page, "PPA & Timing")
    expect(card).to_have_count(0)
    print("Saved LVS checks run, legacy metric, top and live fingerprint")


def lvs_switch(page, url):
    Lab(page, chip("mixed_signal", source_files=[netlist, "core.v"]), [runs[-1]])
    page.on("dialog", lambda d: d.accept())
    pending = []
    route = "**/api/signoff/lvs/mychip"
    page.route(route, lambda request: pending.append(request))
    load(page, url)
    assert not pending
    backend = page.get_by_label("Backend", exact=True)
    with page.expect_request(route):
        backend.select_option("orfs")
    expect(backend).to_have_value("orfs")
    backend.select_option("spice")
    expect(backend).to_have_value("spice")
    with page.expect_request(route):
        backend.select_option("orfs")
    expect(backend).to_have_value("orfs")
    assert len(pending) == 2
    saved = dict(run_id=runs[-1]["run_id"], supported=True, passed=False, error_count=1,
                 detail="Current report", mismatches=[], duration_ms=5)
    card = page.locator(".lvs-results")
    pending[1].fulfill(json=saved)
    expect(card).to_contain_text("Current report")
    with page.expect_response(route):
        pending[0].fulfill(json=dict(saved, detail="Obsolete report"))
    widths(page)
    expect(card).to_contain_text("Current report")
    expect(card).not_to_contain_text("Obsolete report")
    print("SPICE to ORFS fetches saved LVS and ignores a late reply from the previous backend session")


def delayed_history(page, url):
    server = Disk(page, history=[])
    responses["/api/signoff/lvs/mychip"] = dict(run_id="r1", supported=True, passed=True, error_count=0,
        detail="Stored before opening", mismatches=[], duration_ms=4)
    with page.expect_response("**/api/signoff/lvs/mychip"):
        load(page, url)
    card = page.locator(".lvs-results")
    expect(card).to_have_count(0)
    server.send(event="run_finished", record=runs[0])
    expect(card).to_contain_text("Circuits match")
    server.send(event="run_finished", record=runs[1])
    expect(card).to_have_count(0)
    assert len(bodies("signoff/lvs/mychip")) == 1
    print("One saved LVS fetch follows delayed history and disappears on the next run")


def trial_errors(page, url):
    Disk(page)
    error = "synth: runtime execution error: Docker is stopped\nCommand: colima start"
    job = dict(project_id="mychip", backend_id="orfs", pdk="sky130hd", started_at=stamp, completed=True, cancelled=False)
    point = dict(index=0, label="6 ns", overrides=dict(clock_period_ns=6), status="failed", error=error)
    responses["/api/sweeps/mychip"] = [dict(job, name="Clock", sweep_id="s", axes=[], points=[point])]
    trial = dict(point, index=1, rationale="Baseline", constraints_met=False)
    tune = dict(job, tune_id="env", objective="min_area", knobs=[], max_trials=2, completed_trials=2,
                converged=False, trials=[trial, dict(trial, index=2, error="IO error: cannot start Docker")])
    responses["/api/autotune"] = [tune, dict(tune, tune_id="mixed", trials=[trial, dict(trial, index=2, error="Timing violation")])]
    load(page, url)
    click(page, "Sweep")
    for selector in (".sweep-results", ".tuner"):
        if selector == ".tuner":
            click(page, "Auto-Tune")
        detail = page.locator(selector + " .trial-error").first
        expect(detail).to_have_css("white-space", "pre-line")
        assert detail.inner_text().splitlines() == error.splitlines()
        widths(page)
    panel = page.locator(".tuner")
    expect(panel).to_contain_text("Trials could not run because the execution environment failed. "
                                 "Review the error below and check Environment Doctor before retrying.")
    expect(panel).not_to_contain_text("relax the constraints")
    page.get_by_label("Auto-Tune history").select_option("mixed")
    expect(panel).to_contain_text("No trial met the constraints. Review failed trials or relax the constraints before retrying.")
    print("Sweep and Auto-Tune show multiline diagnostics and distinguish infrastructure from mixed failures")


def revert(page, url):
    floorplan()
    server = Disk(page, history=[dict(runs[-1], sources_fingerprint="current")])

    def fingerprint(route):
        value = route.request.post_data_json["project"]
        same = value["config"] == project["config"] and value.get("floorplan") is None
        route.fulfill(json=dict(sources_fingerprint="current" if same else "edited"))

    page.route("**/api/project/fingerprint", fingerprint)
    load(page, url)
    progress = page.locator(".navigator .progress")
    click(page, "Flow Config")
    period = page.get_by_label("Clock Period", exact=True)
    for value in ("7", "10"):
        with page.expect_response("**/api/flow/plan"):
            period.fill(value)
        if value == "7":
            expect(progress).to_contain_text("Outdated")
        else:
            expect(progress).not_to_contain_text("Outdated")
    assert bodies("flow/plan")[-1]["config"] == server.disk()["config"]
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "Bounds")
    page.get_by_label("Die area", exact=True).fill("0 0 200 200")
    with page.expect_response("**/api/flow/plan"):
        click(page, "Apply bounds")
    expect(page.get_by_label("Unsaved project")).to_be_visible()
    expect(progress).to_contain_text("Outdated")
    with page.expect_response("**/api/flow/plan"):
        click(page, "Clear bounds · Use Core Utilization")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert bodies("flow/plan")[-1]["floorplan"] is None
    expect(progress).not_to_contain_text("Outdated")
    click(page, "Run to GDSII")
    started(page, server)
    sent = bodies("flow/run")[-1]["project"]
    assert sent["floorplan"] is None and sent["config"] == project["config"]
    assert not bodies("project/save")
    print("Plan and run requests omit reverted defaults and send Auto after Clear bounds")


def restore(page, url):
    plan = dict(die_area_um=[0, 0, 900, 900], macro_placements=[], io_pin_groups=[dict(edge="west", patterns=["a"])])
    auto = dict(macro_placements=[], io_pin_groups=[])
    Disk(page, dict(project, floorplan=plan), [dict(runs[0], config_snapshot={"clock_period_ns": 7}, floorplan_snapshot=auto)])
    load(page, url)
    panes = page.locator(".panes")
    before = panes.bounding_box()
    with page.expect_response("**/api/flow/plan"):
        click(page, "Restore Settings")
    notice = page.locator(".settings-undo")
    expect(notice).to_contain_text("Floorplan")
    assert bodies("flow/plan")[-1]["floorplan"] is None
    assert panes.bounding_box() == before
    with page.expect_response("**/api/flow/plan"):
        click(notice, "Undo")
    assert bodies("flow/plan")[-1]["floorplan"] == plan
    assert panes.bounding_box() == before
    print("Recorded Auto restores and undoes without moving the workspace")


def live(page, url):
    page.context.add_init_script(frame_probe)
    floorplan()
    server = Disk(page)
    responses["/api/backends"][0]["supported_pdks"].append("asap7")
    checkpoints = responses["/api/project/mychip/checkpoints"] = []
    load(page, url)
    page.get_by_label("PDK", exact=True).select_option("asap7")
    run_unsaved(page, "Run to GDSII")
    started(page, server)
    assert server.disk()["pdk"] == "sky130hd" and not bodies("project/save")

    def complete(node, path):
        checkpoints.append(dict(node_id=node, label=node, def_path=path + ".def", odb_path=path + ".odb"))
        server.send(event="node_status_changed", run_id="live", node_id=node, status="succeeded")
        for ext in ("def", "odb"):
            expect(page.locator(f'.stage-files [title="{path}.{ext}"]')).to_be_visible()

    complete("synth", "1_synth")
    expect(page.locator(".resume-stage").first).to_be_visible()
    click(page, "Layout")
    child = popup(page, "Layout")
    for window in (page, child):
        click(window, "Floorplan Editor")
        click(window, "Bounds")
        window.evaluate("framesSent = []")
    complete("floorplan", "results/asap7/2_floorplan")
    for window in (page, child):
        expect(window.get_by_label("Die area", exact=True)).to_be_visible()
        click(window, "I/O Padring")
    complete("place", "results/asap7/3_place")
    for window in (page, child):
        expect(window.locator(".padring")).to_be_visible()
        assert window.evaluate("framesSent.length") == 0
    for window in (page, child):
        click(window, "GDS/DEF Viewer")
        expect(window.get_by_label("Stage checkpoint")).to_contain_text("3_place.def")
    child.close()
    page.get_by_label("Stage checkpoint").select_option("results/asap7/2_floorplan.def")
    page.wait_for_function("draws > 0")
    page.wait_for_timeout(250)
    page.evaluate("framesSent = []")
    metrics = dict(runs[0]["metrics"], extra=dict(layout_document="results/asap7/4_cts.def",
        limit_violations=dict(max_transition_violations=3, max_capacitance_violations=2)))
    server.send(event="run_metrics_updated", run_id="live", metrics=metrics)
    expect(page.get_by_role("button", name="Run result")).to_have_attribute("title", "results/asap7/4_cts.def")
    page.wait_for_timeout(300)
    expect(page.get_by_label("Workspace artifact path")).to_have_value("results/asap7/2_floorplan.def")
    assert page.evaluate("framesSent.length") == 0
    server.send(event="run_finished", record=dict(runs[0], pdk="asap7", run_id="live", metrics=metrics))
    for target in ("3 Slew", "2 Capacitance"):
        expect(page.locator("footer")).to_contain_text(target)
        expect(page).to_have_title(re.compile(target))
    print("Unsaved PDK checkpoints, main and detached sub-tabs, zero extra frames and ORFS limits passed")


def find(page, url):
    Disk(page)
    load(page, url)
    click(page, "Sources")
    page.locator(".cm-content").click()
    page.keyboard.press("Control+f")
    bar = page.locator(".cm-search")
    expect(bar).to_be_visible()
    for width in (900, 1280, 1600):
        fit(page, width)
        assert bar.evaluate("""bar => {
          const buttons = [...bar.querySelectorAll('.cm-button')];
          const row = nodes => new Set(nodes.map(el => el.offsetTop)).size === 1;
          return buttons.length === 5 && row(buttons.slice(0,3)) && row(buttons.slice(3)) &&
            buttons.every(el => el.clientHeight >= 20) && bar.scrollWidth <= bar.clientWidth;
        }""")
    print("CodeMirror search and replace buttons stay inline at all widths")


def matrix(page, url):
    name = "ff_m40c"
    run = record("pvt", [corner(name, 1.8, custom_specs={f"metric_{i}": i for i in range(20)})])
    run["metrics"]["extra"]["corner_summary"]["ranges"]["dc_gain_db"] = dict(min=65, min_corner=name)
    Lab(page, chip(), [run])
    load(page, url)
    table = page.get_by_role("table", name="PVT corner matrix")
    for width in (900, 1280, 1600):
        fit(page, width)
        assert table.evaluate("""table => {
          const scroll = table.parentElement;
          scroll.scrollLeft = scroll.scrollWidth;
          return scroll.scrollLeft > 0 && [...table.rows].every(row => {
            const cell = row.cells[0];
            return Math.abs(cell.getBoundingClientRect().left - scroll.getBoundingClientRect().left) <= 1 &&
              getComputedStyle(cell).backgroundColor !== 'rgba(0, 0, 0, 0)';
          });
        }""")
        expect(page.locator(".range code")).to_have_css("white-space", "nowrap")
    print("Corner names remain visible on horizontal scroll and stay on one line")


def typical(page, url):
    server = Disk(page, dict(project, backend_id="librelane"), [])
    responses["/api/backends"].append(dict(id="librelane", supported_domains=["digital"], supported_pdks=["sky130hd"]))
    responses["/api/schema/librelane"] = dict(backend_id="librelane", sections=[])
    responses["/api/flow/plan"]["backend_id"] = "librelane"
    load(page, url)
    click(page, "Run to GDSII")
    started(page, server)
    metrics = dict(extra={}, analog_corners=[], digital=dict(wns_ns=1, tns_ns=0, fmax_mhz=75, total_power_mw=6))
    server.send(event="run_metrics_updated", run_id="live", metrics=metrics)
    for label in ("WNS / TNS", "Fmax", "Total power"):
        expect(page.locator(".metric").filter(has_text=label)).to_contain_text("Current stage (typical)")
    widths(page)
    server.send(event="run_finished", record=dict(runs[0], backend_id="librelane", run_id="live", metrics=metrics))
    expect(page.locator(".metrics")).not_to_contain_text("Current stage (typical)")
    print("LibreLane timing and power distinguish live metrics from signoff")


if __name__ == "__main__":
    main((lvs, lvs_switch, delayed_history, trial_errors, revert, restore, live, find, matrix, typical))
