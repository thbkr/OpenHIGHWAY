"""Run after npm run build with python -B tests/v093_browser.py."""
from playwright.sync_api import expect
from v033_browser import bodies, check_canvas, frame_probe, responses, runs
from v035_browser import click
from v085_browser import load, main
from v090tools_browser import change
from v092_browser import PowerDisk, power_url, result, widths

saved = power_url + "/mychip"
vcd = dict(result, activity_path="sim/top.vcd", format="vcd", warnings=[], time_window_ns=[50, 150])


def eco(page, url):
    server = PowerDisk(page)
    fingerprints = responses["/api/project/fingerprint"] = dict(sources_fingerprint="rtl", dynamic_power_fingerprint="current")
    responses[saved] = vcd
    load(page, url)
    card = page.locator(".dynamic-power")
    badge = card.get_by_text("Outdated", exact=True)
    expect(card).to_contain_text("Window 50–150 ns")
    expect(badge).to_have_count(0)
    fingerprints.update(dynamic_power_fingerprint="eco")
    server.send(event="run_started", run_id="live", graph=responses["/api/flow/plan"])
    server.send(event="run_finished", record=dict(runs[-1], run_id="live", label="ECO"))
    expect(badge).to_be_visible()
    responses[power_url] = dict(vcd, sources_fingerprint="eco")
    click(card, "Run Dynamic Power")
    expect(badge).to_have_count(0)
    assert bodies("digital/dynamic-power")[-1]["time_window_ns"] == [50, 150]
    print("#154 power becomes outdated after an ECO with unchanged RTL and fresh after reanalysis")


def window(page, url):
    PowerDisk(page)
    responses[saved] = vcd
    load(page, url)
    card = page.locator(".dynamic-power")
    start, end = card.get_by_label("Start (ns)"), card.get_by_label("End (ns)")
    expect(card).to_contain_text("VCD · sim/top.vcd · Scope tb/cpu · Window 50–150 ns")
    expect(start).to_have_value("50")
    expect(end).to_have_value("150")
    end.fill("200")
    responses[power_url] = dict(vcd, time_window_ns=[50, 175.5])
    click(card, "Run Dynamic Power")
    expect(card).to_contain_text("Window 50–175.5 ns")
    expect(end).to_have_value("200")
    pending = []
    page.route("**" + saved, lambda route: pending.append(route), times=1)
    with page.expect_request("**" + saved):
        page.reload()
    start.fill("10")
    pending.pop().fulfill(json=vcd)
    expect(card).to_contain_text("Window 50–150 ns")
    expect(start).to_have_value("10")
    expect(end).to_have_value("")
    responses[saved] = dict(result, time_window_ns=None)
    page.reload()
    expect(card).to_contain_text("Full trace")
    expect(start).to_have_value("")
    expect(end).to_have_value("")
    print("#155 restored, clamped and full-trace windows stay independent of edits during a late restore")


def coverage(page, url):
    PowerDisk(page)
    net, = result["dynamic_ir_drop"]
    responses[saved] = dict(vcd, toggle_coverage_pct=3.1, annotated_nets=2, total_nets=65,
                            dynamic_ir_drop=[net, dict(net, net_name="VSS", passed=False)])
    load(page, url)
    card = page.locator(".dynamic-power")
    table = card.get_by_role("table", name="Dynamic IR Drop")
    kpi = card.locator(".power-result strong")
    expect(kpi).to_have_text("Toggle Coverage 3.1% · Low coverage")
    expect(table.locator(".amber")).to_have_text("Pass (low activity)")
    expect(table.locator(".red")).to_have_text("Fail")
    expect(kpi).to_have_css("color", table.locator(".amber").evaluate("el => getComputedStyle(el).color"))
    expect(card.get_by_role("heading", name="Dynamic IR Drop (window average)")).to_be_visible()
    expect(card).to_contain_text("PDNSim reports window-average IR drop over the activity interval")
    expect(card).to_contain_text("does not measure single-cycle instantaneous peaks")
    widths(page)
    responses[power_url] = dict(vcd, toggle_coverage_pct=None, annotated_nets=2, total_nets=20)
    click(card, "Run Dynamic Power")
    expect(kpi).to_have_text("Toggle Coverage — · Low coverage")
    expect(table.locator(".amber")).to_have_text("Pass (low activity)")
    responses[power_url] = dict(result, toggle_coverage_pct=5.4, annotated_nets=39, total_nets=719, warnings=[])
    click(card, "Run Dynamic Power")
    expect(kpi).to_have_text("Toggle Coverage 5.4%")
    expect(table.locator(".green")).to_have_text("Pass")
    expect(card).to_contain_text("Full trace")
    print("#156 low activity qualifies only passing nets, normal coverage stays clean, #157 PDNSim averaging is explicit")


def picker(page, url):
    page.add_init_script(frame_probe)
    server = PowerDisk(page)
    responses["/api/waveforms/mychip"] = [dict(path="last.fst")]
    load(page, url)
    card = page.locator(".dynamic-power")
    hint = card.get_by_text("RTL simulations without")
    expect(hint).to_contain_text(".fst")
    expect(hint).to_contain_text(".vcd or .saif")
    expect(hint).to_contain_text('$dumpfile("sim.vcd")')
    widths(page)
    click(page, "Layout")
    field = page.get_by_label("Workspace artifact path")
    field.fill("out/top.def")
    page.evaluate("window.framesSent = []; window.draws = 0")
    field.press("Enter")
    check_canvas(page)
    page.evaluate("window.framesSent = []")
    click(page, "PPA & Timing")
    responses["/api/files/tree"].append(dict(name="top.SAIF", path="sim/top.SAIF", is_dir=False))
    change(server, "sim/top.SAIF")
    expect(card.locator("datalist option")).to_have_count(1)
    expect(hint).to_have_count(0)
    responses[power_url] = vcd
    card.get_by_label("Activity file").fill("sim/top.vcd")
    click(card, "Run Dynamic Power")
    expect(card).to_contain_text("Window 50–150 ns")
    click(card, "View Dynamic IR Heatmap")
    expect(page.get_by_role("combobox", name="Heatmap")).to_have_value("dynamic_ir_drop")
    page.wait_for_timeout(350)
    assert page.evaluate("framesSent.length") == 0
    print("#157 FST hint clears on discovery, pan and zoom reproject, power and overlay changes request zero extra frames")


if __name__ == "__main__":
    main((eco, window, coverage, picker))
