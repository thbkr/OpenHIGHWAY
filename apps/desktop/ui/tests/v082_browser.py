"""Run against the production bundle with python -B tests/v082_browser.py."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread

from playwright.sync_api import expect, sync_playwright
from v035_browser import click, popup
from v040_browser import check_editor
from v070_browser import dist, probe
from v080_browser import widths

mock_asset = "/assets/" + next((dist / "assets").glob("mockClient-*.js")).name


def floorplan(page):
    # Supply the new backend diagnostics without embedding them in the UI.
    page.evaluate("""async path => {
      const proto = (await import(path)).MockTransport.prototype;
      const validate = proto.validateFloorplan, pack = proto.packageAnalogMacro;
      proto.validateFloorplan = async function(req) {
        const response = await validate.call(this, req);
        const p = req.project.floorplan?.macro_placements?.[0];
        if (p?.instance_name === 'incorrect') response.issues.push({ code: 'unknown_macro_instance',
          severity: 'error', instance_name: 'incorrect', message: 'RTL instances found: u_ram, u_cache' });
        if (p?.orientation === 'E') response.issues.push({ code: 'sky130_rotated_macro_pdn',
          severity: 'warning', instance_name: p.instance_name, message: 'PSM-0069: check power connectivity.' });
        return response;
      };
      proto.packageAnalogMacro = async function(req) {
        const response = await pack.call(this, req);
        response.warnings = ['Power pin VDD is only 1 µm wide.', 'GDS contains an empty subcell.'];
        return response;
      };
    }""", mock_asset)
    create_mixed(page, "picorv32.v")
    click(page, "Layout")
    click(page, "Floorplan Editor")
    page.get_by_label("LEF abstract").fill("macros/sram.lef")
    page.get_by_label("GDS layout").fill("macros/sram.gds")
    click(page, "+ Add Macro")
    click(page, "+ Place Instance")
    name = page.get_by_label("RTL instance name")
    expect(name).to_have_value("u_ram")
    assert name.evaluate("e => Array.from(e.list.options, o => o.value)") == ["u_ram", "u_cache"]
    name.fill("incorrect")
    click(page, "Rotate R")
    bar = page.locator(".fp-validation")
    expect(bar).to_contain_text("RTL instances found: u_ram, u_cache")
    expect(bar).to_contain_text("PSM-0069: check power connectivity.")
    for width in (900, 1280, 1600):
        check_editor(page, width)
    name.fill("u_cache")
    click(page, "Library")
    click(page, "+ Place Instance")
    expect(name).to_have_value("u_ram")
    assert name.evaluate("e => Array.from(e.list.options, o => o.value)") == ["u_ram"]
    click(page, "Library")
    click(page, "Hard Macro Packager")
    form = page.locator(".macro-dialog")
    form.get_by_label("Layout file").fill("layouts/opamp_top.gds")
    form.get_by_label("Macro name").fill("ota")
    click(form, "Package Hard Macro")
    expect(form.get_by_label("Add .bb.v")).to_be_checked()
    expect(form.get_by_role("alert")).to_contain_text("Power pin VDD")
    expect(form.get_by_role("alert")).to_contain_text("GDS contains an empty subcell")
    click(form, "Attach to Project Macros")
    click(page, "Flow Config")
    expect(page.locator(".preview")).to_contain_text("ota.bb.v")
    print("Matching RTL placements, editable suggestions, validation, package warnings and default stub passed")


def padring(page):
    page.evaluate("""async path => {
      const proto = (await import(path)).MockTransport.prototype;
      const scan = proto.deepScanRtl;
      window.scans = 0;
      proto.deepScanRtl = async function(req) {
        window.scans++;
        const result = await scan.call(this, req);
        if (window.busWidth) result.report.top_ports = [{ name: 'wide', direction: 'inout', width: window.busWidth }];
        return result;
      };
    }""", mock_asset)
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "I/O Padring")
    panel = page.locator(".padring")
    panel.get_by_label("Enable Full-Chip Padring").check()
    for label, value in [("Die Width", 1600), ("Die Height", 1400), ("Pad Ring Margin", 120)]:
        panel.get_by_label(label).fill(str(value))
    click(panel, "Add Pad")
    panel.get_by_label("Signal").fill("clk")
    panel.get_by_label("Instance").fill("custom_clk")
    click(panel, "Import RTL Ports")
    expect(panel).to_contain_text("Added 39 pads")
    assert page.evaluate("window.scans") == 1
    expect(panel.get_by_label("Instance").first).to_have_value("custom_clk")
    for role in ("vdd_core", "vss_core", "vdd_io", "vss_io"):
        expect(panel.locator(f'svg [data-role="{role}"]')).to_have_count(1)
    expect(panel.locator('svg [data-role="digital_in"]')).to_have_count(3)
    expect(panel.locator('svg [data-role="digital_out"]')).to_have_count(33)
    signals = []
    for side in ("North", "South", "East", "West"):
        click(panel, side + " · 10")
        signals.extend(panel.get_by_label("Signal").evaluate_all("inputs => inputs.map(i => i.value)"))
    assert signals.count("clk") == 1
    assert all(signals.count(f"mem_addr[{bit}]") == 1 for bit in range(32))
    click(panel, "Import RTL Ports")
    expect(panel).to_contain_text("already mapped")
    assert page.evaluate("window.scans") == 2
    page.evaluate("window.busWidth = 300")
    with page.expect_event("dialog") as prompt:
        page.once("dialog", lambda dialog: dialog.dismiss())
        click(panel, "Import RTL Ports")
    assert "300 pads" in prompt.value.message
    page.evaluate("window.busWidth = 1000000000")
    click(panel, "Import RTL Ports")
    expect(panel.get_by_role("alert")).to_contain_text("1024 signal bits")
    expect(panel.locator("svg [data-role]")).to_have_count(40)
    click(panel, "Validate & Preview")
    expect(panel).to_contain_text("Valid preview · 40 pads")
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")
    child = popup(page, "Layout")
    click(child, "Floorplan Editor")
    click(child, "I/O Padring")
    expect(child.locator(".padring svg [data-role]")).to_have_count(40)
    widths(child, (520, 1120))
    child.close()
    print("Append-only RTL import, bus expansion, supply pads and four balanced edges passed with 0px overflow")


def create_mixed(page, rtl="counter.v"):
    page.locator(".file-button").click()
    click(page, "Create New Project")
    form = page.locator(".create-project")
    form.get_by_label("Domain").select_option("mixed_signal")
    form.get_by_label("Backend").select_option("orfs")
    form.get_by_label("Project name").fill("Mixed")
    form.get_by_label("Project location").fill("designs/mixed")
    form.get_by_label("Initial files").fill("apps/desktop/ui/examples/rtl/" + rtl)
    click(form, "Create & Open")
    expect(form).to_have_count(0)


def cosim(page):
    create_mixed(page)
    project = page.get_by_label("Project", exact=True)
    mixed_id = project.input_value()
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    panel = page.locator(".cosim")
    dirty = page.get_by_label("Unsaved project")
    expect(dirty).to_have_count(0)
    fields = dict(digital_top="mixed_top", digital_sources="types.sv\ndriver.v", analog_netlist="testbench.sch",
                  vdd_v="1.5", v_il_v="0", v_ih_v="1.1", t_rise_ns="0.05", t_fall_ns="0.08",
                  tran_step_ns="0.02", tran_stop_ns="500", corner="ff")
    for key, value in fields.items():
        panel.locator(f'[name="{key}"]').fill(value)
    expect(dirty).to_be_visible()
    click(panel, "Add Bridge")
    pins = [("clk", "sense", "analog_to_digital", "1"), ("code", "dac", "digital_to_analog", "4")]
    for i, (name, node, direction, bits) in enumerate(pins):
        panel.get_by_label("Port", exact=True).nth(i).fill(name)
        panel.get_by_label("Analog Node").nth(i).fill(node)
        panel.get_by_label("Direction").nth(i).select_option(direction)
        panel.get_by_label("Width").nth(i).fill(bits)
    page.locator(".file-button").click()
    page.locator("#file-menu button").filter(has_text="Ctrl+S").first.click()
    expect(dirty).to_have_count(0)
    expect(page.locator(".file-button")).to_have_attribute("title", "designs/mixed/mixed.ohw")
    project.select_option("demo-opamp_top")
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    expect(panel.get_by_label("Digital Top")).to_have_value("")
    expect(panel.get_by_label("Port", exact=True)).to_have_count(1)
    project.select_option(mixed_id)
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    expect(dirty).to_have_count(0)
    for key, value in fields.items():
        expect(panel.locator(f'[name="{key}"]')).to_have_value(value)
    for i, pin in enumerate(pins):
        for label, value in zip(("Port", "Analog Node", "Direction", "Width"), pin):
            expect(panel.get_by_label(label, exact=True).nth(i)).to_have_value(value)
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")
    child = popup(page, "Waveforms")
    click(child, "Co-Simulation")
    expect(child.locator(".cosim").get_by_label("Width").last).to_have_value("4")
    widths(child, (520, 1120))
    child.close()
    click(panel.locator("tr").last, "Remove bridge")
    expect(dirty).to_be_visible()
    print("Mixed-signal File Save and .ohw reopen restored all fields and both bridges with 0px overflow")


def overlays(page):
    page.evaluate(probe, mock_asset)
    click(page, "Layout")
    page.wait_for_function("draws > 0")
    canvas = page.get_by_label("Binary RGBA8 layout").locator("visible=true")
    click(page, "Ruler")
    canvas.click(position=dict(x=60, y=70))
    canvas.click(position=dict(x=160, y=140))
    expect(page.locator(".ruler-readout")).to_contain_text("µm")
    click(page, "Ruler")
    page.get_by_label("Heatmap").select_option(label="Density")
    click(page, "Inspect")
    canvas.click()
    expect(page.locator(".cell-inspector")).to_contain_text("dfxtp_1")
    page.wait_for_timeout(240)
    assert page.evaluate("framesSent.length") == 1
    print("Ruler, Heatmap and Inspect added zero layout renders")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (floorplan, padring, cosim, overlays):
            page = browser.new_page(viewport={"width": 1440, "height": 900})
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.goto(f"http://127.0.0.1:{server.server_port}/?mode=mock")
            expect(page.locator(".thumbnail canvas")).to_be_visible()
            case(page)
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
