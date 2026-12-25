"""Run after npm run build with python -B tests/v080_browser.py."""
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread

from playwright.sync_api import sync_playwright, expect
from v033_browser import bodies, project, responses, serve, stamp
from v035_browser import click, fit, popup, run_unsaved
from v070_browser import dist


def widths(page, sizes=(900, 1280, 1600)):
    for width in sizes:
        fit(page, width)
        overflow = page.evaluate("""() => [...document.querySelectorAll(
          'dialog,.waveforms,.lab-panel,.lab-panel div,.lab-panel fieldset,.padring,.padring div,.padring fieldset'
        )].filter(e => e.clientWidth && e.scrollWidth > e.clientWidth)
          .map(e => [e.className, e.scrollWidth - e.clientWidth])""")
        assert not overflow, (width, overflow)


def cosim(page):
    page.get_by_label("Project", exact=True).select_option("demo-opamp_top")
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    panel = page.locator(".cosim")
    panel.get_by_label("Digital Top").fill("counter")
    panel.get_by_label("Digital Sources").fill("apps/desktop/ui/examples/rtl/counter.v")
    panel.get_by_label("Tran Step").fill("0.1")
    panel.get_by_label("Tran Stop").fill("160")
    panel.get_by_label("Port", exact=True).fill("clk")
    panel.get_by_label("Analog Node", exact=True).fill("sense")
    click(panel, "Add Bridge")
    panel.get_by_label("Port", exact=True).last.fill("count")
    panel.get_by_label("Analog Node", exact=True).last.fill("dac")
    panel.get_by_label("Direction").last.select_option("digital_to_analog")
    panel.get_by_label("Width").last.fill("2")
    run_unsaved(panel, "Run Co-Sim")
    expect(panel.get_by_role("log")).to_contain_text("Verilator")
    click(panel, "Cancel")
    expect(panel).to_contain_text("Cancelled")
    run_unsaved(panel, "Run Co-Sim")
    expect(panel).to_contain_text("v(dac_1)")
    expect(panel).to_contain_text("peak_v")
    expect(panel).to_contain_text("Digital · clk, count")
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")
    click(panel, "Open Synchronized Waveform")
    expect(page.get_by_label("Waveform path")).to_have_value(".openhighway-work/demo-opamp_top/cosim/cosim.raw")
    expect(page.locator(".wave-grid")).to_be_visible()
    click(page, "Co-Simulation")
    click(panel, "Open Wrapper Deck")
    expect(page.locator(".cm-content")).to_contain_text("A_dig")
    click(page, "Waveforms")
    child = popup(page, "Waveforms")
    expect(child.locator(".wave-grid")).to_be_visible()
    expect(child.get_by_label("Waveform path")).to_have_value(".openhighway-work/demo-opamp_top/cosim/cosim.raw")
    click(child, "Co-Simulation")
    widths(child, (520, 1120))
    child.close()
    print("Co-simulation, cancellation, live log, measurements, waveform and deck passed")


def padring(page):
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "I/O Padring")
    panel = page.locator(".padring")
    panel.get_by_label("Enable Full-Chip Padring").check()
    for name, n in [("Die Width", 950), ("Die Height", 800), ("Pad Ring Margin", 90), ("Pad Pitch", 70)]:
        panel.get_by_label(name).fill(str(n))
    for edge, role in [("North", "digital_in"), ("South", "analog_io"), ("East", "vdd_core"), ("West", "vss_core")]:
        click(panel, edge + " · 0")
        click(panel, "Add Pad")
        panel.get_by_label("Role").select_option(role)
        if edge == "North":
            panel.get_by_label("Signal").fill("clk")
    click(panel, "Add Pad")
    panel.get_by_label("Signal").last.fill("rst")
    click(panel.locator(".ring-list .ade-card").last, "Move pad up")
    expect(panel.get_by_label("Signal").first).to_have_value("rst")
    panel.get_by_label("Bondpad", exact=True).first.uncheck()
    expect(panel.locator("svg [data-role]")).to_have_count(5)
    expect(panel.locator("svg [data-role] circle")).to_have_count(4)
    click(panel, "Validate & Preview")
    expect(panel).to_contain_text("missing_power_pad")
    expect(panel).to_contain_text("picorv32_chip.v")
    expect(panel).to_contain_text("padring.tcl")
    expect(panel).to_contain_text("place_pad")
    click(panel, "Generate Padring Files")
    expect(panel).to_contain_text("Generated · 5 pads")
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")
    click(panel, "Macro Placement")
    click(page, "I/O Padring")
    expect(panel.get_by_label("Signal")).to_have_value("clk")
    child = popup(page, "Layout")
    click(child, "Floorplan Editor")
    click(child, "I/O Padring")
    expect(child.locator(".padring svg [data-role]")).to_have_count(5)
    widths(child, (520, 1120))
    child.close()
    print("Ring geometry, order, preview, generation and manifest synchronization passed")


def cluster(page):
    click(page, "Slurm Cockpit")
    panel = page.get_by_role("dialog")
    click(panel, "Refresh Cluster")
    expect(panel.locator("tr.current")).to_have_count(2)
    panel.get_by_label("My Jobs Only").uncheck()
    expect(panel).to_contain_text("lab-peer")
    widths(page)
    page.once("dialog", lambda d: d.accept())
    click(panel.locator("tr.current").first, "Cancel")
    expect(panel.locator("tr.current")).to_have_count(1)
    click(panel, "Close")
    page.get_by_label("Target", exact=True).select_option("ssh_remote")
    page.get_by_label("Host", exact=True).fill("lab-server")
    click(page, "Apply target")
    click(page, "Slurm Cockpit")
    expect(panel).to_contain_text("lab-server")
    expect(panel.locator("tr.current")).to_have_count(2)
    click(panel, "Close")
    print("Slurm local and SSH resources, queue, ownership filter and cancellation passed")


def tune(page):
    click(page, "Sweep")
    click(page, "Auto-Tune")
    panel = page.locator(".tuner")
    click(panel, "Add Knob")
    panel.get_by_role("combobox", name="Key", exact=True).select_option("clock_period_ns")
    panel.get_by_label("Step", exact=True).fill("0.25")
    panel.get_by_label("Objective").select_option("min_area")
    click(panel, "Start Auto-Tune")
    expect(panel.locator("progress")).to_be_visible()
    click(panel, "Cancel")
    expect(panel.get_by_role("status")).to_have_text("Cancelled")
    panel.get_by_label("Objective").select_option("close_timing")
    click(panel, "Start Auto-Tune")
    expect(panel.get_by_role("status")).to_have_text("Converged")
    expect(panel).to_contain_text("Relax clock period")
    expect(panel).to_contain_text("clock_period_ns = 10.5")
    panel.get_by_label("Auto-Tune history").select_option(index=1)
    expect(panel.get_by_role("status")).to_have_text("Cancelled")
    panel.get_by_label("Auto-Tune history").select_option(index=0)
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")
    click(panel, "Apply Best Settings")
    expect(page.get_by_label("Clock Period", exact=True)).to_have_value("10.5")
    click(page, "Sweep")
    child = popup(page, "Sweep")
    click(child, "Auto-Tune")
    expect(child.locator(".tuner select[aria-label='Auto-Tune history'] option")).to_have_count(2)
    click(child, "Start Auto-Tune")
    expect(child.locator(".tuner")).to_contain_text("Converged")
    widths(child, (520, 1120))
    child.close()
    print("Auto-Tune progress, cancellation, trajectory, history and applied config passed")


def mixed_http(page, url):
    chip = dict(project, domain="mixed_signal")
    responses.update({
        "/api/project/open": dict(responses["/api/project/open"], project=chip),
        "/api/ams/cosim": dict(succeeded=False, engine="ngspice_d_cosim", duration_ms=18, error="Missing bridge"),
        "/api/hpc/slurm/status": dict(available=False, host="local", detail="sinfo missing", checked_at=stamp),
        "/api/autotune": [],
    })
    sockets = []
    page.route("**/api/**", serve)
    page.route_web_socket("**/api/events", lambda ws: sockets.append(ws))
    page.goto(url + "?mode=http")
    page.locator(".recents button").click()
    expect(page.locator("footer")).to_contain_text("Ready")
    click(page, "Slurm Cockpit")
    expect(page.get_by_role("dialog")).to_contain_text("Slurm unavailable")
    click(page, "Close")
    click(page, "Waveforms")
    click(page, "Co-Simulation")
    panel = page.locator(".cosim")
    expect(panel.get_by_label("Analog Netlist")).to_have_value("")
    expect(panel.get_by_label("Digital Top")).to_have_value(chip["top_module"])
    panel.get_by_label("Digital Sources").fill("")
    panel.get_by_label("Analog Netlist").fill("designs/input.sch")
    panel.get_by_label("Port", exact=True).fill("data")
    panel.get_by_label("Analog Node", exact=True).fill("ain")
    for key, n in dict(tran_step_ns=.2, tran_stop_ns=120, vdd_v=1.2, v_il_v=.4, v_ih_v=.8,
                       t_rise_ns=.05, t_fall_ns=.1).items():
        panel.locator(f'[name="{key}"]').fill(str(n))
    run_unsaved(panel, "Run Co-Sim")
    expect(panel).to_contain_text("Missing bridge")
    assert bodies("ams/cosim")[-1] == dict(project=chip, digital_sources=[], analog_netlist="designs/input.sch",
        digital_top=chip["top_module"], corner=None, tran_step_ns=.2, tran_stop_ns=120, vdd_v=1.2, v_il_v=.4,
        v_ih_v=.8, t_rise_ns=.05, t_fall_ns=.1,
        bridges=[dict(name="data", analog_node="ain", direction="analog_to_digital", bit_width=1)])
    for project_id in ["foreign", chip["id"]]:
        sockets[-1].send(json.dumps(dict(event="log_batch", run_id="cosim-" + project_id,
            lines=[dict(text=project_id, node_id="cosim", timestamp=stamp, seq=0, severity="info")])))
        sockets[-1].send(json.dumps(dict(event="auto_tune_updated", run=dict(project_id=project_id,
            tune_id=project_id, backend_id="orfs", pdk="sky130hd", objective="min_area", started_at=stamp,
            max_trials=12, completed_trials=4, trials=[], converged=False, cancelled=False, completed=False, knobs=[]))))
    expect(panel.get_by_role("log")).to_have_text(chip["id"])
    click(page, "Sweep")
    click(page, "Auto-Tune")
    expect(page.locator(".tuner progress")).to_have_attribute("value", "4")
    expect(page.locator(".tuner select[aria-label='Auto-Tune history'] option")).to_have_count(1)
    assert not page.evaluate("performance.getEntriesByType('resource').some(r => r.name.includes('mockClient'))")
    print("Mixed-signal HTTP requests, unavailable cluster and scoped WebSocket events passed without mock assets")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (cluster, tune, padring, cosim):
            page = browser.new_page(viewport={"width": 1440, "height": 900})
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            page.goto(f"http://127.0.0.1:{server.server_port}/?mode=mock")
            case(page)
            assert not errors, errors
            page.close()
        page = browser.new_page()
        page.set_default_timeout(6000)
        mixed_http(page, f"http://127.0.0.1:{server.server_port}/")
        browser.close()
        server.shutdown()
    print("0px horizontal overflow in desktop, split and detached views")
