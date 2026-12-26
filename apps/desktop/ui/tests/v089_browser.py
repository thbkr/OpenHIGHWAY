"""Run after npm run build with python -B tests/v089_browser.py."""
import sys

from playwright.sync_api import expect
from v033_browser import responses, runs, stamp
from v035_browser import click, fit
from v085_browser import load, main, start
from v085ams_browser import Lab, chip, netlist
from v086reliability_browser import waveform


def transient(page, url, chosen=None):
    Lab(page, chip(config=dict(output_node=chosen) if chosen else {}))
    files = [dict(path=f"sim_{key}/tran.raw", label=key, format="spice_raw", size_bytes=9) for key in ("ss", "tt")]
    responses["/api/waveforms/mychip"] = files
    nodes = ["a", "m1#body", "m2#body", "m1#dbody", "m1#sbody", "x1.int", "@m2", "vdd", "y"]
    if chosen:
        nodes.append(chosen)
    waveform(files[0]["path"], [(f"v({node})", "voltage") for node in nodes])
    for signal in responses["/api/waveform/info"]["signals"]:
        signal.update(scope="tran1", id="tran1." + signal["name"])
    responses["/api/waveforms/overlay"] = dict(x_bounds=[0, 100], x_range=[0, 100], traces=[])
    load(page, url)
    click(page, "Waveforms")
    field = page.get_by_label("Waveform path")
    field.fill(files[0]["path"])
    field.press("Enter")
    traces = page.locator(".trace-row .signal-name")
    expected = f"tran1.v({chosen or 'y'})"
    expect(traces.first).to_have_text(expected)
    expect(traces.nth(1 if chosen else 0)).to_have_text("tran1.v(y)")
    expect(traces.nth(2 if chosen else 1)).to_have_text("tran1.v(a)")
    with page.expect_request("**/api/waveforms/overlay") as request:
        click(page, "Overlay Corners")
    assert [s["signal_id"] for s in request.value.post_data_json["sources"]] == [expected] * 2
    overlay = page.get_by_label("Overlay signal")
    overlay.select_option("tran1.v(a)")
    expect(overlay).to_have_value("tran1.v(a)")
    fit(page, 900)
    print("Transient and both overlay corners start with", expected)


def named_output(page, url):
    transient(page, url, "sense")


def supply(page, url):
    server = Lab(page, chip("mixed_signal", config=dict(vdd_v=1.6), source_files=[netlist, "core.v"],
                            analog_setup=dict(analyses=[dict(kind="tran", step_ns=.1, stop_ns=100)])))
    page.on("dialog", lambda d: d.accept())
    load(page, url)
    page.get_by_label("Backend", exact=True).select_option("orfs")
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    panel = page.locator(".cosim")
    vdd = panel.get_by_label("VDD (V)", exact=True)
    expect(vdd).to_have_value("1.6")
    panel.get_by_label("Port", exact=True).fill("clk")
    panel.get_by_label("Analog Node", exact=True).fill("vin")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk()["cosim_setup"].get("vdd_v") is None
    with page.expect_request("**/api/ams/cosim") as request:
        click(panel, "Run Co-Sim")
    sent = request.value.post_data_json
    assert sent["project"]["backend_id"] == "orfs"
    assert sent["vdd_v"] == sent["project"]["backend_configs"]["spice"]["vdd_v"] == 1.6
    vdd.fill("1.3")
    expect(vdd).to_have_value("1.3")
    vdd.clear()
    expect(vdd).to_have_value("")
    vdd.press("Tab")
    expect(vdd).to_have_value("1.6")
    fit(page, 900)
    print("Co-Sim sends the saved 1.6 V supply after switching to ORFS")


def noise(page, url):
    server = Lab(page, chip())
    server.files[netlist] = "* inverter\nVdd vdd 0 1.8\nVin a 0 0.9\nX1 a y vdd 0 inv\n.end"
    load(page, url)
    click(page, "Flow Config")
    setup = page.locator(".ade-setup")
    expect(setup.locator('datalist option[value="Vin"]')).to_have_count(1)
    setup.get_by_role("checkbox", name="Noise", exact=True).check()
    output, source = setup.get_by_label("Output node"), setup.get_by_label("Input source")
    expect(output).to_have_value("y")
    expect(source).to_have_value("Vin")
    expect(page.get_by_role("button", name="Run PVT", exact=True)).to_be_enabled()
    for field, value in [(output, "y"), (source, "Vin")]:
        field.fill("")
        expect(setup.locator("input:invalid")).to_have_count(1)
        for item in (output, source):
            assert item.evaluate("el => el.matches(':invalid')") == (item == field)
            assert item.evaluate("el => getComputedStyle(el).borderTopColor === 'rgb(255, 120, 137)'") == (item == field)
        field.fill(value)
        expect(setup.locator("input:invalid")).to_have_count(0)
    fit(page, 900)
    print("Noise is ready to run and only the missing field has a red border")


def late_noise(page, url):
    server = Lab(page, chip(config=dict(output_node="sense")))
    server.files[netlist] = "* tb\nVin in 0 0.9\nR1 in sense 1k\nR2 sense out 1k"
    load(page, url)
    held = []
    page.context.route("**/api/files/read?**", lambda r: held.append(r))
    with page.expect_request("**/api/files/read?**"):
        click(page, "Flow Config")
    setup = page.locator(".ade-setup")
    setup.get_by_role("checkbox", name="Noise", exact=True).check()
    output = setup.get_by_label("Output node")
    expect(output).to_have_value("sense")
    output.fill("out")
    page.context.unroute("**/api/files/read?**")
    assert held
    for route in held:
        server.api(route)
    expect(setup.get_by_label("Input source")).to_have_value("Vin")
    expect(output).to_have_value("out")
    print("Late netlist defaults preserve user edits")


def sweep(page, url):
    def record(key, digital):
        return dict(sweep_id=key, project_id="mychip", backend_id="orfs", pdk="sky130hd", name=key,
                    started_at=stamp, completed=True, cancelled=False, axes=[], points=[
                        dict(index=0, label="6 ns", overrides={}, status="succeeded", is_pareto=True,
                             metrics=dict(digital=digital, analog_corners=[], extra={}))])

    responses["/api/sweeps/mychip"] = [record("full", dict(total_power_mw=12, fmax_mhz=150)),
                                      record("synth", runs[0]["metrics"]["digital"])]
    start(page, url)
    click(page, "Sweep")
    x, y = page.get_by_label("X axis"), page.get_by_label("Y axis")
    circles = page.locator(".sweep-results circle")
    expect(x).to_have_value("6")
    expect(y).to_have_value("7")
    expect(circles).to_have_count(1)
    x.select_option("0")
    y.select_option("1")
    expect(page.locator(".sweep-results")).to_contain_text("No successful points have both metrics")
    fit(page, 900)
    expect(x).to_have_value("0")
    expect(y).to_have_value("1")
    history = page.get_by_label("Sweep history")
    history.select_option("full")
    expect(circles).to_have_count(1)
    expect(x).to_have_value("0")
    expect(y).to_have_value("1")
    history.select_option("synth")
    expect(circles).to_have_count(1)
    expect(x).to_have_value("6")
    expect(y).to_have_value("7")
    print("Manual axes persist until the selected sweep changes")


cases = transient, named_output, supply, noise, late_noise, sweep
if __name__ == "__main__":
    main([case for case in cases if len(sys.argv) == 1 or case.__name__ in sys.argv])
