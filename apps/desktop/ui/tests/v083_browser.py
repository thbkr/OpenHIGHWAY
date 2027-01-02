"""Run against the production bundle with python -B tests/v083_browser.py."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread

from playwright.sync_api import expect, sync_playwright
from v033_browser import project, responses, runs, serve, stamp
from v035_browser import click, popup
from v070_browser import dist, probe, widths
from v081_browser import open_project
from v082_browser import create_mixed, mock_asset


def menus(page):
    def check(digital, analog):
        def button(name, shown):
            control = page.get_by_role("button", name=name, exact=True)
            if shown:
                expect(control).to_be_visible()
            else:
                expect(control).to_have_count(0)

        click(page, "Sources")
        button("Reveal in File Manager", True)
        for name in ("Auto-Detect RTL", "Import .f Filelist", "Packages First"):
            button(name, digital)
        click(page, "Layout")
        button("Xschem", analog)
        for name in ("Floorplan Editor", "Netlist Inspector", "OpenROAD GUI"):
            button(name, digital)
        if digital:
            click(page, "Floorplan Editor")
            button("I/O Padring", True)
            button("Hard Macro Packager", analog)
        else:
            button("I/O Padring", False)

    check(True, False)
    page.get_by_label("Project", exact=True).select_option("demo-opamp_top")
    check(False, True)
    create_mixed(page)
    check(True, True)
    print("Digital, analog and mixed menus and Linux file manager passed")


def spacing(page):
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "I/O Padring")
    panel = page.locator(".padring")
    panel.get_by_label("Enable Full-Chip Padring").check()
    for name, n in [("Die Width", 1600), ("Die Height", 1200), ("Pad Ring Margin", 120)]:
        panel.get_by_label(name).fill(str(n))
    for _ in range(3):
        click(panel, "Add Pad")
    pads = panel.locator("svg [data-role]")
    centers = "groups => groups.map(g => g.transform.baseVal.getItem(0).matrix.e)"
    left, middle, right = pads.evaluate_all(centers)
    width = pads.first.locator("rect").evaluate("r => r.width.baseVal.value")
    # The 1600 µm edge spans 320 SVG units with 24 units reserved at either end.
    assert abs((left - width / 2 - 24) - (middle - left - width)) < 0.001
    assert abs(left + right - 320) < 0.001
    panel.get_by_label("Pad Pitch").fill("200")
    assert pads.evaluate_all(centers) == [120, 160, 200]
    print("SVG pads leave equal free gaps and center a fixed pitch")


def preflight(page):
    page.get_by_label("Project", exact=True).select_option("demo-counter")
    click(page, "Layout")
    click(page, "Floorplan Editor")
    page.get_by_label("LEF abstract").fill("macros/sram.lef")
    page.get_by_label("GDS layout").fill("macros/sram.gds")
    page.get_by_label("Liberty (optional)").fill("macros/sram.lib.gz")
    click(page, "+ Add Macro")
    click(page, "Flow Config")
    page.locator(".file-button").click()
    click(page, "Preflight")
    badge = page.locator(".preflight-issue small.amber").first
    expect(badge).to_have_text("warning")
    widths(page)
    assert badge.evaluate("""el => getComputedStyle(el).whiteSpace === 'nowrap' &&
      getComputedStyle(el).flexShrink === '0' && el.scrollWidth <= el.clientWidth""")
    print("Compressed Liberty and non-wrapping Preflight warning passed")


def overlays(page):
    page.evaluate(probe, mock_asset)
    page.evaluate("""async path => {
      const proto = (await import(path)).MockTransport.prototype;
      const get = proto.getLayoutOverlays;
      proto.getLayoutOverlays = async function(id) {
        const result = await get.call(this, id);
        const ir = result.heatmaps[0];
        result.heatmaps.splice(0, 1, {...ir, label: 'IR Drop (VDD)'}, {...ir, label: 'IR Drop (VSS)', max_value: 141});
        return result;
      };
    }""", mock_asset)
    click(page, "Layout")
    page.get_by_label("Timing Paths", exact=True).check()
    page.wait_for_function("draws > 0 && texts.includes('5')")
    page.wait_for_timeout(240)
    baseline = page.evaluate("framesSent.length")
    canvas = page.get_by_label("Binary RGBA8 layout").locator("visible=true")
    click(page, "Ruler")
    canvas.click(position=dict(x=70, y=80))
    canvas.click(position=dict(x=160, y=140))
    expect(page.locator(".ruler-readout")).to_contain_text("µm")
    click(page, "Ruler")
    assert page.evaluate("framesSent.length") == baseline
    for net, peak in [("VDD", 108), ("VSS", 141)]:
        page.evaluate("texts = []")
        page.get_by_label("Heatmap").select_option(label=f"IR Drop ({net})")
        page.wait_for_function("peak => texts.some(s => s.endsWith('→ ' + peak + ' mV'))", arg=peak)
        assert page.evaluate("framesSent.length") == baseline
    click(page, "Inspect")
    canvas.click()
    expect(page.locator(".cell-inspector")).to_contain_text("dfxtp_1")
    page.wait_for_timeout(240)
    assert page.evaluate("framesSent.length") == baseline
    controls = page.locator(".overlay-controls")
    for rank in (1, 2):
        path = controls.locator("button").filter(has_text=f"#{rank}")
        path.click()
        expect(path).to_have_attribute("aria-pressed", "true")
        expect(controls.locator("h3")).to_contain_text("4/6")
        expect(controls.locator("[aria-pressed=true]")).to_have_count(1)
    click(controls, "Show all paths")
    expect(controls.locator("h3")).to_contain_text("6/6")
    hint = "Enable Sync Camera in a split or detached Layout view to sync"
    page.get_by_label("Sync Camera").check()
    expect(controls).to_contain_text(hint)
    widths(page)
    click(page, "Split View")
    page.get_by_label("Right tab").select_option("Layout")
    page.locator(".layout-tab").last.get_by_label("Sync Camera").check()
    expect(page.get_by_text(hint)).to_have_count(0)
    widths(page)
    click(page, "Split View")
    expect(controls).to_contain_text(hint)
    child = popup(page, "Layout")
    child.get_by_label("Sync Camera").check()
    expect(controls).not_to_contain_text(hint)
    widths(child, (520, 1120))
    child.close()
    expect(controls).to_contain_text(hint)
    print("Both IR nets, Ruler and Inspect +0 frames, path isolation/reset and peer hints with 0px overflow passed")


def lec(page):
    card = page.locator(".lec")
    click(card, "Run LEC")
    expect(page.locator(".logs")).to_contain_text("golden RTL")
    expect(page.locator(".logs")).to_contain_text("Writing GDSII")
    print("LEC preserved preceding flow logs")


def history(page, url):
    field = dict(key="clock_period_ns", label="Clock Period", default_value=10, description="Period",
                 field_type=dict(type="float", min=1, max=100, step=.1))
    responses["/api/schema/orfs"]["sections"] = [dict(id="clock", title="Clock", fields=[field])]
    responses["/api/rtl/scan"] = dict(modules=[], clocks=[])
    report = dict(sta_corners=[dict(corner_name="fast_0C", passed=True, setup_wns_ns=0.11)])
    responses["/api/project/mychip/report"] = report
    records = [dict(runs[0], succeeded=False),
               dict(runs[1], succeeded=False, duration_secs=125)]
    page.route("**/api/**/r1/logs", lambda r: r.fulfill(json=[
        dict(timestamp=stamp, seq=1, severity="warning", text="cancelled", node_id="synth")]))
    page.route("**/api/**/r2/logs", lambda r: r.fulfill(json=[
        dict(timestamp=stamp, seq=1, severity="error", text="Tool failed", node_id="place")]))
    open_project(page, url, project, records)
    progress = page.locator(".navigator .progress")
    expect(progress).to_contain_text("02:05")
    expect(progress).to_contain_text("Flow failed")
    expect(page.locator(".stage .failed")).to_have_count(1)
    expect(page.locator(".comparison .digital-badge.muted")).to_have_text("Cancelled")
    click(page, "PVT corners")
    expect(page.locator(".comparison")).to_contain_text("fast_0C")
    expect(page.locator(".comparison")).not_to_contain_text("DC gain")
    widths(page)
    click(page, "Run comparison")
    report["sta_corners"] = []
    click(page, "PVT corners")
    expect(page.locator(".comparison")).to_contain_text("No timing corners reported")
    click(page, "Flow Config")
    expect(page.locator(".sdc-note")).to_contain_text("user.sdc")
    progress.evaluate("""el => {
        window.reset = false;
        new MutationObserver(() => { if (!el.textContent.includes("2 / 3")) window.reset = true; })
          .observe(el, {childList:true, subtree:true, characterData:true});
    }""")
    with page.expect_response("**/api/flow/plan"):
        page.get_by_label("Clock Period", exact=True).fill("15")
    expect(page.locator(".stage .failed")).to_have_count(1)
    assert not page.evaluate("window.reset")
    responses["/api/autotune"] = [dict(project_id="mychip", tune_id="no-pass", backend_id="orfs", pdk="sky130hd",
        objective="min_area", started_at=stamp, max_trials=3, completed_trials=3, trials=[], converged=False,
        cancelled=False, completed=True, knobs=[])]
    click(page, "Sweep")
    click(page, "Auto-Tune")
    expect(page.locator(".tuner").get_by_role("status")).to_have_text("No valid trial")
    expect(page.get_by_role("button", name="Apply Best Settings")).to_be_disabled()
    print("Archived outcomes, digital STA, SDC override, config replan and unmet constraints passed")


def librelane(page, url):
    chip = dict(project, backend_id="librelane", pdk="sky130A", config=dict(PNR_SDC_FILE="timing.sdc"))
    fields = [
        dict(key="CLOCK_PERIOD", label="Clock Period", default_value=10,
             field_type=dict(type="float", min=1, max=100, step=.1)),
        dict(key="FP_CORE_UTIL", label="Core Utilization", default_value=None,
             field_type=dict(type="float", min=1, max=100, step=1))]
    schema = dict(backend_id="librelane", sections=[dict(id="pnr", title="Physical", fields=fields)])
    page.route("**/api/schema/librelane", lambda r: r.fulfill(json=schema))
    responses["/api/rtl/scan"] = dict(modules=[], clocks=[])
    open_project(page, url, chip, [])
    click(page, "Sweep")
    expect(page.get_by_label("FP_CORE_UTIL values")).to_have_value("50, 51, 52")
    expect(page.get_by_role("button", name="Run Sweep")).to_be_enabled()
    click(page, "Flow Config")
    expect(page.locator(".sdc-note")).to_contain_text("timing.sdc")
    print("LibreLane sweep opened with valid optional utilization and PNR_SDC_FILE override")


def analog(page, url):
    chip = dict(project, domain="analog", backend_id="spice", pdk="sky130A", config={},
                analog_setup=dict(measurements=[dict(name="delay", unit="s", analysis="tran", expression="delay")]))
    corner = dict(corner_name="tt", process="tt", voltage_v=1.8, temperature_c=25, passed=True,
                  ugbw_hz=120030000, custom_specs={"delay": 9.61174e-11})
    record = dict(runs[0], backend_id="spice", pdk="sky130A", metrics=dict(analog_corners=[corner], extra={}))
    stat = dict(name="delay", mean=9.61174e-11, std_dev=1e-12, min=9e-11, max=1e-10, p05=9e-11,
                median=9.6e-11, p95=1e-10, sigma3_low=9e-11, sigma3_high=1e-10, sample_count=3,
                bins=[dict(low=9e-11, high=1e-10, count=3, pass_count=3)])
    responses["/api/analog/monte-carlo"] = [dict(mc_id="delay", project_id=chip["id"], started_at=stamp,
        corner="tt", mode="process", completed_trials=3, total_trials=3, completed=True, seed=12,
        stats=[stat], cancelled=False,
        trials=[dict(index=i, seed=i, succeeded=True, passed=True, measurements={stat["name"]: stat["mean"]}) for i in range(3)])]
    page.route("**/api/analog/op-report", lambda r: r.fulfill(status=404, json=dict(error="not found")))
    open_project(page, url, chip, [record])
    table = page.get_by_label("PVT corner matrix")
    expect(table).to_contain_text("120.03 MHz")
    expect(table).to_contain_text("96.1174 ps")
    widths(page)
    click(page, "Sweep")
    click(page, "Monte Carlo")
    expect(page.locator(".ade-stats")).to_contain_text("96.1174 ps")
    widths(page)
    print("Analog KPIs and configured .meas units in the dashboard and Monte Carlo passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        url = f"http://127.0.0.1:{server.server_port}/"
        for case in (menus, spacing, preflight, overlays, lec, history, librelane, analog):
            page = browser.new_page(viewport={"width": 1440, "height": 900})
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            if case in (history, librelane, analog):
                page.route("**/api/**", serve)
                case(page, url + "?mode=http")
            else:
                page.goto(url + "?mode=mock")
                expect(page.locator(".thumbnail canvas")).to_be_visible()
                case(page)
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
