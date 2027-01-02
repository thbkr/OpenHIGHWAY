"""Run after npm run build with python -B tests/v050_browser.py."""
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import which
from threading import Thread

from playwright.sync_api import sync_playwright, expect
from v033_browser import bodies, project, recent, responses, serve, stamp
from v035_browser import click, fit, popup


def widths(page, sizes=(900, 1280, 1600)):
    for width in sizes:
        fit(page, width)
        overflow = page.evaluate("""() => [...document.querySelectorAll(
          '.ade,.ade-fields,.ade-card,.ade-row,.ade-stats,.ade-plot,.sch-view'
        )].filter(el => el.clientWidth && el.scrollWidth > el.clientWidth)
          .map(el => [el.className, el.scrollWidth - el.clientWidth])""")
        assert not overflow, (width, overflow)


def drag(page, locator):
    box = locator.bounding_box()
    x, y = box["x"] + box["width"] / 2, box["y"] + box["height"] / 2
    page.mouse.move(x, y)
    page.mouse.down()
    page.mouse.move(x + 45, y + 15, steps=4)
    page.mouse.up()


def layout(page):
    click(page, "Layout")
    canvas = page.get_by_label("Binary RGBA8 layout").locator("visible=true")
    page.wait_for_function("framesRendered > 0")
    page.wait_for_timeout(200)
    before = page.evaluate("framesRendered")
    canvas.click()
    page.keyboard.press("r")
    canvas.click(position=dict(x=45, y=50))
    canvas.click(position=dict(x=125, y=105))
    expect(page.locator(".ruler-readout")).to_contain_text("µm")
    page.keyboard.press("Escape")
    page.wait_for_timeout(200)
    assert page.evaluate("framesRendered") == before
    for gesture in ("zoom", "pan"):
        canvas.hover()
        page.evaluate("draws = 0; framesRendered = 0")
        if gesture == "zoom":
            page.mouse.wheel(0, -130)
        else:
            drag(page, canvas)
        page.wait_for_function("draws > 0 && framesRendered >= 1")
        page.wait_for_timeout(300)
    print("Mock Layout ruler +0 frames and pan/zoom redraws passed")


def analog(page, url):
    page.add_init_script("""
      window.framesRendered = 0; window.draws = 0;
      const put = CanvasRenderingContext2D.prototype.putImageData;
      const draw = CanvasRenderingContext2D.prototype.drawImage;
      CanvasRenderingContext2D.prototype.putImageData = function(...args) {
        window.framesRendered++; return put.apply(this, args);
      };
      CanvasRenderingContext2D.prototype.drawImage = function(...args) {
        if (this.canvas.closest('.viewport')) window.draws++;
        return draw.apply(this, args);
      };
    """)
    page.goto(url + "?mode=mock")
    layout(page)
    page.get_by_label("Project", exact=True).select_option("demo-opamp_top")
    matrix = page.locator('[aria-label="PVT corner matrix"]')
    for label in ["Gain Margin (dB)", "Noise (µVrms)", "Non-Sat"]:
        expect(matrix).to_contain_text(label)
    rows = page.locator(".ade-op tbody tr")
    expect(rows).to_have_count(7)
    page.get_by_label("OP corner").select_option("ss_125c")
    click(page, "Non-Sat / Low Headroom")
    expect(rows).to_have_count(2)
    click(page, "Headroom")
    expect(rows.first).to_contain_text("M5")
    click(page, "BJT")
    expect(rows).to_have_count(1)
    click(page, "All")
    page.get_by_label("Search devices").fill("nfet")
    expect(rows).to_have_count(3)
    widths(page)
    child = popup(page, "PPA & Timing")
    expect(child.locator(".ade-op tbody tr")).to_have_count(7)
    widths(child, (560, 1280))
    child.close()
    click(page, "Split View")
    page.get_by_label("Right tab").select_option("Flow Config")
    widths(page)
    click(page, "Split View")
    click(page, "Flow Config")
    builder = page.locator(".ade-setup")
    for label in ["OP", "AC", "Tran", "DC", "Noise", "Monte Carlo defaults"]:
        builder.get_by_role("checkbox", name=label, exact=True).check()
    builder.get_by_label("Include device table").uncheck()
    builder.get_by_label("Source", exact=True).fill("Vin")
    builder.get_by_label("Input source").fill("Vin")
    builder.get_by_label("Output node").last.fill("out")
    click(page, "+ Add .meas")
    expect(page.get_by_role("button", name="Run PVT", exact=True)).to_be_disabled()
    expect(page.get_by_role("alert").filter(has_text="every .meas")).to_be_visible()
    builder.get_by_label("Name", exact=True).fill("peak")
    expect(page.get_by_role("button", name="Run PVT", exact=True)).to_be_disabled()
    builder.get_by_label("Expression").fill("MAX v(out)")
    builder.get_by_label("Trials").fill("15")
    expect(page.locator(".preview")).to_contain_text(".meas ac peak MAX v(out)")
    expect(page.locator(".preview")).to_contain_text('"include_device_table": false')
    widths(page)
    expect(page.get_by_label("Unsaved project")).to_be_visible()
    page.keyboard.press("Control+s")
    page.get_by_label("New project path (.ohw)").fill("ade.ohw")
    click(page, "Save As")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    page.get_by_label("Project", exact=True).select_option("demo-picorv32")
    page.get_by_label("Project", exact=True).select_option("demo-opamp_top")
    click(page, "Flow Config")
    expect(builder.get_by_label("Expression")).to_have_value("MAX v(out)")
    expect(builder.get_by_label("Include device table")).not_to_be_checked()
    print("PVT, OP filtering/sorting, detached inspector, analysis builder and config preview passed")

    click(page, "Sweep")
    click(page, "Monte Carlo")
    expect(page.get_by_label("Trials")).to_have_value("15")
    click(page, "Run Monte Carlo")
    expect(page.locator("progress")).to_be_visible()
    click(page.locator(".ade-mc"), "Cancel")
    expect(page.locator(".ade-mc")).to_contain_text("Cancelled")
    click(page, "Run Monte Carlo")
    expect(page.locator(".ade-mc")).to_contain_text("Completed · 15 / 15")
    page.get_by_label("Measured spec").select_option("power_mw")
    page.locator(".ade-hist g[role=button]").nth(4).hover()
    expect(page.locator(".ade-mc")).to_contain_text("pass /")
    page.locator(".ade-mc tbody button").first.click()
    expect(page.locator(".ade-mc")).to_contain_text("dc_gain_db =")
    page.get_by_label("Monte Carlo history").select_option(index=1)
    expect(page.locator(".ade-mc")).to_contain_text("Cancelled")
    page.get_by_label("Monte Carlo history").select_option(index=0)
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")
    print("Monte Carlo defaults, streamed progress, cancel, yield, bins, trial inspection and history passed")

    click(page, "Waveforms")
    click(page, "Bode View")
    readings = page.locator('[aria-label="Corner readings"]')
    expect(readings).to_contain_text("24000000")
    plot = page.locator(".ade-plot")
    before = readings.inner_text()
    plot.click(position=dict(x=240, y=60), modifiers=["Shift"])
    assert readings.inner_text() != before
    old = plot.evaluate("c => c.toDataURL()")
    plot.hover()
    page.mouse.wheel(0, -260)
    page.wait_for_timeout(200)
    changed = plot.evaluate("c => c.toDataURL()")
    assert old != changed
    drag(page, plot)
    page.wait_for_timeout(200)
    assert changed != plot.evaluate("c => c.toDataURL()")
    click(page, "Overlay zoom fit")
    click(page, "● tt_25c")
    expect(readings.locator("tbody tr")).to_have_count(2)
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")
    child = popup(page, "Waveforms")
    click(child, "Bode View")
    expect(child.locator(".ade-overlay tbody tr")).to_have_count(3)
    widths(child, (500, 960))
    child.close()
    click(page, "Overlay Corners")
    for kind in ("tran", "noise", "dc"):
        page.get_by_label("Overlay analysis").select_option(kind)
        expect(page.get_by_label("Overlay signal")).to_have_value(kind + "1." + ("onoise_spectrum" if kind == "noise" else "v(out)"))
        expect(readings.locator("tbody tr")).to_have_count(3)
    click(page, "Single View")
    expect(page.locator(".wave-grid")).to_be_visible()
    print("Bode markers, cursors, pan/zoom, visibility and Tran / Noise / DC passed")

    click(page, "Sources")
    page.locator(".file-tree").get_by_text("demo.sch", exact=True).click()
    editor = page.locator(".cm-content")
    expect(editor).to_contain_text("xschem")
    editor.click()
    page.keyboard.type("unsaved")
    click(page, "Schematic")
    image = page.locator(".sch-view img")
    expect(image).to_be_visible()
    expect(page.locator(".editor")).to_contain_text("saved file")
    image.locator("..").hover()
    page.mouse.wheel(0, -200)
    page.wait_for_timeout(120)
    assert "scale(1)" not in image.get_attribute("style")
    before = image.get_attribute("style")
    drag(page, image.locator(".."))
    assert before != image.get_attribute("style")
    click(page, "Fit")
    expect(page.locator(".editor")).to_contain_text("100%")
    page.locator(".editor").get_by_text("Refresh", exact=True).click()
    expect(page.locator(".editor")).to_contain_text("Rendered")
    widths(page)
    click(page, "Code")
    expect(editor).to_contain_text("unsaved")
    print("Isolated schematic, zoom, drag, fit, refresh and unsaved CodeMirror edits passed")


def http(page, url):
    chip = dict(project, backend_id="spice", domain="analog", config={"corners": "tt_25c"}, pdk="sky130A",
                source_files=[], sim_files=[])
    run = dict(mc_id="saved", project_id=chip["id"], started_at=stamp, corner="tt_25c", mode="process",
               completed_trials=0, total_trials=10, passed_trials=0, overall_yield_pct=0, completed=False,
               seed=125, stats=[], trials=[], cancelled=False)
    responses.update({
        "/api/project/open": dict(path=recent["path"], project=chip, runs=[]),
        "/api/schema/spice": dict(backend_id="spice", sections=[]),
        "/api/flow/plan": dict(responses["/api/flow/plan"], backend_id="spice"),
        "/api/analog/monte-carlo": [run],
        "/api/project/mychip/checkpoints": [],
    })
    sockets = []
    page.route("**/api/**", serve)
    page.route("**/api/analog/op-report", lambda r: r.fulfill(status=404, json=dict(error="No OP artifacts")))
    page.route_web_socket("**/api/events", lambda ws: sockets.append(ws))
    page.goto(url + "?mode=http")
    page.locator(".recents button").click()
    expect(page.locator(".ade-op")).to_contain_text("Run Operating Point / PVT to inspect device bias")
    expect(page.locator(".comparison")).to_contain_text("No corner data.")
    click(page, "Waveforms")
    expect(page.locator(".waveforms")).to_contain_text("Select a waveform")
    expect(page.get_by_text("Bode View")).to_have_count(0)
    click(page, "Flow Config")
    expect(page.locator(".ade-setup input:checked")).to_have_count(0)
    expect(page.locator(".preview")).not_to_contain_text("analog_setup")
    click(page, "Sweep")
    click(page, "Monte Carlo")
    expect(page.locator(".ade-mc")).to_contain_text("Seed 125")
    assert bodies("analog/monte-carlo") == [None]
    socket = sockets[-1]
    socket.send(json.dumps(dict(event="monte_carlo_updated", run=dict(run, project_id="unrelated", completed_trials=7))))
    socket.send(json.dumps(dict(event="monte_carlo_updated", run=dict(run, completed_trials=2,
        trials=[dict(index=i, seed=i, succeeded=True, passed=True, measurements=dict(vref=1)) for i in range(2)], stats=[
        dict(name="vref", unit="V", mean=1, std_dev=0, min=1, max=1, p05=1, median=1, p95=1, sigma3_low=1,
             sigma3_high=1, sample_count=2, yield_pct=100, passed_count=2, bins=[])]))))
    expect(page.locator(".ade-mc")).to_contain_text("Zero variance")
    expect(page.locator("progress")).to_have_attribute("value", "2")
    expect(page.locator(".ade-mc")).not_to_contain_text("7 / 10")
    assert "demo" not in page.locator("body").inner_text().lower()
    print("HTTP empty state, persisted history, project-scoped events and zero variance passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=Path(__file__).resolve().parents[1] / "dist")
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (analog, http):
            page = browser.new_page()
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            case(page, f"http://127.0.0.1:{server.server_port}")
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
