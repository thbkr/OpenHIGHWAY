"""Run against the production bundle with python -B tests/v070_browser.py."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import which
from threading import Thread

from playwright.sync_api import sync_playwright, expect
from v033_browser import bodies, check_canvas, project, responses, serve
from v035_browser import click, fit, popup

dist = Path(__file__).resolve().parents[1] / "dist"


def widths(page, sizes=(900, 1280, 1600)):
    for width in sizes:
        fit(page, width)
        overflow = page.evaluate("""() => [...document.querySelectorAll(
          '.overlay-controls,.diagnostics,.cell-inspector,.digital-row,.clock-matrix,.audit,.audit-panels,dialog,.tapeout,.report'
        )].filter(e => e.clientWidth && e.scrollWidth > e.clientWidth)
          .map(e => [e.className, e.scrollWidth - e.clientWidth])""")
        assert not overflow, (width, overflow)


# Wrap the real production mock transport before opening Layout. Count requests at entry,
# including stale, queued or discarded responses. Only count reprojection on the base canvas.
probe = """async path => {
  const { MockTransport } = await import(path);
  window.framesSent = []; window.draws = 0; window.inspections = []; window.texts = [];
  const proto = MockTransport.prototype;
  const render = proto.renderLayoutFrame, inspect = proto.inspectLayoutPoint;
  proto.renderLayoutFrame = async function(req) {
    framesSent.push(req);
    if (window.hold) await new Promise(resolve => window.release = resolve);
    return render.call(this, req);
  };
  proto.inspectLayoutPoint = function(req) {
    inspections.push(req);
    return inspect.call(this, req);
  };
  const ctx = CanvasRenderingContext2D.prototype;
  const draw = ctx.drawImage, text = ctx.fillText;
  ctx.drawImage = function(...args) {
    if (this.canvas.matches('.viewport canvas[aria-label]')) window.draws++;
    return draw.apply(this, args);
  };
  ctx.fillText = function(...args) {
    if (this.canvas.matches('.signoff-overlay')) window.texts.push(args[0]);
    return text.apply(this, args);
  };
}"""


def layout(page, url):
    page.goto(url)
    expect(page.locator(".thumbnail canvas")).to_be_visible()
    page.evaluate(probe, "/assets/" + next((dist / "assets").glob("mockClient-*.js")).name)
    click(page, "Layout")
    canvas = page.get_by_label("Binary RGBA8 layout").locator("visible=true")
    overlay = page.locator(".signoff-overlay")
    expect(page.get_by_label("Timing Paths", exact=True)).not_to_be_checked()
    expect(page.locator(".diagnostics button")).to_have_count(3)
    page.get_by_label("Timing Paths", exact=True).check()
    expect(page.locator(".diagnostics button")).to_have_count(6)
    page.wait_for_function("draws && texts.includes('5')")
    page.wait_for_timeout(220)
    assert page.evaluate("framesSent.length") == 1
    assert not page.evaluate("framesSent[0].show_overlays")
    page.get_by_label("Show markers").uncheck()
    page.get_by_label("Show markers").check()
    for label in ("DRC", "Antenna", "Timing Paths"):
        page.get_by_label(label, exact=True).uncheck()
    expect(page.locator(".diagnostics button")).to_have_count(0)
    alpha = """el => el.getContext('2d').getImageData(el.width/2, el.height/2, 1, 1).data[3]"""
    for name, unit in [("IR Drop", "mV"), ("Congestion", "%"), ("Density", "%")]:
        page.evaluate("texts = []")
        page.get_by_label("Heatmap").select_option(label=name)
        page.wait_for_function("unit => texts.some(t => t.includes('→') && t.endsWith(unit))", arg=unit)
        assert 0 < overlay.evaluate(alpha) < 255
    page.get_by_label("Heatmap").select_option(label="None")
    expect(page.get_by_label("Heatmap")).to_have_value("")
    click(page, "Inspect")
    canvas.click()
    inspector = page.locator(".cell-inspector")
    expect(inspector).to_contain_text("dfxtp_1")
    for text in ("u_alu", "diff", "sum_q", "-0.15 ns", "Orientation"):
        expect(inspector).to_contain_text(text)
    assert page.evaluate("inspections.length") == 1
    assert overlay.evaluate("""el => el.getContext("2d").getImageData(0,0,el.width,el.height)
      .data.some((v,i) => i%4===3 && v===255)""")
    click(page, "Inspect")
    page.evaluate("texts = []")
    for label in ("DRC", "Antenna", "Timing Paths"):
        page.get_by_label(label, exact=True).check()
    page.wait_for_function("texts.includes('5')")
    page.get_by_label("Heatmap").select_option(label="Density")
    page.wait_for_timeout(240)
    assert page.evaluate("framesSent.length") == 1
    # Includes the two-point Ruler and holds each gesture's first request until drawImage
    # reprojects the previous bitmap, then asserts reduced LOD followed by full resolution.
    check_canvas(page)
    print("Mock Ruler, heatmaps, filtering and inspect +0 requests. Pan/zoom reproject before LOD and final frames.")
    page.locator(".diagnostics button").filter(has_text="M2 spacing").click()
    expect(page.locator(".viewport")).to_contain_text("40.50, 52.50")
    widths(page)
    click(page, "Fit")
    click(page, "Split View")
    page.get_by_label("Right tab").select_option("Layout")
    left, right = page.locator(".layout-tab").all()
    right.get_by_label("Stage checkpoint").select_option(label="3_place · 3_place.def")
    expect(right.locator(".document-id")).to_contain_text("3_place.def")
    left.get_by_label("Sync Camera").check()
    right.get_by_label("Sync Camera").check()
    click(left, "Zoom in")
    expect(right.locator(".viewport")).to_contain_text("150%")
    right.get_by_label("x in µm").fill("45")
    right.get_by_label("y in µm").fill("87")
    click(right, "Go")
    expect(left.locator(".viewport")).to_contain_text("45.00, 87.00")
    expect(left.locator(".viewport")).to_contain_text("500%")
    widths(page)
    fit(page, 900)
    click(left, "Fit")
    expect(right.locator(".viewport")).to_contain_text("100%")
    page.wait_for_timeout(350)
    before = page.evaluate("framesSent.length")
    right.get_by_label("Heatmap").select_option(label="IR Drop")
    right.get_by_label("DRC", exact=True).uncheck()
    click(right, "Inspect")
    right.get_by_label("Binary RGBA8 layout").click()
    expect(right.locator(".cell-inspector")).to_contain_text("dfxtp_1")
    click(left, "Ruler")
    left.get_by_label("Binary RGBA8 layout").click()
    expect(left.locator(".ruler-readout")).to_contain_text("µm")
    click(left, "Ruler")
    page.wait_for_timeout(250)
    assert page.evaluate("framesSent.length") == before
    widths(page, (900, 1600))
    click(page, "Split View")
    click(page, "Zoom in")
    child = popup(page, "Layout")
    child.get_by_label("Sync Camera").check()
    expect(child.locator(".viewport")).to_contain_text("150%")
    child.get_by_label("Stage checkpoint").select_option(label="5_route · 5_route.def")
    expect(child.locator(".document-id")).to_contain_text("5_route.def")
    expect(child.locator(".viewport")).to_contain_text("150%")
    click(child, "Zoom in")
    expect(page.locator(".viewport")).to_contain_text("225%")
    expect(page.locator(".document-id")).to_have_text("demo_soc")
    child.get_by_label("Sync Camera").uncheck()
    click(page, "Fit")
    widths(child, (560, 1180))
    expect(child.locator(".viewport")).to_contain_text("225%")
    child.close()
    print("Independent checkpoints, two-way split and detached camera sync, disconnect and 0px overflow passed")


def dashboard(page, url):
    page.goto(url)
    click(page, "Design Report")
    page.get_by_role("button", name="u_decode/rd_q → u_alu/sum_d").click()
    expect(page.locator(".viewport")).to_contain_text("68.50, 65.00")
    expect(page.locator(".viewport")).to_contain_text("212%")
    click(page, "PPA & Timing")
    page.get_by_role("button", name="Antenna · u_decode/rd_q").click()
    expect(page.locator(".viewport")).to_contain_text("58.00, 98.50")
    click(page, "PPA & Timing")
    click(page, "Run overview")
    click(page, "Run CDC Audit")
    expect(page.locator(".audit-panels")).to_contain_text("yosys_netlist")
    expect(page.get_by_role("table", name="Source Clock × Dest Clock")).to_contain_text("5 / 3 / 2")
    rows = page.get_by_role("table", name="CDC / RDC violations").locator("tbody tr")
    expect(rows).to_have_count(3)
    page.get_by_label("Violation severity").select_option("warning")
    expect(rows).to_have_count(1)
    expect(rows).to_contain_text("rdc_async_reset")
    page.get_by_label("Violation severity").select_option("error")
    page.get_by_label("Filter violations").fill("mem_addr")
    expect(rows).to_have_count(1)
    click(page, "Audit SDC")
    expect(page.get_by_role("table", name="Defined clocks")).to_contain_text("mem_clk")
    for text in ("Unconstrained endpoints · 34", "mem_valid", "mem_ready", "Missing clock groups"):
        expect(page.locator(".audit-panels")).to_contain_text(text)
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")
    rows.locator("button").click()
    expect(page.locator(".cm-activeLine")).to_contain_text("mem_addr <= mem_addr")
    click(page, "PPA & Timing")
    click(page, "Audit SDC")
    click(page, "Generate Multi-Clock SDC")
    expect(page.locator(".cm-content")).to_contain_text("create_clock")
    click(page, "PPA & Timing")
    click(page, "TRR Report")
    modal = page.get_by_role("dialog")
    modal.get_by_label("Include CDC Audit").uncheck()
    modal.get_by_label("Output path").fill("outputs/review.pdf")
    click(modal, "Generate TRR Report")
    expect(modal.get_by_role("alert")).to_contain_text(".html")
    modal.get_by_label("Output path").fill("outputs/review.html")
    click(modal, "Generate TRR Report")
    for text in ("Ready for Tapeout · No", "Layout Snapshot", "SDC Audit", "outputs/review.html"):
        expect(modal).to_contain_text(text)
    expect(modal).not_to_contain_text("CDC/RDC Audit")
    expect(modal.get_by_role("table", name="Signoff Checklist").locator("tbody tr")).to_have_count(8)
    click(modal, "Reveal Report in File Manager")
    expect(modal).to_contain_text("Mock reveal complete")
    widths(page)
    click(modal, "Close")
    child = popup(page, "PPA & Timing")
    click(child, "Run CDC Audit")
    click(child, "Audit SDC")
    widths(child, (560, 1180))
    child.close()
    print("Timing and antenna cross-probes, CDC/RDC filters and editor jump, SDC generation, TRR and 0px overflow passed")


def mixed(page, url):
    chip = dict(project, domain="mixed_signal")
    responses.update({
        "/api/project/open": dict(responses["/api/project/open"], project=chip),
        "/api/rtl/cdc-audit": dict(engine="rust_structural", duration_ms=3, clocks=["clk"], resets=[],
                                   matrix=[], violations=[], passed=True),
        "/api/digital/sdc-audit": dict(defined_clocks=[], unconstrained_endpoints=0, missing_clock_groups=False,
                                      issues=[], passed=True, summary="No sequential logic"),
        "/api/digital/trr-report": dict(html_path="outputs/chip.html", size_bytes=6400, ready_for_tapeout=True,
                                        checklist=[], sections_included=["Signoff Checklist"]),
    })
    page.route("**/api/**", serve)
    page.route_web_socket("**/api/events", lambda ws: None)
    page.goto(url.replace("mode=mock", "mode=http"))
    page.locator(".recents button").click()
    click(page, "Run CDC Audit")
    click(page, "Audit SDC")
    expect(page.locator(".audit-panels")).to_contain_text("rust_structural")
    expect(page.locator(".audit-panels")).to_contain_text("No violations reported.")
    expect(page.locator(".audit-panels")).to_contain_text("No clocks defined.")
    assert bodies("rtl/cdc-audit")[-1] == bodies("digital/sdc-audit")[-1] == dict(project=chip)
    click(page, "TRR Report")
    click(page, "Generate TRR Report")
    expect(page.get_by_role("dialog")).to_contain_text("Ready for Tapeout · Yes")
    assert bodies("digital/trr-report")[-1] == dict(project=chip, include_layout_snapshot=True,
        include_cdc_audit=True, include_sdc_audit=True)
    assert not page.evaluate("performance.getEntriesByType('resource').some(r => r.name.includes('mockClient'))")
    print("HTTP mixed-signal empty audits and TRR request passed without mock data")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (layout, dashboard, mixed):
            page = browser.new_page(viewport={"width": 1440, "height": 900})
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            case(page, f"http://127.0.0.1:{server.server_port}/?mode=mock")
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
