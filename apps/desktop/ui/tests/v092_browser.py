"""Exercise v0.9.2 against the production bundle with python -B tests/v092_browser.py."""
import json
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect
from v033_browser import bodies, check_canvas, frame_probe, responses, runs, sources
from v035_browser import click, fit
from v085_browser import Disk, load, main, path
from v085ams_browser import Lab, chip
from v090tools_browser import change


def widths(page):
    for width in (900, 1280, 1600):
        fit(page, width)
        assert page.evaluate("""() => [...document.querySelectorAll('.notice,.dynamic-power form,.overlay-controls')]
            .every(e => e.scrollWidth <= e.clientWidth)""")


power_url = "/api/digital/dynamic-power"
report = ".openhighway-work/mychip/power/dynamic_power.rpt"
result = dict(project_id="mychip", activity_path="sim/top.saif", format="saif", engine="OpenSTA",
              scope="tb/cpu", stage="post_pnr", duration_ms=840, sources_fingerprint="current",
              annotated_nets=815, total_nets=1000, toggle_coverage_pct=81.5, report_path=report,
              warnings=["Partial activity coverage"],
              dynamic_power=dict(internal_mw=3, switching_mw=2, leakage_mw=0.5, total_mw=5.5),
              static_power=dict(internal_mw=2, switching_mw=1.5, leakage_mw=0.5, total_mw=4),
              dynamic_ir_drop=[dict(net_name="VCC", supply_v=1.8, worst_drop_mv=72, avg_drop_mv=30,
                                    drop_pct=4, passed=True)],
              heatmap=dict(kind="dynamic_ir_drop", label="Dynamic IR Drop", unit="mV", bounds_um=[0, 0, 200, 200],
                           cols=2, rows=2, min_value=0, max_value=72, values=[0, 15, 32, 72]))


class PowerDisk(Disk):
    pending = None
    hold = False

    def api(self, route):
        url = urlsplit(route.request.url)
        if url.path == "/api/viz/document":
            file = parse_qs(url.query)["id"][0]
            return route.fulfill(json=dict(document_id=file, top_cell="mychip", bounds_um=[0, 0, 200, 200],
                                           layers=[], overlay_markers=0, format="oasis" if file.endswith(".oas") else "def",
                                           cell_count=42, instance_count=12840))
        if url.path == power_url and self.hold:
            self.pending = route
            return
        super().api(route)


def power(page, url):
    page.add_init_script(frame_probe)
    server = PowerDisk(page)
    server.files[report] = "Dynamic analysis report"
    responses["/api/waveforms/mychip"] = [dict(path="last.vcd"), dict(path="ignore.fst")]
    responses["/api/files/tree"].append(dict(name="top.saif", path="sim/top.saif", is_dir=False))
    responses[power_url] = result
    responses[power_url + "/cancel"] = dict(cancelled=True)
    load(page, url)
    card = page.locator(".dynamic-power")
    expect(card.get_by_role("button", name="Run Dynamic Power")).to_be_disabled()
    expect(card.locator("datalist option")).to_have_count(2)
    activity = card.get_by_label("Activity file")
    activity.fill("bad.fst")
    click(card, "Run Dynamic Power")
    expect(card.get_by_role("alert")).to_contain_text(".saif")
    activity.fill("sim/top.saif")
    card.get_by_label("Scope", exact=True).fill("tb/cpu")
    card.get_by_label("Start (ns)").fill("0")
    card.get_by_label("End (ns)").fill("15.5")
    card.get_by_label("Run Dynamic IR Drop (PDNSim)").check()
    card.get_by_label("Supply Net").fill("VCC")
    click(card, "Run Dynamic Power")
    expect(card).to_contain_text("Toggle Coverage 81.5%")
    expect(card).to_contain_text("815 / 1000")
    expect(card).to_contain_text("Partial activity coverage")
    expect(card.get_by_role("table", name="Dynamic vs Static (Vectorless) Power")).to_contain_text("+37.5%")
    expect(card.get_by_role("table", name="Dynamic IR Drop")).to_contain_text("Pass")
    req, = bodies("digital/dynamic-power")
    assert req.pop("project")["id"] == "mychip"
    assert req == dict(activity_path="sim/top.saif", format="saif", scope="tb/cpu", time_window_ns=[0, 15.5],
                       run_dynamic_ir_drop=True, supply_net="VCC"), req
    widths(page)
    click(card, "Open report")
    expect(page.locator(".cm-content")).to_contain_text("Dynamic analysis report")
    click(page, "Layout")
    field = page.get_by_label("Workspace artifact path")
    field.fill("out/top.oas")
    page.evaluate("window.framesSent = []; window.draws = 0")
    field.press("Enter")
    pill = page.locator(".layout-metadata")
    expect(pill).to_have_text("OASIS · 42 cells · 12,840 insts")
    check_canvas(page)
    widths(page)
    assert pill.evaluate("e => e.scrollWidth === e.clientWidth && getComputedStyle(e).whiteSpace === 'nowrap'")
    page.evaluate("window.framesSent = []")
    click(page, "PPA & Timing")
    click(card, "View Dynamic IR Heatmap")
    heat = page.get_by_role("combobox", name="Heatmap")
    expect(heat).to_have_value("dynamic_ir_drop")
    heat.select_option("")
    heat.select_option("dynamic_ir_drop")
    page.wait_for_timeout(350)
    assert page.evaluate("framesSent.length") == 0
    click(page, "PPA & Timing")
    server.hold = True
    activity.fill("last.vcd")
    click(card, "Run Dynamic Power")
    click(card, "Cancel")
    expect(card).to_contain_text("Cancelled")
    server.pending.fulfill(json=dict(result, engine="late response"))
    expect(card).not_to_contain_text("late response")
    responses[power_url + "/mychip"] = result
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="updated")
    page.reload()
    expect(card.locator(".amber.digital-badge")).to_have_text("Outdated")
    expect(activity).to_have_value("sim/top.saif")
    # Planning replaces the initial event socket. Send the file change once the new one is connected.
    expect(page.locator("footer")).to_contain_text("Ready")
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="current")
    change(server, sources[0])
    expect(card.locator(".amber.digital-badge")).to_have_count(0)
    print("Power inputs, comparison, cancellation, restore, freshness, OASIS, reprojection and zero extra frames")


def mixed(page, url):
    Lab(page, chip("mixed_signal"))
    responses[power_url] = dict(result, activity_path="manual.VCD", format="vcd", dynamic_ir_drop=[], heatmap=None,
                                static_power=None, stage="post_synth", warnings=["No routed design available"])
    load(page, url)
    card = page.locator(".dynamic-power")
    card.get_by_label("Activity file").fill("manual.VCD")
    click(card, "Run Dynamic Power")
    expect(card).to_contain_text("No routed design available")
    expect(card).to_contain_text("Post-Synthesis")
    expect(card.get_by_role("button", name="View Dynamic IR Heatmap")).to_have_count(0)
    req, = bodies("digital/dynamic-power")
    assert req.pop("project")["domain"] == "mixed_signal"
    assert req == dict(activity_path="manual.VCD", format="vcd", run_dynamic_ir_drop=False)
    widths(page)
    print("Mixed-signal VCD analysis with no vectorless baseline or routed heatmap")


def lec(page, url):
    server = Disk(page)
    server.files[".openhighway-work/mychip/lec/lec_post_pnr.json"] = json.dumps(dict(
        passed=True, target_stage="post_pnr", sources_fingerprint="proof", engine="EQY", netlist_path="6_final.v",
        detail="Equivalence proven.", duration_ms=322, checked_points=25, unproven_points=0))
    fingerprints = responses["/api/project/fingerprint"] = dict(sources_fingerprint="proof",
        lec_post_synth_fingerprint="proof", lec_post_pnr_fingerprint="new")
    load(page, url)
    card = page.locator(".lec")
    badge = card.locator(".digital-badge.amber")
    expect(badge).to_have_text("Outdated")
    expect(card).to_contain_text("rerun LEC")
    fingerprints.update(lec_post_pnr_fingerprint="proof", lec_post_synth_fingerprint="other")
    change(server, sources[0])
    expect(badge).to_have_count(0)
    expect(card).to_contain_text("Pass")
    fingerprints.update(lec_post_pnr_fingerprint="eco")
    server.send(event="run_started", run_id="live", graph=responses["/api/flow/plan"])
    server.send(event="run_finished", record=dict(runs[-1], run_id="live", label="ECO"))
    expect(badge).to_have_text("Outdated")
    widths(page)
    print("#148 restored proof follows target-specific fingerprints on RTL and flow changes")


def variables(page, url):
    server = Disk(page)
    responses["/api/schema/orfs"]["sections"][0]["fields"].append(dict(
        key="extra_json", label="Extra JSON", default_value={}, field_type=dict(type="key_value_map")))
    load(page, url)
    click(page, "Flow Config")
    field = page.get_by_label("Extra JSON")
    field.fill('{"unfinished":')
    expect(page.get_by_label("Unsaved project")).to_be_visible()
    click(page, "PPA & Timing")
    page.keyboard.press("Control+s")
    error = page.locator(".extra-error")
    expect(error).to_contain_text("Invalid JSON")
    expect(page.get_by_text("All changes are already saved.")).to_have_count(0)
    click(error, "Open Flow Config")
    expect(field).to_have_value('{"unfinished":')
    click(page, "PPA & Timing")
    click(page, "Run to GDSII")
    expect(field).to_be_visible()
    widths(page)
    assert not bodies("flow/run") and not bodies("project/preflight") and server.clock == 0
    field.fill('{"fixed":true}')
    expect(error).to_have_count(0)
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk()["config"]["extra_json"] == {"fixed": True}
    click(page, "Run to GDSII")
    expect(page.locator("footer")).to_contain_text("Running")
    assert bodies("flow/run")
    print("#150 invalid extra JSON is dirty, blocks Save and Run, and can be repaired")


class BrokenDisk(Disk):
    def api(self, route):
        if urlsplit(route.request.url).path == "/api/project/open":
            try:
                self.disk()
            except json.JSONDecodeError:
                return route.fulfill(status=400, json=dict(error="expected value at line 1 column 1"))
        super().api(route)


def broken(page, url):
    server = BrokenDisk(page)
    load(page, url)
    saved = server.files[path]
    server.files[path] = "<<<<<<< HEAD\n" + saved
    change(server, path)
    alert = page.locator(".broken-project")
    expect(alert).to_contain_text("cannot be parsed")
    widths(page)
    click(alert, "Open .ohw in Sources")
    expect(page.locator(".cm-content")).to_contain_text("<<<<<<< HEAD")
    click(alert, "Dismiss")
    expect(alert).to_have_count(0)
    click(page, "Run to GDSII")
    expect(alert).to_be_visible()
    assert not bodies("flow/run")
    click(alert, "Dismiss")
    server.files[path] = "{"
    change(server, path)
    expect(alert).to_be_visible()
    click(alert, "Overwrite disk with current settings")
    expect(alert).to_have_count(0)
    assert server.disk()["id"] == "mychip" and server.clock == 1
    server.files[path] = "broken"
    change(server, path)
    expect(alert).to_be_visible()
    server.files[path] = saved
    change(server, path)
    expect(alert).to_have_count(0)
    print("#151 merge conflicts, dismissal, blocked runs, overwrite and external recovery")


if __name__ == "__main__":
    main((power, mixed, lec, variables, broken))
