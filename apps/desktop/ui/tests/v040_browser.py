"""Run after npm run build with python -B tests/v040_browser.py."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import which
from threading import Thread

from playwright.sync_api import sync_playwright, expect
from v033_browser import bodies, calls, check_canvas, frame_probe, project, responses, serve
from v035_browser import click, fit


def check_editor(page, width):
    fit(page, width)
    overflow = page.evaluate("""() => [...document.querySelectorAll(
      '.floorplan, .floorplan div, .floorplan fieldset, .floorplan form'
    )].filter(e => e.clientWidth && e.scrollWidth > e.clientWidth)
      .map(e => [e.className, e.scrollWidth - e.clientWidth])""")
    assert not overflow, (width, overflow)


def editor(page, url):
    page.goto(url + "?mode=mock")
    click(page, "Layout")
    road = page.get_by_role("button", name="OpenROAD GUI")
    expect(road).to_be_disabled()
    expect(road).to_have_attribute("title", "OpenROAD runs inside Docker — use built-in Layout Viewer or Netlist Inspector")
    expect(page.get_by_role("button", name="KLayout")).to_be_enabled()
    click(page, "Floorplan Editor")
    click(page, "Bounds")
    page.get_by_label("Snap grid").fill("10")
    click(page, "Library")
    page.get_by_label("LEF abstract").fill("macros/sram.lef")
    page.get_by_label("GDS layout").fill("macros/sram.gds")
    page.get_by_label("Liberty (optional)").fill("macros/sram.lib")
    click(page, "+ Add Macro")
    click(page, "+ Place Instance")
    page.keyboard.press("h")
    expect(page.get_by_role("combobox", name="Orientation")).to_have_value("FN")
    page.keyboard.press("h")
    expect(page).to_have_title("PicoRV32* — OpenHIGHWAY")
    expect(page.locator(".fp-validation")).to_contain_text("2.2%")
    for width in (900, 1600, 1280):
        check_editor(page, width)
    macro = page.locator('[data-instance="0"]')
    rect = macro.bounding_box()
    x, y = rect["x"] + rect["width"] / 2, rect["y"] + rect["height"] / 2
    page.mouse.move(x, y)
    page.mouse.down()
    page.mouse.move(x + 39, y - 33, steps=8)
    page.mouse.up()
    new_x = int(page.get_by_label("X (µm)", exact=True).input_value())
    new_y = int(page.get_by_label("Y (µm)", exact=True).input_value())
    assert new_x > 410 and new_y > 450 and new_x % 10 == new_y % 10 == 0
    for key, orientation in [("r", "E"), ("h", "FE"), ("v", "W")]:
        page.keyboard.press(key)
        expect(page.get_by_role("combobox", name="Orientation")).to_have_value(orientation)
    page.get_by_label("Lock placement").check()
    macro.click()
    page.keyboard.press("r")
    expect(page.get_by_role("combobox", name="Orientation")).to_have_value("W")
    page.get_by_label("Lock placement").uncheck()
    page.get_by_label("Halo Left").fill("30")
    page.get_by_label("X (µm)", exact=True).fill("60")
    expect(page.locator(".fp-validation")).to_contain_text("macro_out_of_bounds")
    page.get_by_label("X (µm)", exact=True).fill("410")
    page.get_by_label("Y (µm)", exact=True).fill("450")
    click(page, "Library")
    click(page, "+ Place Instance")
    expect(page.locator(".fp-validation")).to_contain_text("macro_overlap")
    click(page, "Remove instance")
    click(page, "IO pins")
    for edge, pattern in [("North", "rst"), ("North", "clk"), ("South", "data_.*"), ("East", "out"), ("West", "ref")]:
        click(page, edge)
        page.get_by_label("Port or pattern").fill(pattern)
        click(page, "+ Assign to " + edge.lower())
    click(page, "North")
    click(page, "Move clk up")
    page.get_by_label("Spacing multiplier").fill("2")
    expect(page.locator("[data-edge]")).to_have_count(5)
    click(page, "Split View")
    page.get_by_label("Right tab").select_option("Flow Config")
    expect(page.locator(".preview")).to_contain_text("macro_placement.tcl")
    expect(page.locator(".preview")).to_contain_text("io_constraints.tcl")
    expect(page.locator(".preview")).to_contain_text("clk rst")
    for width in (900, 1280, 1600):
        check_editor(page, width)
    print("Mock editor drag, snap, orientation, locking, validation, IO order and split preview passed with 0px overflow")


def rtl(page, url):
    project["config"] = {}
    report = dict(rtl_files=project["source_files"], package_files=[], testbench_files=[], sim_helper_files=[],
                  suggested_top_module=project["top_module"], detected_modules=[project["top_module"]],
                  detected_clocks=["clk", "spi_clk"], suggested_clock_port="clk", top_parameters=[dict(name="W", default_value="8")],
                  estimated_io_pins=129)
    path = "constraints/frontend_core.sdc"
    content = "create_clock -name clk\ncreate_clock -name spi_clk\n"
    responses.update({
        "/api/floorplan/validate": dict(issues=[]),
        "/api/rtl/scan": report,
        "/api/rtl/deep-scan": dict(engine="slang_native", duration_ms=28, cache_hit=False, warnings=[], report=report),
        "/api/project/preflight": dict(ready=True, issues=[dict(code="multiple_clocks_without_sdc", severity="warning",
                                       title="Multiple clocks", detail="clk, spi_clk")]),
        "/api/rtl/generate-sdc": dict(path=path, content=content, clock_ports=report["detected_clocks"]),
        "/api/viewers/status": [dict(viewer="open_road_gui", available=False, hint="Docker only")],
    })
    page.route("**/api/**", serve)
    page.route_web_socket("**/api/events", lambda ws: None)
    page.add_init_script(frame_probe)
    page.goto(url)
    page.locator(".recents button").click()
    click(page, "Layout")
    expect(page.get_by_role("button", name="OpenROAD GUI")).to_have_attribute("title", "Docker only")
    click(page, "Floorplan Editor")
    click(page, "GDS/DEF Viewer")
    assert len(bodies("viewers/status")) == 1
    page.get_by_label("Stage checkpoint").select_option("3_place.def")
    check_canvas(page)
    click(page, "Sources")
    click(page, "Deep Scan (slang)")
    modal = page.locator("dialog[open]")
    expect(modal).to_contain_text("slang native · 28 ms")
    expect(modal).to_contain_text("129")
    expect(modal).to_contain_text("clk, spi_clk")
    expect(modal.get_by_role("button", name="Generate Multi-Clock SDC")).to_be_visible()
    modal.get_by_role("checkbox").check()
    click(page, "Apply RTL")
    assert bodies("rtl/deep-scan") == [dict(project=project)]
    click(page, "Flow Config")
    expect(page.locator(".rtl-actions")).to_contain_text("Generate Multi-Clock SDC")
    page.locator(".file-button").click()
    click(page, "Preflight")
    before = len(bodies("files/tree"))
    responses["/api/files/read"] = dict(path=path, content=content)
    with page.expect_request("**/api/config/preview"):
        modal.get_by_role("button", name="Generate Multi-Clock SDC").click()
    expect(page.locator(".editor .strip")).to_contain_text(path)
    expect(page.locator(".cm-content")).to_contain_text("create_clock -name spi_clk")
    expect(page.locator("footer")).to_contain_text("Ready")
    assert len(bodies("files/tree")) > before
    assert bodies("rtl/generate-sdc")[-1]["project"]["config"]["verilog_top_params"] == "W=8"
    assert bodies("config/preview")[-1]["config"]["custom_sdc_file"] == path
    print("HTTP viewer probe, held-frame pan/zoom, Ruler +0, deep scan, preflight and CodeMirror SDC passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=Path(__file__).resolve().parents[1] / "dist")
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (editor, rtl):
            calls.clear()
            page = browser.new_page()
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            case(page, f"http://127.0.0.1:{server.server_port}")
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
