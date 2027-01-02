"""Run after npm run build with python -B tests/v041_browser.py."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import which
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import sync_playwright, expect
from v033_browser import bodies, project, responses, serve
from v035_browser import click, fit
from v040_browser import check_editor


def check_close(page, title):
    dialog = page.get_by_role("dialog", name=title)
    close = dialog.locator("h2 button.modal-close")
    icon = close.locator("svg")
    expect(close).to_be_enabled()
    expect(icon).to_be_visible()
    expect(icon).to_have_css("stroke", "rgb(198, 204, 218)")
    size = icon.bounding_box()
    assert (size["width"], size["height"]) == (16, 16), (title, size)
    assert dialog.evaluate("d => d.scrollWidth === d.clientWidth")
    close.hover()
    expect(icon).to_have_css("stroke", "rgb(255, 255, 255)")
    close.click()
    expect(dialog).to_have_count(0)


def mock(page, url):
    page.goto(url + "?mode=mock")
    click(page, "Sources")
    for width in [900, 1280, 1600]:
        fit(page, width)
        click(page, "Deep Scan (slang)")
        check_close(page, "Deep Scan (slang)")
    click(page, "Split View")
    fit(page, 900)
    page.locator(".source-tools").get_by_text("Deep Scan (slang)").click()
    check_close(page, "Deep Scan (slang)")
    click(page, "Split View")
    click(page, "Doctor")
    check_close(page, "Environment Doctor")
    click(page, "File")
    click(page, "Create New Project")
    check_close(page, "Create New Project")
    click(page, "Waveforms")
    click(page, "Configure")
    check_close(page, "Configure Simulation")
    print("Visible 16x16 modal icons, hover contrast, close actions and narrow toolbar regression passed")

    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "Use 6_final.def in Bounds")
    expect(page.get_by_label("Layout document")).to_have_value(".openhighway-work/demo-picorv32/6_final.def")
    click(page, "Import Bounds from Layout")
    expect(page.get_by_label("Core area")).to_have_value("10 10 190 190")
    click(page, "Library")
    page.get_by_label("LEF abstract").fill("macros/ram_pdn.lef")
    page.get_by_label("GDS layout").fill("macros/ram_pdn.gds")
    click(page, "+ Add Macro")
    expect(page.get_by_label("VDD Pin")).to_have_value("vccd1")
    expect(page.get_by_label("GND Pin")).to_have_value("vssd1")
    expect(page.get_by_label("Auto-connect PDN")).to_be_checked()
    click(page, "+ Place Instance")
    click(page, "Library")
    click(page, "Split View")
    page.get_by_label("Right tab").select_option("Flow Config")
    preview = page.locator(".preview")
    expect(preview).to_contain_text("pdn_macros.tcl")
    page.get_by_label("VDD Pin").fill("VDD_A")
    page.get_by_label("GND Pin").fill("VSS_A")
    expect(preview).to_contain_text("^VDD_A$")
    expect(preview).to_contain_text("^VSS_A$")
    page.get_by_label("Auto-connect PDN").uncheck()
    expect(preview).not_to_contain_text("pdn_macros.tcl")
    page.get_by_title("Refresh workspace and LEFs").click()
    expect(page.locator(".fp-card")).to_contain_text("2 pins")
    expect(page.get_by_label("Auto-connect PDN")).not_to_be_checked()
    expect(page.get_by_label("VDD Pin")).to_have_value("VDD_A")
    for width in (900, 1280, 1600):
        check_editor(page, width)
    page.get_by_label("Auto-connect PDN").check()
    page.get_by_label("GND Pin").fill("")
    expect(page.locator(".fp-validation")).to_contain_text("Set VDD and GND pins in Library")
    check_editor(page, 900)
    print("Layout suggestion, macro power detection, live Tcl edits, opt-out, warning and 0px overflow passed")


def http(page, url):
    project["config"] = dict(die_area="0 0 389.9 389.9", core_area="5 5 380 380")
    project["macros"] = [dict(name="mem", lef_path="mem.lef", gds_path="mem.gds")]
    responses["/api/project/mychip/checkpoints"].append(dict(node_id="finish", label="Final", gds_path="6_final.gds"))
    responses["/api/floorplan/inspect-lef"] = dict(choices=[], lef_path="mem.lef", macro_name="mem",
        width_um=20, height_um=30, pins=[], power_pins=["VDD", "VDD2"], ground_pins=["GND"])
    responses["/api/rtl/deep-scan"] = dict(engine="rust_fallback", cache_hit=False, duration_ms=1, warnings=[],
        report=dict(suggested_top_module=project["top_module"], rtl_files=project["source_files"],
                    package_files=[], testbench_files=[], sim_helper_files=[], top_parameters=[],
                    detected_modules=[project["top_module"]], macro_instances=[dict(module_name="mem", instance_name="u_ram")]))
    responses["/api/floorplan/validate"] = dict(valid=True, issues=[], macro_area_um2=0)
    requests = []

    def layout(route):
        path = parse_qs(urlsplit(route.request.url).query)["id"][0]
        requests.append(path)
        bounds = [10, 5, 610, 405] if path == "6_final.gds" else [0, 0, 0, 0]
        route.fulfill(json=dict(document_id=path, top_cell="mychip", layers=[], overlay_markers=0, bounds_um=bounds))

    page.route("**/api/**", serve)
    page.route("**/api/viz/document?*", layout)
    page.route_web_socket("**/api/events", lambda ws: None)
    page.goto(url)
    page.locator(".recents button").click()
    click(page, "Layout")
    click(page, "Floorplan Editor")
    expect(page.get_by_label("VDD Pin")).to_have_value("VDD")
    expect(page.get_by_label("GND Pin")).to_have_value("GND")
    click(page, "Bounds")
    expect(page.get_by_label("Die area")).to_have_value("0 0 389.9 389.9")
    expect(page.get_by_label("Core area")).to_have_value("5 5 380 380")
    expect(page.get_by_label("Layout document")).to_have_value("6_final.gds")
    assert not requests
    click(page, "Import Bounds from Layout")
    expect(page.get_by_label("Die area")).to_have_value("10 5 610 405")
    expect(page.get_by_label("Core area")).to_have_value("30 25 590 385")
    expect(page.locator(".fp-validation")).to_contain_text("0 errors")
    updated = bodies("floorplan/validate")[-1]["project"]
    assert updated["floorplan"]["die_area_um"] == [10, 5, 610, 405]
    assert updated["config"]["core_area"] == "30 25 590 385"
    assert updated["macros"][0]["power"] == dict(vdd_pin="VDD", gnd_pin="GND", connect_pdn=True)
    page.get_by_label("Layout document").fill("invalid.def")
    click(page, "Import Bounds from Layout")
    expect(page.locator(".fp-body [role=alert]")).to_contain_text("no usable die bounds")
    expect(page.get_by_label("Die area")).to_have_value("10 5 610 405")
    assert requests == ["6_final.gds", "invalid.def"]
    for width in (900, 1280, 1600):
        check_editor(page, width)
    click(page, "Library")
    click(page, "+ Place Instance")
    expect(page.get_by_label("RTL instance name")).to_have_value("u_ram")
    print("HTTP config seeding, existing macro power, GDS import, invalid bounds recovery and 0px overflow passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=Path(__file__).resolve().parents[1] / "dist")
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (mock, http):
            page = browser.new_page()
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            case(page, f"http://127.0.0.1:{server.server_port}")
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
