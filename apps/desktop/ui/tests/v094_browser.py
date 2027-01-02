"""Run after npm run build with python -B tests/v094_browser.py."""
from playwright.sync_api import expect
from v033_browser import bodies, check_canvas, frame_probe, responses
from v035_browser import click
from v085_browser import load, main
from v092_browser import PowerDisk, power_url, widths
from v093_browser import saved, vcd

trace = dict(vcd, time_window_ns=[100, 200])
ir_label = "Run Dynamic IR Drop (PDNSim)"


def rerun(page, url):
    page.add_init_script(frame_probe)
    PowerDisk(page)
    responses[saved] = dict(trace, sources_fingerprint="old")
    responses[power_url] = trace
    load(page, url)
    card = page.locator(".dynamic-power")
    badge = card.get_by_text("Outdated", exact=True)
    expect(badge).to_be_visible()
    expect(card.get_by_label(ir_label)).to_be_checked()
    expect(card.get_by_label("Scope", exact=True)).to_have_value("tb/cpu")
    click(page, "Layout")
    field = page.get_by_label("Workspace artifact path")
    field.fill("out/top.def")
    page.evaluate("window.framesSent = []; window.draws = 0")
    field.press("Enter")
    check_canvas(page)
    page.evaluate("window.framesSent = []")
    click(page, "PPA & Timing")
    click(card, "Run Dynamic Power")
    expect(badge).to_have_count(0)
    req, = bodies("digital/dynamic-power")
    assert req.pop("project")["id"] == "mychip"
    assert req == dict(activity_path="sim/top.vcd", format="vcd", scope="tb/cpu",
                       time_window_ns=[100, 200], run_dynamic_ir_drop=True), req
    expect(card.get_by_role("table", name="Dynamic IR Drop")).to_contain_text("VCC")
    click(card, "View Dynamic IR Heatmap")
    expect(page.get_by_role("combobox", name="Heatmap")).to_have_value("dynamic_ir_drop")
    page.wait_for_timeout(350)
    assert page.evaluate("framesSent.length") == 0
    print("#158 outdated rerun preserves scope, IR table and heatmap with pan/zoom reprojection and zero extra frames")


def late_restore(page, url):
    PowerDisk(page)
    pending = []
    page.route("**" + saved, lambda route: pending.append(route), times=1)
    with page.expect_request("**" + saved):
        load(page, url)
    card = page.locator(".dynamic-power")
    scope = card.get_by_label("Scope", exact=True)
    ir = card.get_by_label(ir_label)
    scope.fill("tb/manual")
    ir.check()
    ir.uncheck()
    pending.pop().fulfill(json=trace)
    expect(card).to_contain_text("Window 100–200 ns")
    expect(card.get_by_label("Activity file")).to_have_value("sim/top.vcd")
    expect(card.get_by_label("Start (ns)")).to_have_value("100")
    expect(card.get_by_label("End (ns)")).to_have_value("200")
    expect(scope).to_have_value("tb/manual")
    expect(ir).not_to_be_checked()
    print("#158 late load restores only untouched fields")


def switch_file(page, url):
    PowerDisk(page)
    responses[saved] = trace
    responses["/api/waveforms/mychip"] = [dict(path="short.saif")]
    responses[power_url] = dict(trace, activity_path="short.saif", format="saif", time_window_ns=None, scope=None)
    load(page, url)
    card = page.locator(".dynamic-power")
    path = card.get_by_label("Activity file")
    scope = card.get_by_label("Scope", exact=True)
    start, end = card.get_by_label("Start (ns)"), card.get_by_label("End (ns)")
    expect(start).to_have_value("100")
    expect(end).to_have_value("200")
    expect(scope).to_have_value("tb/cpu")
    option = card.locator('datalist option[value="short.saif"]')
    path.fill(option.get_attribute("value"))
    expect(start).to_have_value("")
    expect(end).to_have_value("")
    expect(scope).to_have_value("")
    expect(card.get_by_label(ir_label)).to_be_checked()
    expect(card).to_contain_text("Window 100–200 ns")
    click(card, "Run Dynamic Power")
    expect(card).to_contain_text("Full trace")
    req, = bodies("digital/dynamic-power")
    req.pop("project")
    assert req == dict(activity_path="short.saif", format="saif", run_dynamic_ir_drop=True), req
    scope.fill("tb/manual")
    start.fill("1")
    end.fill("5")
    path.select_text()
    path.press_sequentially("manual.vcd")
    expect(start).to_have_value("")
    expect(end).to_have_value("")
    expect(scope).to_have_value("tb/manual")
    expect(card.get_by_label(ir_label)).to_be_checked()
    print("#160 switching files drops the window and restored scope, retaining manual scope and IR")


def units(page, url):
    PowerDisk(page)
    responses[saved] = dict(trace,
        dynamic_power=dict(internal_mw=0.04472858, switching_mw=0, leakage_mw=2.299119e-7, total_mw=0.04472881),
        static_power=dict(internal_mw=0.04, switching_mw=None, leakage_mw=0.000012345, total_mw=0.040012345))
    load(page, url)
    table = page.get_by_role("table", name="Dynamic vs Static (Vectorless) Power")
    expect(table.locator("th")).to_have_text(["Component", "Dynamic", "Static", "Delta %"])
    rows = table.locator("tbody tr")
    expect(rows.nth(0).locator("td")).to_have_text(["Internal", "44.7 µW", "40 µW", "+11.8%"])
    expect(rows.nth(0).get_by_text("44.7 µW")).to_have_attribute("title", "0.04472858 mW")
    expect(rows.nth(1).locator("td")).to_have_text(["Switching", "0 mW", "—", "—"])
    expect(rows.nth(2).locator("td")).to_have_text(["Leakage", "230 pW", "12.3 nW", "-98.1%"])
    widths(page)
    print("Readable SI power, exact tooltip, zero versus missing and 0px overflow at 900/1280/1600px")


if __name__ == "__main__":
    main((rerun, late_restore, switch_file, units))
