"""Run after npm run build with python -B tests/v035_browser.py."""
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import which
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import sync_playwright, expect
from v033_browser import serve, frame_probe, runs, check_canvas, responses, stamp

panels = ["Sources", "Flow Config", "PPA & Timing", "Layout", "Waveforms", "Sweep"]


def click(page, text):
    page.get_by_role("button", name=text, exact=True).click()


def run_unsaved(target, label):
    """Start a job and keep the unsaved edits in memory."""
    click(target, label)
    page = getattr(target, "page", target)
    click(page.locator("dialog[open]"), "Run without saving")


def fit(page, width, height=820):
    page.set_viewport_size(dict(width=width, height=height))
    page.wait_for_timeout(160)
    overflow = page.evaluate("""() => [...document.querySelectorAll(
      "body,#root,.workbench,.detached,header,.navigator,.stages,main,nav,.panes,.workspace,.dashboard,.panel," +
      ".table-wrap,.layers,.layout,.strip,.layout-tab,.viewport,.config,.config > div,.wave-scroll,.signal-tree," +
      ".wave-grid,.sweep,.sweep-results,.dock-head,.logs,.sources,.sources aside,.editor,.panel-bar,footer"
    )].filter(e => e.clientWidth && e.scrollWidth > e.clientWidth)
      .map(e => [e.className || e.tagName, e.scrollWidth - e.clientWidth])""")
    assert not overflow, (width, page.url, overflow)


def drag(page, pane, distance):
    handle = page.locator(".resize-" + pane)
    handle.scroll_into_view_if_needed()
    start = int(handle.get_attribute("aria-valuenow"))
    row = handle.get_attribute("aria-orientation") == "horizontal"
    rect = handle.bounding_box()
    x = rect["x"] + rect["width"] / 2
    y = rect["y"] + min(rect["height"] / 2, 35)
    page.mouse.move(x, y)
    page.mouse.down()
    page.mouse.move(x if row else x + distance, y + distance if row else y, steps=5)
    page.mouse.up()
    end = int(handle.get_attribute("aria-valuenow"))
    assert end != start, (pane, start, end)
    return end


def popup(page, title):
    with page.expect_popup() as pop:
        click(page, "Pop out " + title)
    child = pop.value
    expect(child.locator(".panel-bar")).to_contain_text("Connected")
    expect(child.locator("header,.navigator,nav")).to_have_count(0)
    return child


def exercise(page, url):
    page.goto(url + "?mode=mock")
    expect(page).to_have_title("PicoRV32 — OpenHIGHWAY")
    for w in [900, 1280, 1600]:
        fit(page, w)
    width = drag(page, "navigator", 46)
    height = drag(page, "dock", -62)
    page.reload()
    expect(page.locator(".resize-navigator")).to_have_attribute("aria-valuenow", str(width))
    expect(page.locator(".resize-dock")).to_have_attribute("aria-valuenow", str(height))
    page.locator(".resize-navigator").press("ArrowRight")
    expect(page.locator(".resize-navigator")).to_have_attribute("aria-valuenow", str(width + 8))
    page.locator(".resize-dock").dblclick()
    assert int(page.locator(".resize-dock").get_attribute("aria-valuenow")) < height
    click(page, "Maximize dock")
    expect(page.locator(".dock")).to_have_css("height", "574px")
    last = page.locator(".stage").last
    expect(last).to_contain_text("Signoff")
    last.scroll_into_view_if_needed()
    expect(last).to_be_in_viewport()
    assert last.bounding_box()["y"] + last.bounding_box()["height"] <= page.locator(".progress").bounding_box()["y"]
    click(page, "Restore dock")
    click(page, "Collapse Flow Navigator")
    expect(page.locator(".navigator")).to_have_count(0)
    click(page, "Expand Flow Navigator")
    click(page, "Sources")
    drag(page, "sources", 30)
    click(page, "Split View")
    drag(page, "split", -48)
    for pane in ["browser", "hierarchy", "gutter"]:
        drag(page, pane, 18)
    for panel in ["Layout", "Flow Config", "Sweep", "PPA & Timing", "Waveforms"]:
        page.get_by_label("Right tab").select_option(panel)
        expect(page.locator(".workspace:visible")).to_have_count(2)
        for width in (900, 1280, 1600):
            fit(page, width)
    click(page, "File")
    click(page, "Reset Layout")
    expect(page.locator(".workspace:visible")).to_have_count(1)
    assert not page.evaluate("Object.keys(localStorage).some(k=>k.startsWith('openhighway.layout.'))")
    click(page, "Flow Config")
    drag(page, "config", 40)
    child = popup(page, "Flow Config")
    page.locator("#project-name").fill("Chip A")
    expect(page).to_have_title("Chip A* — OpenHIGHWAY")
    expect(child).to_have_title("Flow Config — Chip A")
    child.locator("#project-name").fill("Chip B")
    expect(page.locator("#project-name")).to_have_value("Chip B")
    click(child, "Dock back")
    click(page, "PPA & Timing")
    logs = popup(page, "Logs")
    click(page, "Collapse console")
    run_unsaved(page, "Run LVS")
    expect(page.locator(".lvs-progress")).to_be_visible()
    expect(page.locator(".workbench")).to_have_attribute("data-dock", "collapsed")
    click(page, "Expand console")
    expect(page.locator(".logs")).to_contain_text("power-pin")
    expect(logs.locator(".logs")).to_contain_text("power-pin")
    click(page, "Cancel LVS")
    expect(page.locator(".digital-summary").get_by_role("status")).to_have_text("Cancelled")
    fit(logs, 640, 420)
    logs.close()
    for panel in panels:
        child = popup(page, panel)
        expect(child.locator(".workspace:visible")).to_have_count(1)
        fit(child, 640, 420)
        fit(child, 1180)
        child.close()
    print("Mock splitters, persistence, reset, all Split View pairs with Sources, detached tabs, titles and LVS passed")


def exercise_http(page, url):
    runs[0]["label"] = "MyChip (to synth)"
    page.context.route("**/api/**", serve)
    sockets = []
    page.context.route_web_socket("**/api/events", lambda ws: sockets.append(ws))
    page.context.add_init_script(frame_probe)
    page.goto(url)
    page.locator(".recents button").click()
    expect(page.locator(".progress")).to_contain_text("3 / 3")
    page.get_by_text("MyChip (to synth)", exact=True).click()
    expect(page.locator(".progress")).to_contain_text("1 / 3")
    logs = popup(page, "Logs")
    expect(logs.locator(".logs")).to_contain_text("Restored r1")
    click(page, "PPA & Timing")
    page.get_by_text("Synthesis 2", exact=True).click()
    expect(logs.locator(".logs")).to_contain_text("Restored r2")
    logs.close()
    page.locator('.stage-files button[title="3_place.def"]').click()
    check_canvas(page)
    page.evaluate("window.originalCanvas = document.querySelector('.viewport canvas')")
    zoom = page.locator(".viewport .strip").first.locator("code").inner_text()
    drag(page, "layers", -35)
    page.wait_for_timeout(200)
    assert page.evaluate("originalCanvas === document.querySelector('.viewport canvas')")
    expect(page.locator(".viewport .strip").first.locator("code")).to_have_text(zoom)
    click(page, "Split View")
    page.wait_for_timeout(300)
    assert page.evaluate("originalCanvas === document.querySelector('.viewport canvas')")
    click(page, "Split View")
    child = popup(page, "Layout")
    expect(child.locator(".document-id")).to_have_text("3_place.def")
    assert parse_qs(urlsplit(child.url).query)["projectPath"] == [responses["/api/project/open"]["path"]]
    page.get_by_label("Stage checkpoint").select_option("1_synth.odb")
    expect(child.locator(".netlist")).to_be_visible()
    child.get_by_label("Stage checkpoint").select_option("3_place.def")
    expect(page.locator(".document-id")).to_have_text("3_place.def")
    fit(child, 640, 420)
    child.wait_for_timeout(200)
    count = child.evaluate("framesSent.length")
    child.keyboard.press("r")
    expect(child.locator(".ruler-overlay")).to_be_visible()
    child.wait_for_timeout(200)
    assert child.evaluate("framesSent.length") == count
    with child.expect_event("close"):
        click(child, "Dock back")
    # Use a fresh connection so the initial planning subscription has already settled.
    sockets.clear()
    page.reload()
    expect(page.locator(".recents button")).to_have_count(0)
    expect(page.locator("footer")).to_contain_text("Ready")
    main_socket = sockets[-1]
    graph = responses["/api/flow/plan"]
    main_socket.send(json.dumps(dict(event="run_started", run_id="live", graph=graph)))
    main_socket.send(json.dumps(dict(event="node_status_changed", run_id="live", node_id="synth", status="running")))
    expect(page.locator(".stage .running")).to_have_count(1)
    def batch(seq):
        main_socket.send(json.dumps(dict(event="log_batch", run_id="live", lines=[
            dict(seq=seq, timestamp=stamp, node_id="synth", severity="info", text=f"live line {seq}")])))
    batch(1)
    logs = popup(page, "Logs")
    expect(logs.locator(".logs")).to_contain_text("live line 1")
    batch(2)
    expect(logs.locator(".logs")).to_contain_text("live line 2")
    expect(logs.locator(".log")).to_have_count(2)
    logs.close()
    print("HTTP stage hydration, active checkpoint sync, resize camera retention, Ruler +0, pan/zoom LOD passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=Path(__file__).resolve().parents[1] / "dist")
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (exercise, exercise_http):
            context = browser.new_context()
            context.set_default_timeout(6000)
            errors = []
            context.on("page", lambda p: p.on("pageerror", lambda error: errors.append(str(error))))
            page = context.new_page()
            case(page, f"http://127.0.0.1:{server.server_port}")
            assert not errors, errors
            context.close()
        browser.close()
        server.shutdown()
