"""Run against the production bundle with python -B tests/v081_browser.py."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright
from v033_browser import bodies, calls, project, responses, runs, serve, stamp
from v035_browser import click, fit, run_unsaved
from v070_browser import dist


def open_project(page, url, chip, history):
    calls.clear()
    responses.update({
        "/api/project/open": dict(responses["/api/project/open"], project=chip, runs=history),
        "/api/backends": [dict(id=name, supported_domains=["mixed_signal"], supported_pdks=pdks)
                          for name, pdks in [("spice", ["sky130A", "gf180mcuD"]),
                                             ("librelane", ["sky130A", "gf180mcuD"]),
                                             ("orfs", ["asap7", "sky130hd", "gf180"])]],
        "/api/schema/spice": dict(backend_id="spice", sections=[]),
        "/api/schema/librelane": dict(backend_id="librelane", sections=[]),
        "/api/rtl/regression": [], "/api/autotune": [],
    })
    page.route("**/api/flow/plan", lambda r: r.fulfill(json=dict(
        responses["/api/flow/plan"], backend_id=r.request.post_data_json["backend_id"])))
    page.route_web_socket("**/api/events", lambda ws: None)
    page.goto(url)
    page.locator(".recents button").click()
    expect(page.locator("footer")).to_contain_text("Ready")


def analog(page, url):
    chip = dict(project, domain="mixed_signal", backend_id="spice", pdk="gf180mcuD",
                top_module="amp_tb", config=dict(load_pdk_models=True, vdd_v=3.3))
    stat = dict(name="gain", unit="dB", mean=1, std_dev=.1, min=.9, max=1.1, p05=.9, median=1,
                p95=1.1, sigma3_low=.7, sigma3_high=1.3, sample_count=3, yield_pct=100, passed_count=3,
                bins=[dict(low=.9, high=1.1, count=3, pass_count=3)])
    mc = dict(mc_id="unlimited", project_id=chip["id"], started_at=stamp, corner="tt", mode="process",
              completed_trials=3, total_trials=3, overall_yield_pct=100, completed=True,
              seed=12, stats=[stat], cancelled=False,
              trials=[dict(index=i, seed=i, succeeded=True, passed=True,
                           measurements={stat["name"]: stat["mean"]}) for i in range(3)])
    responses["/api/analog/monte-carlo"] = [
        dict(mc, warning="No specification limits configured."),
        dict(mc, mc_id="partial", total_trials=10, cancelled=True, stats=[dict(stat, limit_min=0)])]
    requests = []

    def handle(route):
        path = urlsplit(route.request.url).path
        requests.append((path, route.request.post_data_json))
        if path.endswith("op-report"):
            route.fulfill(status=404, json=dict(error="not found"))
        elif path.endswith("verify"):
            route.fulfill(status=400, json=dict(error="cancelled"))
        else:
            route.fulfill(json=dict(cancelled=True))

    page.route("**/api/analog/{op-report,verify,pex}", handle)
    open_project(page, url, chip, [])
    inspector = page.locator(".ade-op")
    empty = "Run Operating Point / PVT to inspect device bias"
    expect(inspector).to_contain_text(empty)
    assert not requests
    with page.expect_response("**/api/analog/op-report"):
        click(inspector, "Refresh")
    expect(inspector).to_contain_text(empty)
    expect(inspector).not_to_contain_text("not found")
    assert requests == [("/api/analog/op-report", dict(project_id=chip["id"]))]

    backend = page.get_by_label("Backend", exact=True)
    pdk = page.get_by_label("PDK", exact=True)
    page.once("dialog", lambda d: d.dismiss())
    backend.select_option("librelane")
    expect(backend).to_have_value("spice")
    page.once("dialog", lambda d: d.accept())
    for name, expected in [("librelane", "gf180mcuD"), ("spice", "gf180mcuD"),
                           ("librelane", "gf180mcuD"), ("orfs", "gf180"), ("spice", "gf180mcuD")]:
        with page.expect_response("**/api/config/preview"):
            backend.select_option(name)
        expect(pdk).to_have_value(expected)
        manifest = bodies("config/preview")[-1]
        assert manifest["backend_id"] == name
        assert manifest["config"] == (chip["config"] if name == "spice" else {})

    assert len(requests) == 1
    panel = page.locator(".signoff")
    panel.get_by_label("Layout file").fill("layouts/amplifier.gds")
    cell = panel.get_by_label("Layout Cell Name")
    expect(cell).to_have_attribute("placeholder", "amplifier")
    for action, endpoint, value in [("Run Verify", "verify", "amplifier"), ("Extract PEX", "pex", "amp_core")]:
        if endpoint == "pex":
            cell.fill("  amp_core  ")
        with page.expect_response("**/api/analog/" + endpoint):
            run_unsaved(panel, action)
        expect(panel.get_by_role("status")).to_have_text("Cancelled")
        expect(panel.get_by_role("alert")).to_have_count(0)
        assert requests[-1][1]["cell_name"] == value
    click(page, "Sweep")
    expect(page.get_by_role("button", name="Parameter Sweep")).to_have_attribute("aria-pressed", "true")
    expect(page.get_by_role("button", name="Auto-Tune")).to_have_count(0)
    click(page, "Monte Carlo")
    panel = page.locator(".ade-mc")
    expect(panel).to_contain_text("N/A (No specs)")
    expect(panel).not_to_contain_text("100.0%")
    expect(panel.locator(".ade-hist g[role=button]")).to_have_accessible_name("0.9 to 1.1, 3 samples")
    expect(panel.locator(".green")).to_have_count(0)
    expect(panel.get_by_role("alert")).to_have_text("No specification limits configured.")
    panel.get_by_label("Monte Carlo history").select_option("partial")
    expect(panel.locator("b.ade-warning")).to_contain_text("Partial (3 / 10 trials)")
    expect(panel.locator("b.ade-badge")).to_have_count(0)
    for width in (900, 1280, 1600):
        fit(page, width)
    print("PDK mapping, config restoration, OP silence and 404, cell names, neutral cancellation, sweep and yield passed")


def recovery(page, url):
    chip = dict(project, domain="mixed_signal")
    responses["/api/rtl/deep-scan"] = dict(report=dict(top_ports=[]))
    responses["/api/project/mychip/checkpoints"] = [dict(node_id="finish", label="Final", gds_path="6_final.gds")]
    errors = [dict(timestamp=stamp, seq=i, severity=kind, text=text) for i, (kind, text) in enumerate([
        ("stderr", "Elapsed time: 2s"), ("stderr", "Sourcing xschemrc"), ("error", "Netlist unavailable")])]
    page.route("**/api/**/logs", lambda r: r.fulfill(json=errors))
    open_project(page, url, chip, runs)
    badge = page.locator(".dock-head button").filter(has_text="Errors")
    expect(badge.locator("small")).to_have_text("1")
    badge.click()
    expect(page.locator(".logs")).to_contain_text("Netlist unavailable")
    expect(page.locator(".logs")).not_to_contain_text("Sourcing")
    for endpoint in ("signoff/lvs", "digital/lec", "sim/rtl", "ams/cosim"):
        page.route("**/api/" + endpoint, lambda r: r.fulfill(status=409, json=dict(error="busy")))
    for path in ("signoff/lvs/cancel/mychip", "digital/lec/cancel", "sim/cancel/mychip", "ams/cosim/cancel"):
        responses["/api/" + path] = dict(cancelled=True)

    def recover(container, action, path, start=click):
        start(page, action)
        button = container.get_by_role("button", name="Cancel Running Job")
        expect(button).to_be_enabled()
        expect(container.locator(".job-conflict")).to_contain_text("already running")
        fit(page, 900)
        fit(page, 1440)
        button.click()
        expect(container.get_by_text("Cancelled", exact=True)).to_be_visible()
        expect(container.get_by_role("alert")).to_have_count(0)
        assert bodies(path) == [None if path.endswith("mychip") else dict(project_id=chip["id"])]

    recover(page.locator(".digital-summary"), "Run LVS", "signoff/lvs/cancel/mychip")
    recover(page.locator(".lec"), "Run LEC", "digital/lec/cancel")
    click(page, "Waveforms")
    recover(page.get_by_role("dialog"), "Run", "sim/cancel/mychip")
    click(page.get_by_role("dialog"), "Close")
    click(page, "Co-Simulation")
    panel = page.locator(".cosim")
    for key, value in dict(analog_netlist="amp.spice", tran_step_ns="0.1", tran_stop_ns="120").items():
        panel.locator(f'[name="{key}"]').fill(value)
    panel.get_by_label("Port", exact=True).fill("clk")
    panel.get_by_label("Analog Node", exact=True).fill("sense")
    recover(panel, "Run Co-Sim", "ams/cosim/cancel", run_unsaved)
    page.route("**/api/ams/cosim", lambda r: r.fulfill(json=dict(succeeded=False, error="cancelled")))
    with page.expect_response("**/api/ams/cosim"):
        run_unsaved(panel, "Run Co-Sim")
    expect(panel.get_by_role("status")).to_have_text("Cancelled")
    expect(panel.locator(".red")).to_have_count(0)
    print("Errors excludes informational stderr. All four 409 recovery buttons cancelled the correct job.")


def signals(page, url):
    name = "m.x1.xm1.msky130_fd_pr__pfet_01v8#body"
    path = "outputs/op.raw"
    names = [f"v(n{i})" for i in range(6)] + [name]
    signals = [dict(id=n, scope="sky130_fd_pr__pfet_01v8", name=n, unit="V", domain="analog", kind="real", bit_width=1)
               for n in names]
    responses["/api/waveform/info"] = dict(document_id=path, format="raw", signals=signals,
        x_bounds=[0, 1], x_unit="ns", x_axis_label="Time", x_is_log=False)
    responses["/api/waveform/query"] = dict(document_id=path, series=[], x_range=[0, 1])
    open_project(page, url, project, [])
    click(page, "Waveforms")
    page.get_by_label("Waveform path").fill(path)
    click(page.locator(".waveforms"), "Open")
    tree = page.locator(".signal-tree")
    search = tree.get_by_label("Find signals")
    add = tree.get_by_role("button", name="Add All")
    search.fill("#body")
    expect(tree.locator(".signal-list label")).to_have_count(1)
    for width in (900, 1280, 1600):
        fit(page, width)
        assert tree.evaluate("""el => [...el.querySelectorAll('section, h3, label, .signal-list, .scope-list')]
            .every(n => n.scrollWidth === n.clientWidth)""")
        assert tree.locator(".signal-list span").evaluate("""el =>
            el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === 'ellipsis'""")
        search.click()
        add.click(trial=True)
    add.click()
    expect(tree.locator(".signal-list input")).to_be_checked()
    print("Long SKY130 names truncate with 0px overflow and working search and Add All at 900/1280/1600")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (analog, recovery, signals):
            page = browser.new_page(viewport={"width": 1440, "height": 900})
            page.set_default_timeout(6000)
            page.route("**/api/**", serve)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            case(page, f"http://127.0.0.1:{server.server_port}/?mode=http")
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
