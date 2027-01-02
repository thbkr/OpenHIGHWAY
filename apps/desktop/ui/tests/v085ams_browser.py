"""Analog and mixed-signal results, checks and persistence against a stubbed HTTP server.

Run after npm run build: python -B tests/v085ams_browser.py.
"""
import copy
import json
import sys
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect
from v033_browser import bodies, calls, project, responses, runs, stamp
from v035_browser import click, fit, popup, run_unsaved
from v084_browser import dialog, type_in
from v085_browser import Disk, load, main, path, sizes

netlist = "sources/analog/dac.spice"
layout = "sources/analog/dac.gds"
fixed = "Fixed 1.8V supply ignored corner VDD (1.62V)"
unconnected = "The port 'dac' drives nothing: the circuit has no node dac_0, dac_1, dac_2, dac_3."
unclear = "the circuit to simulate is not clear, because no subcircuit is named 'frontend_core'. Set the analog top cell."
circuit = """* DAC with a testbench
.subckt switch a b ctl vss
R1 a b 1k
.ends
.subckt dac4 vin vout vss
Xs vin n0 vin vss switch
R2 n0 vout 1k
.ends
Xdac vin vout 0 dac4
Vdd vdd 0 1.8
R0 dac_0 vout 8k
R1 dac_1 vout 4k
R2 dac_2 vout 2k
R3 dac_3 vout 1k
.meas tran tphl trig v(vin) val=0.9 rise=1 targ v(vout) val=0.9 fall=1
"""
specs = dict(key="specs", label="Specifications", default_value="", field_type=dict(type="string"))
schema = dict(backend_id="spice", sections=[dict(id="spice", title="Simulation", fields=[specs])])


def corner(name, voltage, passed=True, **fields):
    return dict(dict(corner_name=name, process="tt", voltage_v=voltage, temperature_c=25, passed=passed,
                     dc_gain_db=65.0, custom_specs=dict(tphl=9.6e-11)), **fields)


def record(run_id, corners, **fields):
    failed = [c["corner_name"] for c in corners if not c["passed"]]
    summary = dict(corners=len(corners), passed=not failed, failed_corners=failed, ranges={})
    return dict(dict(runs[0], run_id=run_id, label="PVT", backend_id="spice", pdk="sky130A", succeeded=True,
                     metrics=dict(analog_corners=corners, extra=dict(corner_summary=summary))), **fields)


def chip(domain="analog", **fields):
    return dict(dict(project, domain=domain, backend_id="spice", pdk="sky130A", source_files=[netlist], sim_files=[],
                     top_module="frontend_core", config=dict(specs="dc_gain_db >= 60, tphl <= 1e-9")), **fields)


class Lab(Disk):
    """Keeps the latest check and co-simulation of the project, like the real server."""

    def __init__(self, page, value, history=()):
        super().__init__(page, value, list(history))
        self.files[netlist] = circuit
        self.verify = self.cosim = None
        everything = ["digital", "analog", "mixed_signal"]
        responses["/api/backends"] = [
            dict(id="orfs", supported_domains=["digital", "mixed_signal"], supported_pdks=["sky130hd"]),
            dict(id="spice", supported_domains=everything[1:], supported_pdks=["sky130A"])]
        responses.update({
            "/api/schema/spice": schema, "/api/analog/monte-carlo": [],
            "/api/hpc/slurm/status": dict(available=False, host="local", detail="", checked_at=stamp),
            "/api/flow/plan": dict(id="mychip", backend_id="spice", nodes=[
                dict(id="corner_tt", group="Corners", label="tt", status="pending", produced_artifacts=[])]),
        })

    def api(self, route):
        url, method = urlsplit(route.request.url), route.request.method
        body = route.request.post_data_json if route.request.post_data else None
        if url.path == "/api/analog/verify/mychip":
            return route.fulfill(json=self.verify)
        if url.path == "/api/ams/cosim/mychip":
            return route.fulfill(json=self.cosim)
        if url.path == "/api/analog/op-report":
            return route.fulfill(status=404, json=dict(error="No OP artifacts"))
        if url.path == "/api/analog/verify" and method == "POST":
            calls.append((url.path, body))
            self.verify = dict(supported=True, cell_name=body["cell_name"], layout_path=body["layout_path"], passed=True,
                               drc=dict(supported=True, passed=True, violation_count=0, rules=[], detail="Clean"),
                               duration_ms=4200, detail="Checked with Magic and Netgen")
            return route.fulfill(json=self.verify)
        if url.path == "/api/analog/pex":
            calls.append((url.path, body))
            return route.fulfill(json=dict(
                supported=True, mode=body["mode"], pex_netlist_path=".openhighway-work/mychip/pex/dac4.spice",
                parasitic_caps=42, parasitic_resistors=0, port_order_matched=True, duration_ms=900))
        if url.path == "/api/ams/cosim":
            calls.append((url.path, body))
            self.cosim = dict(succeeded=True, engine="ngspice_d_cosim", duration_ms=8123, warnings=[unconnected],
                              measurements=dict(peak_v=1.62), digital_signals=["clk", "dac"], analog_signals=["v(vout)"])
            return route.fulfill(json=self.cosim)
        if url.path == "/api/files/tree":
            directory = parse_qs(url.query).get("dir", [""])[0]
            if directory == "ip":
                return route.fulfill(json=[dict(name=name, path="ip/" + name, is_dir=False)
                                           for name in ("ram.gds", "ram.lef", "ram_tt.lib", "pll.mag", "top.v")])
        super().api(route)


def start(page, url, value, history=()):
    server = Lab(page, value, history)
    load(page, url)
    return server


def widths(page):
    for width, height in sizes:
        fit(page, width, height)


def reload(page):
    page.reload()
    expect(page.locator("footer")).to_contain_text("Ready")


def corners(page, url):
    failed = ["dc_gain_db: 52.1 < 60", "gian_db: not measured (did you mean dc_gain_db?)", "slew: the measurement failed"]
    before = [corner("tt", 1.8), corner("low", 1.62, warnings=[fixed]),
              corner("ss", 1.8, passed=False, dc_gain_db=52.1, failed_specs=failed)]
    after = [corner(c["corner_name"], c["voltage_v"], c["passed"], custom_specs=dict(tphl=1.2e-10)) for c in before]
    start(page, url, chip(), [record("r1", before, sim_view="schematic"), record("r2", after, sim_view="post_layout_pex")])

    # Both runs have the same label. Only the view tells them apart.
    review = page.get_by_label("Review run")
    expect(review.locator("option")).to_have_text(["Run #2 [Post-Layout PEX] · sky130A · PVT", "Run #1 [Schematic] · sky130A · PVT"])
    review.select_option("0")
    rows = page.get_by_label("PVT corner matrix").locator("tbody tr")
    status = rows.locator("td[data-label=Status]")
    expect(status.nth(0)).to_have_text("Pass")

    # A fixed supply makes a pass doubtful. The badge says so, with the exact reason next to it.
    expect(status.nth(1)).to_contain_text("Warning · Fixed VDD")
    expect(status.nth(1)).to_contain_text(fixed)
    expect(status.nth(1)).not_to_contain_text("Pass")
    expect(status.nth(1).locator(".corner-warning")).to_have_attribute("title", fixed)
    summary = page.locator(".corner-summary")
    expect(summary).to_contain_text("1 with warnings")
    expect(summary).to_contain_text("Warning · Fixed VDD")

    # What failed, and by how much, needs no other page.
    expect(status.nth(2)).to_contain_text("Fail")
    expect(status.nth(2).locator(".corner-status > code")).to_have_text(failed[0])
    expect(status.nth(2).locator("[title]").first).to_have_attribute("title", "\n".join(failed))
    expect(rows.nth(2).locator("td[data-label='DC gain']")).to_have_class("red")
    expect(status.nth(2).get_by_text(failed[2])).to_be_hidden()
    status.nth(2).locator("summary").click()
    expect(status.nth(2).get_by_text(failed[1])).to_be_visible()
    expect(status.nth(2).get_by_text(failed[2])).to_be_visible()
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")

    # A custom circuit is compared by its own measurements.
    delta = page.get_by_label("Pre-Layout vs Post-Layout")
    expect(delta.locator("td[data-label^=tphl]").first).to_contain_text("+25%")
    expect(delta.locator("td[data-label^=tphl]").first).to_contain_text("96 p → 120 p")
    expect(page.locator(".signoff-delta")).to_contain_text("Run #1 [Schematic]")
    expect(page.locator(".signoff-delta")).to_contain_text("Run #2 [Post-Layout PEX]")
    child = popup(page, "PPA & Timing")
    expect(child.get_by_label("PVT corner matrix")).to_contain_text("tphl")
    for width in (520, 1120):
        fit(child, width)
    child.close()
    print("Failed specifications, fixed supplies, view labels and custom measurements are shown")


def diagnostics(page, url):
    bad = corner("ss", 1.62, passed=False, failed_specs=["dc_gain_db: 52.1 < 60"])
    start(page, url, chip(), [record("r1", [corner("tt", 1.8), bad], sim_view="schematic")])
    page.locator(".dock-head").get_by_role("button", name="Diagnostics").click()
    card = page.get_by_label("Run failure summary")
    expect(card).to_contain_text("ss")
    expect(card).to_contain_text("dc_gain_db: 52.1 < 60")
    expect(page.locator(".fix-list")).not_to_contain_text("No diagnostics for this run")
    widths(page)
    click(page, "Waveforms")
    click(card, "Open PVT Corners")
    expect(page.get_by_label("PVT corner matrix")).to_be_visible()

    # A run that failed without results leads to its messages.
    calls.clear()
    broken = record("r2", [], succeeded=False)
    responses["/api/project/open"]["runs"] = [broken]
    page.context.route("**/api/**/r2/logs", lambda r: r.fulfill(json=[
        dict(timestamp=stamp, seq=1, severity="error", text="doAnalyses: matrix is singular")]))
    reload(page)
    page.locator(".dock-head").get_by_role("button", name="Diagnostics").click()
    expect(card).to_contain_text("matrix is singular")
    click(card, "Open Errors (1)")
    expect(page.locator(".logs")).to_contain_text("matrix is singular")
    print("A failed run without diagnostics shows its problems and leads to them")


def specifications(page, url):
    server = start(page, url, chip(config=dict(specs="gian_db >= 60, tphl <= 1e-9")))
    click(page, "Flow Config")
    note = page.locator(".spec-names")
    expect(note).to_contain_text("Unknown metric 'gian_db' — did you mean 'dc_gain_db'?")
    expect(note).not_to_contain_text("tphl")
    widths(page)
    click(note, "Use dc_gain_db")
    field = page.get_by_label("Specifications", exact=True)
    expect(field).to_have_value("dc_gain_db >= 60, tphl <= 1e-9")
    expect(note).to_have_count(0)
    field.fill("ugbw_hz >= 1e6; xyzzy > 1")
    field.press("Tab")
    expect(note).to_contain_text("Unknown metric 'xyzzy'")
    expect(note).to_contain_text("Built-in metrics")

    # A measurement that is added next to the settings counts as soon as its file is saved.
    responses["/api/files/tree"] = [dict(name="sources", path="sources", is_dir=True),
                                    dict(name="analog", path="sources/analog", is_dir=True),
                                    dict(name="dac.spice", path=netlist, is_dir=False)]
    click(page, "Split View")
    page.get_by_label("Right tab").select_option("Sources")
    page.locator(f'.file-tree button[title="{netlist}"]').click()
    expect(page.locator(".editor .strip code")).to_have_text(netlist)
    type_in(page, "* xyzzy\n.meas tran xyzzy max v(vout)\n")
    expect(note).to_be_visible()
    page.keyboard.press("Control+s")
    expect(note).to_have_count(0)
    click(page, "Split View")

    # The fix in Preflight goes on with the run that the user asked for.
    field.fill("gian_db >= 60")
    field.press("Tab")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)

    def check(route):
        text = route.request.post_data_json["project"]["config"]["specs"]
        bad = "gian_db" in text
        route.fulfill(json=dict(ready=not bad, issues=[dict(
            code="unknown_spec", severity="error", title="Nothing measures 'gian_db'", detail="Did you mean 'dc_gain_db'?",
            quick_fix=dict(id="rename_spec", label="Use dc_gain_db", description="Correct the name", action=dict(
                kind="set_config", key="specs", value="dc_gain_db >= 60")))] if bad else []))

    page.context.route("**/api/project/preflight", check)
    click(page, "PVT Corners")
    calls.clear()
    click(page, "Run PVT")
    click(dialog(page, "Preflight"), "Use dc_gain_db")
    expect(page.locator("dialog[open]")).to_have_count(0)
    expect(page.locator("footer")).to_contain_text("Running")
    assert len(bodies("flow/run")) == 1
    assert bodies("flow/run")[0]["project"]["config"]["specs"] == server.disk()["config"]["specs"] == "dc_gain_db >= 60"
    expect(page.get_by_label("PVT corner matrix")).to_be_visible()
    print("Misspelled metrics are found while typing, and the Preflight fix continues with the run")


def top_cell(page, url):
    server = start(page, url, chip("mixed_signal"))
    responses["/api/project/preflight"] = dict(ready=False, issues=[dict(
        code="invalid_config", severity="error", title="Invalid configuration", detail=unclear, quick_fix=None)])
    click(page, "Run PVT")
    click(dialog(page, "Preflight"), "Set Analog Top Cell")
    field = page.get_by_label("Analog Top Cell", exact=True)
    expect(field).to_be_focused()
    expect(page.locator(".top-note")).to_contain_text("Digital top module frontend_core stays unchanged for the RTL flow")
    names = page.locator("datalist[id$='-cells'] option")
    expect(names).to_have_count(2)
    assert set(names.evaluate_all("all => all.map(o => o.value)")) == {"switch", "dac4"}
    field.fill("dac")
    expect(page.locator(".top-note")).to_contain_text("No source netlist or schematic has a circuit named 'dac'")
    field.fill("-x")
    expect(field).to_have_attribute("aria-invalid", "true")
    field.fill("dac4")
    expect(page.locator(".top-note [role]")).to_have_count(0)
    expect(page.get_by_label("Top Module", exact=False).first).to_have_value("frontend_core")
    widths(page)
    click(page, "PVT Corners")
    expect(page.get_by_label("Layout Cell Name")).to_have_attribute("placeholder", "dac4")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk()["analog_setup"]["top_cell"] == "dac4" and server.disk()["top_module"] == "frontend_core"

    # The server refuses a run for the same reason, for example after a file has changed.
    responses["/api/project/preflight"] = dict(ready=True, issues=[])
    page.context.route("**/api/flow/run", lambda r: r.fulfill(status=400, json=dict(error=unclear)))
    click(page, "Run PVT")
    click(page.get_by_role("alert").filter(has_text="not clear"), "Set Analog Top Cell")
    expect(field).to_be_focused()
    print("The analog top cell is separate from the digital top module")


def cosim(page, url):
    server = start(page, url, chip("mixed_signal", source_files=[netlist, "sources/rtl/core.v"]))
    responses["/api/rtl/deep-scan"] = dict(report=dict(suggested_top_module="frontend_core", top_ports=[
        dict(name="clk", direction="input", width=1), dict(name="dac", direction="output", width=4)]))
    expect(page.get_by_label("Co-Simulation summary")).to_have_count(0)
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    panel = page.locator(".cosim")
    run = panel.get_by_role("button", name="Run Co-Sim")
    expect(run).to_be_disabled()
    expect(panel).to_contain_text("Enter Tran Step and Tran Stop (ns) to run.")
    panel.get_by_label("Tran Step").fill("0.1")
    expect(panel).to_contain_text("Enter Tran Stop (ns) to run.")
    expect(run).to_be_disabled()
    panel.get_by_label("Tran Stop").fill("300")
    expect(run).to_be_enabled()
    expect(panel).to_contain_text("For multi-bit buses like dac[3:0], connect analog nodes named dac_0, dac_1, …")

    port, node = panel.get_by_label("Port", exact=True), panel.get_by_label("Analog Node", exact=True)
    options = "input => [...input.list.options].map(o => o.value)"
    page.wait_for_function("() => document.querySelector('.cosim [aria-label=Port]').list.options.length === 2")
    assert port.evaluate(options) == ["clk", "dac"]
    page.wait_for_function("() => document.querySelector('.cosim [aria-label=\"Analog Node\"]').list.options.length > 2")
    assert {"dac", "dac_0", "vout", "Xdac.n0"} <= set(node.evaluate(options)) and "ctl" not in node.evaluate(options)
    port.fill("dac")
    expect(panel.get_by_label("Width")).to_have_value("4")
    node.fill("out[3:0]")
    node.press("Tab")
    expect(node).to_have_value("out")
    expect(panel).to_contain_text("Not in the netlist · out_0 … out_3")
    widths(page)
    node.fill("dac")
    expect(panel).not_to_contain_text("Not in the netlist")
    expect(panel).to_contain_text("dac_0 … dac_3")

    # The run succeeds, but one bridge had no effect. Green would hide that.
    run_unsaved(panel, "Run Co-Sim")
    result = panel.get_by_label("Co-simulation result")
    badge = result.locator(".cosim-badge")
    expect(badge).to_have_text("Completed with warnings")
    expect(badge).to_have_class("cosim-badge amber")
    expect(result.get_by_role("alert")).to_contain_text("Unconnected bridge · " + unconnected)
    expect(result).not_to_contain_text("Succeeded")
    widths(page)
    click(page, "PVT Corners")
    card = page.get_by_label("Co-Simulation summary")
    expect(card).to_contain_text("Completed with warnings")
    expect(card).to_contain_text("peak_v = 1.62")
    widths(page)

    # A refresh brings the result back without another run.
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    calls.clear()
    reload(page)
    expect(card).to_contain_text(unconnected)
    child = popup(page, "PPA & Timing")
    expect(child.get_by_label("Co-Simulation summary")).to_contain_text("Completed with warnings")
    child.close()
    click(page, "PVT Corners")
    click(card, "Open Co-Simulation")
    expect(result.locator(".cosim-badge")).to_have_text("Completed with warnings")
    assert not bodies("ams/cosim")

    # A run in a detached window reaches the dashboard, and so does its new result.
    child = popup(page, "Waveforms")
    click(child, "Co-Simulation")
    expect(child.get_by_label("Co-simulation result")).to_contain_text("8123 ms")
    server.cosim = None
    page.context.route("**/api/ams/cosim", lambda r: r.fulfill(json=dict(succeeded=True, engine="ngspice_d_cosim", duration_ms=77)))
    click(child, "Run Co-Sim")
    expect(child.locator(".cosim-badge")).to_have_text("Succeeded")
    expect(child.locator(".cosim-badge")).to_have_class("cosim-badge green")
    for width in (520, 1120):
        fit(child, width)
    child.close()
    click(page, "PVT Corners")
    expect(card).to_contain_text("77 ms")
    expect(card).to_contain_text("Succeeded")
    print("Co-simulation suggests names, needs a stop time, warns in amber, and survives a refresh")


def signoff(page, url):
    server = start(page, url, chip(analog_setup=dict(layout_path=layout, top_cell="dac4")))
    panel = page.get_by_label("Analog Signoff")
    click(panel, "Run Verify")
    expect(panel).to_contain_text("Checked with Magic and Netgen")
    assert bodies("analog/verify")[-1]["cell_name"] == "dac4"

    # An unsaved edit stays unsaved, while the extraction goes to the project file by itself.
    click(page, "Flow Config")
    page.locator("#project-name").fill("Draft")
    click(page, "PVT Corners")
    run_unsaved(panel, "Extract PEX")
    expect(panel).to_contain_text("42 capacitors")
    netlist_path = ".openhighway-work/mychip/pex/dac4.spice"
    expect(page.get_by_label("Unsaved project")).to_be_visible()
    page.wait_for_timeout(150)
    saved = server.disk()
    assert saved["analog_setup"]["pex_netlist_path"] == netlist_path and saved["name"] == project["name"], saved
    click(panel, "Post-Layout (PEX)")
    page.wait_for_timeout(150)
    assert server.disk()["analog_setup"]["sim_view"] == "post_layout_pex" and server.disk()["name"] == project["name"]
    expect(page.locator("dialog[open]")).to_have_count(0)

    page.on("dialog", lambda d: d.accept())
    reload(page)
    expect(panel).to_contain_text("Checked with Magic and Netgen")
    expect(panel).to_contain_text("DRC · 0 violations")
    expect(panel.get_by_role("button", name="Post-Layout (PEX)")).to_have_attribute("aria-pressed", "true")
    expect(panel.get_by_label("PEX netlist")).to_have_value(netlist_path)
    assert len(bodies("analog/pex")) == 1 and len(bodies("analog/verify")) == 1
    widths(page)

    # A result of another layout does not belong here.
    server.verify = dict(server.verify, layout_path="other.gds")
    reload(page)
    expect(panel.get_by_label("PEX netlist")).to_have_value(netlist_path)
    page.wait_for_timeout(300)
    expect(panel).not_to_contain_text("Checked with Magic and Netgen")
    print("DRC and LVS results, the PEX netlist and the simulated view survive a refresh")


def creation(page, url):
    Lab(page, chip())
    page.goto(url)
    page.get_by_role("button", name="Create New Project").first.click()
    box = page.locator("dialog[open]")
    imports = box.get_by_label("Initial files and folders")
    summary = box.get_by_label("Imported layouts")
    expect(summary).to_have_count(0)
    imports.fill("ip\ntop.v")
    expect(summary).to_contain_text("2 layouts will be imported")
    expect(summary).to_contain_text("pll.mag → macros/")
    expect(summary).to_contain_text("ram.gds → macros/")
    expect(summary).to_contain_text("LEF and Liberty")
    for width in (900, 1366):
        fit(page, width)
    box.get_by_label("Domain").select_option("analog")
    expect(summary).to_contain_text("ram.gds → sources/analog/")
    expect(summary).to_contain_text("Choose the layout for DRC, LVS and PEX")
    imports.fill("amp.gds")
    expect(summary).to_contain_text("1 layout will be imported")
    expect(summary).to_contain_text("It becomes the layout for DRC, LVS and PEX")
    imports.fill("top.v")
    expect(summary).to_have_count(0)
    print("The layouts of a new project and their folder are listed before it is created")


cases = (corners, diagnostics, specifications, top_cell, cosim, signoff, creation)

if __name__ == "__main__":
    # Names of cases select some of them.
    main([case for case in cases if len(sys.argv) < 2 or case.__name__ in sys.argv[1:]])
