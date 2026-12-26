"""Run against the production bundle with python -B tests/v083pdk_browser.py."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread

from playwright.sync_api import expect, sync_playwright
from v033_browser import frame_probe, project, responses, runs, serve
from v035_browser import click, popup
from v070_browser import dist, widths


def gds(pdk):
    return f".openhighway-work/mychip/results/{pdk}/mychip/base/6_final.gds"


def fixture():
    history = [dict(run, pdk=pdk, metrics=dict(extra=dict(layout_document=gds(pdk)),
                    digital=dict(instance_count=count), analog_corners=[]))
               for run, pdk, count in zip(runs, ["sky130hd", "asap7"], [123, 456])]
    responses["/api/backends"][0]["supported_pdks"] = ["asap7", "nangate45", "sky130hd"]
    responses["/api/project/open"].update(project=dict(project, pdk="asap7"), runs=history)
    responses["/api/flow/plan"]["nodes"] = [
        dict(id=stage, group="Design", label=stage, status="pending", produced_artifacts=[])
        for stage in ("synth", "floorplan", "place", "cts", "route", "finish")]
    responses["/api/project/mychip/checkpoints"] = [
        dict(node_id="finish", label="Final Layout", gds_path=gds("asap7"))]
    responses["/api/viz/overlays/mychip"] = dict(project_id="mychip", markers=[
        dict(id="t1", kind="timing_path", label="Critical path", severity="warning",
             bounds_um=[10, 10, 25, 25], source_file="reports/asap7/mychip/base/timing.rpt")],
        heatmaps=[dict(kind="density", label="Density", unit="%", bounds_um=[0, 0, 200, 200],
                       rows=2, cols=2, min_value=0, max_value=100, values=[0, 20, 80, 100])])
    responses["/api/viz/inspect-point"] = dict(document_id=gds("asap7"), x_um=0, y_um=0, hits=[])


def overlays(page):
    canvas = page.get_by_label("Binary RGBA8 layout").locator("visible=true")
    expect(canvas).to_be_visible()
    page.wait_for_function("draws > 0")
    page.wait_for_timeout(250)
    frames = page.evaluate("framesSent.length")
    click(page, "Ruler")
    canvas.click(position=dict(x=50, y=50))
    canvas.click(position=dict(x=100, y=100))
    expect(page.locator(".ruler-readout")).to_contain_text("µm")
    page.keyboard.press("Escape")
    page.get_by_label("Heatmap").select_option(label="Density")
    click(page, "Inspect")
    canvas.click()
    expect(page.locator(".cell-inspector")).to_contain_text("No visible cell")
    page.wait_for_timeout(250)
    assert page.evaluate("framesSent.length") == frames
    print("Ruler, Heatmap and Inspect added zero renders on the retained layout")


def exercise(page, url):
    fixture()
    page.context.route("**/api/**", serve)
    page.context.route_web_socket("**/api/events", lambda ws: None)
    page.context.add_init_script(frame_probe)
    page.goto(url + "?mode=http")
    page.locator(".recents button").click()
    progress = page.locator(".navigator .progress")
    pdk = page.get_by_label("PDK", exact=True)
    review = page.get_by_label("Review run")
    metrics = page.locator(".dashboard .metrics")
    expect(progress).to_contain_text("6 / 6")
    expect(metrics).to_contain_text("456")
    expect(page.locator(".stage-files button")).to_have_attribute("title", gds("asap7"))
    click(page, "Layout")
    expect(page.locator(".document-id")).to_have_text(gds("asap7"))
    pdk.select_option("nangate45")
    expect(progress).to_contain_text("0 / 6")
    expect(progress).to_contain_text("No nangate45 run yet")
    expect(page.locator('.stage[title$="pending"]')).to_have_count(6)
    expect(page.locator(".stage-files")).to_have_count(0)
    expect(page.locator(".layout-tab .pdk-notice")).to_contain_text("Viewing asap7 artifact (active PDK: nangate45)")
    expect(page.locator(".overlay-pdk")).to_contain_text("Overlays asap7")
    expect(page.locator(".document-id")).to_have_text(gds("asap7"))
    overlays(page)
    widths(page)
    child = popup(page, "Layout")
    expect(child.locator(".pdk-notice")).to_contain_text("Viewing asap7 artifact")
    widths(child, (520, 1120))
    child.close()
    click(page, "PPA & Timing")
    expect(review).to_have_value("-1")
    expect(metrics).to_have_count(0)
    expect(page.locator(".onboarding")).to_be_visible()
    expect(page.locator(".dashboard .pdk-notice")).to_contain_text("No runs for nangate45 yet")
    expect(page.locator(".thumbnail canvas")).to_have_count(0)
    expect(page.locator(".comparison .pdk-pill")).to_have_text(["asap7", "sky130hd"])
    expect(review.locator("option")).to_have_text(["No runs for nangate45 yet", "Run #2 · asap7 · Synthesis 2",
                                                  "Run #1 · sky130hd · Synthesis 1"])
    review.select_option("1")
    expect(metrics).to_contain_text("456")
    expect(page.locator(".dashboard .pdk-notice")).to_contain_text("Viewing asap7 run")
    expect(progress).to_contain_text("0 / 6")
    click(page, "Return to nangate45")
    expect(review).to_have_value("-1")
    widths(page)
    click(page, "Split View")
    page.get_by_label("Right tab").select_option("Layout")
    widths(page)
    pdk.select_option("sky130hd")
    expect(page.locator(".document-id")).to_have_text(gds("sky130hd"))
    expect(page.locator(".overlay-pdk")).to_contain_text("Overlays asap7")
    expect(page.locator(".pdk-notice")).to_have_count(0)
    expect(metrics).to_contain_text("123")
    expect(review).to_have_value("0")
    expect(progress).to_contain_text("6 / 6")
    page.locator(".comparison").get_by_text("asap7", exact=True).click()
    expect(metrics).to_contain_text("456")
    expect(page.locator(".layout-tab .pdk-notice")).to_contain_text("Viewing asap7 artifact")
    pdk.select_option("asap7")
    expect(page.locator(".document-id")).to_have_text(gds("asap7"))
    expect(page.locator(".pdk-notice,.overlay-pdk")).to_have_count(0)
    expect(progress).to_contain_text("6 / 6")
    # A checkpoint can survive without its run record. Use the file without
    # inferring a completed run or borrowing KPIs from another process.
    responses["/api/project/mychip/checkpoints"] = [
        dict(node_id="finish", label="Final Layout", gds_path=gds("nangate45"))]
    click(page, "Refresh checkpoints")
    expect(page.locator(".stage-files")).to_have_count(0)
    pdk.select_option("nangate45")
    expect(page.locator(".document-id")).to_have_text(gds("nangate45"))
    expect(page.locator(".stage-files button")).to_have_attribute("title", gds("nangate45"))
    expect(progress).to_contain_text("0 / 6")
    expect(review).to_have_value("-1")
    expect(page.locator(".layout-tab .pdk-notice")).to_have_count(0)
    expect(page.locator(".overlay-pdk")).to_contain_text("Overlays asap7")
    print("PDK selection, empty state, historical review, layout switching and 0px overflow passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        page = browser.new_page(viewport=dict(width=1440, height=900))
        page.set_default_timeout(6000)
        errors = []
        page.context.on("weberror", lambda e: errors.append(str(e.error)))
        exercise(page, f"http://127.0.0.1:{server.server_port}/")
        assert not errors, errors
        browser.close()
        server.shutdown()
