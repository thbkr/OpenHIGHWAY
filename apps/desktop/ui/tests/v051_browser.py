"""Run after npm run build with python -B tests/v051_browser.py."""
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import which
from threading import Thread

from playwright.sync_api import sync_playwright, expect
from v035_browser import click, popup, run_unsaved
from v050_browser import widths


def package(page, name, mixed):
    click(page, "Hard Macro Packager")
    form = page.locator(".macro-dialog")
    if mixed:
        form.get_by_label("Layout file").fill("layouts/opamp_top.gds")
    else:
        expect(form.get_by_label("Layout file")).to_have_value("layouts/opamp_top.gds")
    form.get_by_label("Macro name").fill(name)
    directory = ("designs/bridge/" if mixed else "") + "macros/" + name
    expect(form.get_by_label("Output folder")).to_have_value(directory)
    form.get_by_label("Leakage power").fill("0.4")
    form.get_by_label("Include OBS").uncheck()
    click(form, "+ Add pin")
    form.get_by_label("Pin name").fill("OUT")
    form.get_by_label("Role").select_option("digital_out")
    form.get_by_label("Capacitance").fill("0.3")
    widths(page, (900,))
    click(form, "Package Hard Macro")
    expect(form).to_contain_text("72 × 46 µm")
    expect(form.locator(".macro-file")).to_have_count(4)
    stem = directory + "/" + name
    for ext in [".gds", ".lib", ".bb.v", ".lef"]:
        expect(form).to_contain_text(stem + ext)
    click(form, "Open " + stem + ".lib")
    expect(form.locator("pre")).to_contain_text("capacitance : 0.3")
    if mixed:
        form.get_by_label("Add .bb.v").check()
    else:
        expect(form.get_by_label("Add .bb.v")).to_have_count(0)
    click(form, "Attach to Project Macros")
    expect(form).to_have_count(0)


def analog(page, url):
    page.goto(url + "?mode=mock")
    page.get_by_label("Project", exact=True).select_option("demo-opamp_top")
    panel = page.locator(".signoff")
    expect(panel.locator("tbody tr")).to_have_count(3)
    expect(panel.locator(".degraded")).to_have_count(3)
    expect(panel.get_by_role("button", name="Run Verify")).to_be_disabled()
    form = panel.get_by_label("Layout file")
    form.fill("layouts/opamp_missing_pin.mag")
    expect(page.get_by_label("Unsaved project")).to_be_visible()
    for action in ["Run Verify", "Extract PEX"]:
        run_unsaved(panel, action)
        expect(panel.get_by_role("status")).to_contain_text("Magic")
        expect(panel.locator("progress")).to_be_visible()
        click(panel, "Cancel")
        expect(panel.get_by_role("status")).to_have_text("Cancelled")
        expect(panel.get_by_role("alert")).to_have_count(0)
    run_unsaved(panel, "Run Verify")
    expect(panel).to_contain_text("Metal1 spacing")
    expect(panel).to_contain_text("INN is missing")
    for check, text in [("DRC", "Contact enclosure"), ("LVS", "Port mismatch")]:
        click(panel, "Open " + check + " Report")
        expect(page.locator(".cm-content")).to_contain_text(text)
        click(page, "PVT Corners")
    run_unsaved(panel, "Extract PEX")
    expect(panel).to_contain_text("Missing pins · INN")
    expect(panel).to_contain_text("Extra pins · SUB")
    expect(panel).to_contain_text("0 resistors")
    widths(page)
    form.fill("layouts/opamp_top.gds")
    expect(panel.get_by_label("PEX netlist")).to_have_value("")
    child = popup(page, "PPA & Timing")
    run_unsaved(child, "Run Verify")
    expect(panel).to_contain_text("Requested checks passed")
    expect(child.locator(".signoff")).to_contain_text("LVS · Matched")
    widths(child, (560, 1280))
    child.close()
    panel.get_by_label("PEX mode").select_option("rc")
    panel.get_by_label("cthresh").fill("0.2")
    panel.get_by_label("rthresh").fill("20")
    run_unsaved(panel, "Extract PEX")
    expect(panel).to_contain_text("100 resistors")
    expect(panel.locator(".matched")).to_have_text("Matched")
    click(panel, "Post-Layout (PEX)")
    click(page, "Split View")
    page.get_by_label("Right tab").select_option("Flow Config")
    config = page.locator(".ade-setup")
    expect(page.locator(".preview")).to_contain_text("opamp_top_pex_rc.spice")
    expect(config.get_by_role("button", name="Post-Layout (PEX)")).to_have_attribute("aria-pressed", "true")
    click(config, "Schematic (Pre-Layout)")
    expect(panel.get_by_role("button", name="Schematic (Pre-Layout)")).to_have_attribute("aria-pressed", "true")
    widths(page)
    click(page, "Split View")
    package(page, "amp_core", False)
    click(page, "Flow Config")
    config.get_by_role("checkbox", name="AC", exact=True).check()
    config.get_by_label("Output node").fill("IN")
    click(page, "Waveforms")
    click(page, "Bode View")
    expect(page.get_by_label("Overlay signal")).to_have_value("ac1.db(v(in))")
    print("Verify and PEX cancellation, reports, pin differences, deltas, split and detached views, analog package and Bode selection passed")


def mixed(page, url):
    page.goto(url + "?mode=mock")
    page.locator(".file-button").click()
    click(page, "Create New Project")
    form = page.locator(".create-project")
    form.get_by_label("Domain").select_option("mixed_signal")
    backend = form.get_by_label("Backend")
    assert set(backend.locator("option").all_text_contents()) == {"ORFS", "LibreLane", "SPICE"}
    backend.select_option("librelane")
    form.get_by_label("Project name").fill("Bridge")
    form.get_by_label("Project location").fill("designs/bridge")
    form.get_by_label("Initial files").fill("apps/desktop/ui/examples/rtl/counter.v")
    click(form, "Create & Open")
    expect(form).to_have_count(0)
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "Library")
    package(page, "sense", True)
    expect(page.locator(".floorplan")).to_contain_text("sense")
    expect(page.get_by_label("VDD Pin")).to_have_value("VDD")
    widths(page)
    click(page, "Flow Config")
    page.get_by_label("Advanced", exact=True).check()
    extra = page.get_by_label("Extra JSON", exact=True)
    extra.fill('{"KEEP":"test"}')
    page.locator(".file-button").click()
    click(page, "Preflight")
    label = "Use KLayout as Primary GDSII Streamout"
    click(page, label)
    # The fix checks again in the same dialog.
    expect(page.locator(".modal")).to_contain_text("Applied · " + label)
    expect(page.locator(".modal").get_by_role("button", name=label, exact=True)).to_have_count(0)
    page.locator(".modal .actions .cancel").click()
    expect(page.locator(".preview")).to_contain_text("sense.bb.v")
    expect(page.locator(".preview")).to_contain_text("PRIMARY_GDSII_STREAMOUT_TOOL")
    assert json.loads(extra.input_value()) == {"KEEP": "test", "PRIMARY_GDSII_STREAMOUT_TOOL": "klayout"}
    page.locator(".file-button").click()
    click(page, "Preflight")
    expect(page.locator(".modal strong")).to_be_visible()
    expect(page.locator(".modal")).not_to_contain_text(label)
    print("Mixed-Signal creation, floorplan package, stub, inferred PDN and LibreLane Preflight fix passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=Path(__file__).resolve().parents[1] / "dist")
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (analog, mixed):
            page = browser.new_page()
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            case(page, f"http://127.0.0.1:{server.server_port}")
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
