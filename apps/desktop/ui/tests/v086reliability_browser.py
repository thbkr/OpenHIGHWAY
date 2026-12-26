"""Run the reliability checks with python -B tests/v086reliability_browser.py after npm run build."""
import sys

from playwright.sync_api import expect
from v033_browser import frame_probe, responses, runs, stamp, tb
from v035_browser import click, fit
from v085_browser import load, main, start
from v085ams_browser import Lab, chip, corner, netlist, record, reload, widths


def pvt(page, url):
    values = dict(onoise_total=0.000747007, inoise_total=0.00106137)
    corners = [corner("tt", 1.8, ugbw_hz=4e6, custom_specs=values),
               corner("ss", 1.6, passed=False), corner("ff", 2, warnings=["Check supply"])]
    saved = record("limited", corners, config_snapshot=dict(specs="dc_gain_db >= 60"))
    saved["metrics"]["extra"]["corner_summary"]["ranges"] = {
        key: dict(min=value, max=value, min_corner="tt", max_corner="tt")
        for key, value in dict(values, ugbw_hz=4e6).items()}
    unchecked = record("unchecked", [corner("tt", 1.8), corner("ss", 1.6, dc_gain_db=None, custom_specs={})],
                       config_snapshot={})
    empty = record("empty", [corner("ss", 1.6, dc_gain_db=None, custom_specs={})])
    server = Lab(page, chip(top_module=""), [unchecked, empty, saved])
    server.files[netlist] = "* Standalone testbench\nIbias out 0 10u\nVin in 0 1\nR1 in out 2k\n.end"
    responses["/api/flow/plan"]["nodes"] = [
        dict(id=name, label=name, status="pending", group="PVT", depends_on=[], produced_artifacts=[])
        for name in ("sim_tt", "sim_ss", "sim_ff", "summarize")]
    load(page, url)
    for attempt in range(2):
        if attempt:
            reload(page)
        expect(page.locator(".stage .succeeded_with_warnings")).to_have_count(3)
        expect(page.locator(".stage .succeeded")).to_have_count(1)
        expect(page.get_by_role("button", name="Run PVT", exact=True)).to_be_enabled()
        expect(page.get_by_text("Top Module is required.", exact=True)).to_have_count(0)
    cards = page.locator(".range")
    bandwidth = cards.filter(has_text="UGBW")
    expect(bandwidth).to_contain_text("1/3 corners · 2 unmeasured")
    expect(bandwidth.locator("strong")).to_have_count(1)
    expect(cards.filter(has_text="Output Noise (RMS)")).to_contain_text("747 µVrms")
    expect(cards.filter(has_text="Input Noise (RMS)")).to_contain_text("1.06 mVrms")
    widths(page)
    page.get_by_label("Review run").select_option("0")
    matrix = page.get_by_label("PVT corner matrix")
    expect(matrix).to_contain_text("No specs")
    expect(matrix).to_contain_text("No data")
    expect(matrix.locator(".green")).to_have_count(0)
    expect(page.locator(".corner-summary")).not_to_contain_text("passed")
    page.get_by_label("Review run").select_option("1")
    expect(page.locator(".corner-summary")).to_contain_text("No data")
    expect(matrix.locator(".green")).to_have_count(0)
    click(page, "Flow Config")
    setup = page.locator(".ade-setup")
    expect(setup.locator('datalist option[value="Vin"]')).to_have_count(1)
    for kind in ("DC", "AC", "Noise"):
        setup.get_by_role("checkbox", name=kind, exact=True).check()
    source = setup.get_by_label("Source", exact=True)
    expect(source).to_have_value("Vin")
    options = "input => Array.from(input.list.options, option => option.value)"
    assert source.evaluate(options) == ["Ibias", "Vin"]
    outputs = setup.get_by_label("Output node")
    expect(outputs).to_have_count(2)
    for field in outputs.all():
        assert "out" in field.evaluate(options)
    source.fill("")
    expect(source).to_have_attribute("placeholder", "Enter voltage/current source")
    expect(page.locator("footer")).to_contain_text("Enter DC sweep source")
    expect(page.locator("main > .error")).to_have_count(0)
    widths(page)
    print("PVT restoration, coverage, noise, testbench-only runs and analysis suggestions passed")


def history(page, url):
    page.context.add_init_script(frame_probe)
    failed = dict(runs[0], succeeded=False, metrics=dict(extra=dict(failed_node_id="floorplan"), analog_corners=[]))
    latest = dict(runs[1], layout_snapshot_path="snapshots/r2/final.gds")
    responses["/api/flow/plan"]["nodes"][1]["depends_on"] = ["synth"]
    responses["/api/flow/plan"]["nodes"][2]["depends_on"] = ["floorplan"]
    start(page, url, history=[failed, latest])
    picker = page.get_by_label("Review run")
    expect(page.locator('.stage-files button[title="3_place.def"]')).to_be_visible()
    click(page, "Layout")
    expect(page.locator(".layout-tab .document-id")).to_have_text(latest["layout_snapshot_path"])
    click(page, "PPA & Timing")
    picker.select_option("0")
    expect(page.locator('.stage[title="Not reached in Run #1"]')).to_be_disabled()
    expect(page.locator(".stage-files")).to_have_count(0)
    click(page, "Layout")
    expect(page.get_by_label("Workspace artifact path")).to_have_value("")
    expect(page.get_by_label("Stage checkpoint").locator("option")).to_have_count(1)
    expect(page.locator(".layout-tab .document-id")).to_have_count(0)
    click(page, "PPA & Timing")
    picker.select_option("1")
    click(page, "Layout")
    expect(page.locator(".layout-tab .document-id")).to_have_text(latest["layout_snapshot_path"])
    expect(page.get_by_label("Stage checkpoint")).to_contain_text("3_place")
    print("Unreached stages and later workspace artifacts stay out of failed run review")


def bounds_and_sweep(page, url):
    page.context.add_init_script(frame_probe)
    responses["/api/rtl/deep-scan"] = dict(report=dict(macro_instances=[], top_ports=[], detected_modules=[]))
    responses["/api/floorplan/validate"] = dict(valid=True, issues=[], macro_area_um2=0)
    responses["/api/sweeps/mychip"] = [dict(
        sweep_id="s1", project_id="mychip", backend_id="orfs", pdk="sky130hd", name="Synthesis", started_at=stamp,
        completed=True, cancelled=False, axes=[], points=[
            dict(index=0, label="6 ns", overrides={}, status="succeeded", is_pareto=True, metrics=runs[0]["metrics"])])]
    start(page, url)
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "Bounds")
    page.get_by_label("Die area", exact=True).fill("0 0 360 240")
    page.get_by_label("Core area", exact=True).fill("10 10 350 230")
    click(page, "Apply bounds")
    click(page, "Flow Config")
    expect(page.get_by_label("Die Area", exact=True)).to_have_value("0 0 360 240")
    click(page, "Sweep")
    results = page.locator(".sweep-results")
    expect(results).to_contain_text("try Synth Area and Instances")
    expect(results).not_to_contain_text("Waiting")
    page.get_by_label("X axis").select_option(label="Synth Area (µm²) ↓")
    page.get_by_label("Y axis").select_option(label="Instances ↓")
    expect(results.locator("circle")).to_have_count(1)
    expect(results.locator("tbody")).to_contain_text("523.75")
    widths(page)
    print("Floorplan-only die area and completed synthesis sweep metrics passed")


def waveform(path, signals):
    responses["/api/waveform/info"] = dict(document_id=path, format=path.split(".")[-1] if not path.endswith(".raw") else "spice_raw",
        signals=[dict(id="top." + name, name=name, scope="top", bit_width=1, kind=kind,
                      domain="digital" if kind == "wire" else "analog") for name, kind in signals],
        x_bounds=[0, 100], x_unit="ns", x_axis_label="Time", x_is_log=False)
    responses["/api/waveform/query"] = dict(document_id=path, series=[], x_range=[0, 100])


def rtl(page, url):
    path = "outputs/failure.vcd"
    waveform(path, [("clk", "wire")])
    responses["/api/sim/rtl"] = dict(succeeded=False, waveform_path=path, duration_ms=42, simulator_used="verilator",
                                      stdout="", stderr="Assertion failed")
    start(page, url)
    click(page, "Waveforms")
    bar = page.locator(".sim-runner")
    expect(bar.get_by_label("Active testbench")).to_have_value(tb)
    click(bar, "Run")
    expect(bar).to_contain_text("Failed · 42 ms")
    expect(page.get_by_label("Waveform path")).to_have_value(path)
    expect(page.locator(".trace-row")).to_be_visible()
    expect(page.locator("dialog[open]")).to_have_count(0)
    fit(page, 1366, 768)
    responses["/api/sim/rtl"].update(waveform_path=None)
    click(bar, "Re-run")
    expect(page.get_by_role("dialog").locator(".sim-console")).to_contain_text("Assertion failed")
    print("Failed RTL simulation opens the waveform and names the failure")


def cosim(page, url):
    path = "outputs/cosim.raw"
    server = Lab(page, chip("mixed_signal", source_files=[netlist, "core.v"]))
    server.cosim = dict(succeeded=True, engine="ngspice", duration_ms=42, waveform_path=path, digital_signals=["clk", "dac"])
    responses["/api/rtl/deep-scan"] = dict(report=dict(top_ports=[
        dict(name="clk", direction="input"), dict(name="dac", direction="output", width=2),
        dict(name="done", direction="output")]))
    waveform(path, [(f"i(v{i})", "current") for i in range(8)] +
             [("clk", "wire"), ("dac_0", "wire"), ("dac_1", "wire"), ("v(out)", "voltage")])
    load(page, url)
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    expect(page.get_by_label("Co-simulation result")).to_contain_text("Digital outputs missing from waveform · done")
    click(page, "Open Synchronized Waveform")
    expect(page.locator(".waveforms > .ade-warning")).to_contain_text("waveform · done")
    expect(page.locator(".trace-row .signal-name").first).to_have_text("top.clk")
    expect(page.locator(".trace-row .signal-name").nth(3)).to_have_text("top.v(out)")
    widths(page)
    print("Co-Sim port selection and missing output notice passed")


if __name__ == "__main__":
    main([case for case in (pvt, history, bounds_and_sweep, rtl, cosim) if not sys.argv[1:] or case.__name__ in sys.argv[1:]])
