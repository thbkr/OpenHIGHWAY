"""Run against the production bundle with python -B tests/v034_browser.py."""
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import which
from threading import Thread
from urllib.parse import urlsplit, parse_qs

from playwright.sync_api import sync_playwright, expect
from v033_browser import bench, bodies, calls, check_width, helper, project, responses, serve, sources, tb


def verification(page, url):
    def signal(scope, name, kind="wire"):
        return dict(id=scope + "." + name, scope=scope, name=name, bit_width=8 if name.startswith("data") else 1,
                    domain="digital", kind=kind)

    signals = [dict(signal("types_pkg", "constant"), domain="analog"), dict(signal("tb.dut", "BITS", "other"), domain="analog"),
               signal("tb", "rst_n"), signal("tb", "clk"), signal("tb.dut", "valid")]
    signals += [signal("tb.dut", f"data{i}") for i in range(50)]
    signals += [dict(signal("tb.dut", name, "other"), domain=domain, bit_width=8)
                for name, domain in [("dig_bridge", "analog"), ("gpio_bridge", "digital")]]
    info = dict(document_id="outputs/test.fst", format="fst", signals=signals, x_bounds=[0, 1000],
                x_unit="ns", x_axis_label="Time", x_is_log=False)
    sim = dict(succeeded=True, waveform_path=info["document_id"], duration_ms=320,
               simulator_used="verilator", sim_mode_used="post_synth", cache_hit=False, stdout="OK", stderr="")
    legacy = dict(bench, path="legacy/tb_old.sv", recommended_helpers=[], recommended_sources=[sources[1]],
                  is_legacy=True, detected_plusargs=[])
    lint = dict(tool_used="Verilator", duration_ms=400, error_count=0, warning_count=1, passed=True,
                issues=[dict(code="WIDTH", severity="warning", file_path=sources[2], line=105, column=2, message="Bad width")])
    lvs = dict(supported=True, passed=False, error_count=2, mismatches=[dict(kind="pin", summary="pin mismatch")],
               report_path="outputs/lvs/soc_lvs.rpt", duration_ms=20, detail="Mismatched pins")
    responses.update({"/api/waveform/info": info, "/api/sim/rtl": sim, "/api/rtl/lint": lint,
                      "/api/signoff/lvs": lvs, "/api/sim/inspect": dict(testbenches=[legacy, bench])})
    responses["/api/project/mychip/checkpoints"].append(dict(node_id="finish", label="Final", gds_path="outputs/6_final.gds"))
    sockets, held = [], []
    hold = False

    def route_api(route):
        parsed = urlsplit(route.request.url)
        path = parsed.path
        if path == "/api/files/read":
            source = parse_qs(parsed.query)["path"][0]
            content = "\n".join(f"// line {i}" for i in range(1, 121)) if not source.endswith(".rpt") else "Full LVS report"
            return route.fulfill(json=dict(path=source, content=content))
        if path == "/api/sim/rtl" and hold:
            held.append(route)
            return
        if path == "/api/sim/cancel/mychip":
            held.pop().fulfill(json=dict(sim, succeeded=False, waveform_path=None, error="Cancelled"))
            return route.fulfill(json=dict(cancelled=True))
        if path in ("/api/waveform/query", "/api/waves/edge"):
            req = route.request.post_data_json
            calls.append((path, req))
            if path.endswith("/edge"):
                return route.fulfill(json=dict(found=True, x=975 if req["direction"] == "next" else 120))
            series = [dict(domain="digital", signal_id=name, bit_width=8 if ".data" in name else 1,
                           initial_value="11111110" if ".data" in name else "0", transitions=[]) for name in req["signal_ids"]]
            return route.fulfill(json=dict(document_id=info["document_id"], series=series, x_range=req["x_range"]))
        return serve(route)

    page.route("**/api/**", route_api)
    page.route_web_socket("**/api/events", lambda ws: sockets.append(ws))
    page.goto(url)
    page.locator(".recents button").click()
    click = lambda text: page.get_by_role("button", name=text, exact=True).click()
    click("Run LVS")
    expect(page.locator(".checks .red")).to_have_text("LVS 2")
    expect(page.locator(".lvs-results")).to_contain_text("pin mismatch")
    check_width(page)
    click("Open lvs.rpt")
    expect(page.locator(".cm-content")).to_contain_text("Full LVS report")
    click("PPA & Timing")
    lvs.update(supported=False, detail="Missing PDK files")
    click("Run LVS")
    expect(page.locator(".checks .muted")).to_have_text("LVS N/A")
    lvs.update(supported=True, passed=True, error_count=0, mismatches=[], detail="OK")
    click("Run LVS")
    expect(page.locator(".checks .green")).to_have_text("LVS 0")
    assert bodies("signoff/lvs")[-1] == dict(project=project)

    page.locator(".navigator").get_by_text("Lint RTL").click()
    expect(page.locator(".lint-results .green")).to_have_text("Pass · 0 errors · 1 warnings · 0.4s")
    page.locator(".lint-results button").click()
    expect(page.locator(".cm-activeLine")).to_have_text("// line 105")
    expect(page.locator(".editor .strip")).to_contain_text(sources[2])
    lint.update(passed=False, error_count=1)
    page.locator(".source-tools").get_by_text("Lint RTL").click()
    expect(page.locator(".lint-results summary .red")).to_contain_text("Fail")
    assert bodies("rtl/lint")[-1] == dict(project=project)
    check_width(page)

    click("Waveforms")
    bar = page.locator(".sim-runner")
    modal = page.get_by_role("dialog")
    expect(bar.get_by_label("Active testbench")).to_have_value(tb)
    click("Configure")
    assert modal.locator(".sim-inputs").bounding_box()["x"] < modal.locator("section").bounding_box()["x"]
    checklist = modal.locator(".sim-extras")
    modal.locator(".legacy button").click()
    expect(checklist.get_by_label(helper)).not_to_be_checked()
    modal.get_by_text(tb, exact=True).click()
    for file in [helper, *bench["recommended_sources"]]:
        expect(checklist.get_by_label(file)).to_be_checked()
    click("+TRACE")
    modal.get_by_label("SimMode").select_option("post_synth")
    modal.get_by_label("Build profile").select_option("fast_run")
    modal.get_by_label("Clean Build").check()
    check_width(page)
    click("Run simulation")
    expect(bar).to_contain_text("Post-Synth · verilator · 320 ms")
    req = bodies("sim/rtl")[-1]
    assert req["clean_build"] and req["sim_mode"] == "post_synth" and req["build_profile"] == "fast_run"
    # The profile is saved while the simulation runs, and the stub can answer the simulation first.
    for _ in range(50):
        if bodies("project/save"):
            break
        page.wait_for_timeout(20)
    saved = bodies("project/save")[-1]["project"]
    assert saved["sim_profiles"] == req["project"]["sim_profiles"]
    assert saved["sim_profiles"][0]["extra_sources"] == [helper]
    bar.get_by_label("Active testbench").select_option(legacy["path"])
    bar.get_by_label("Active testbench").select_option(tb)
    expect(bar.get_by_label("Plusargs")).to_have_value("+TRACE")
    expect(bar.get_by_label("SimMode")).to_have_value("post_synth")

    names = page.locator(".trace-row .signal-name")
    expect(names.first).to_have_text("tb.clk")
    expect(names.nth(1)).to_have_text("tb.rst_n")
    expect(page.get_by_label("Hide parameters/constants")).to_be_checked()
    expect(page.locator(".scope-list")).not_to_contain_text("types_pkg")
    expect(page.locator(".signal-list")).not_to_contain_text("BITS")
    page.get_by_label("Hide parameters/constants").uncheck()
    expect(page.locator(".scope-list")).to_contain_text("types_pkg")
    expect(page.locator(".signal-list")).to_contain_text("BITS")
    page.get_by_label("Hide parameters/constants").check()
    page.get_by_label("Find signals").fill("bridge")
    expect(page.locator(".signal-list")).to_contain_text("dig_bridge")
    expect(page.locator(".signal-list")).to_contain_text("gpio_bridge")
    page.get_by_label("Find signals").fill("data")
    click("Add All")
    scroll = page.locator(".wave-scroll")
    scroll.evaluate("el => el.scrollTop = el.scrollHeight")
    expect(names.last).to_have_text("tb.dut.data49")
    expect(names.last).to_be_in_viewport()
    scroll.evaluate("el => el.scrollTop = 0")
    click("Move down tb.clk")
    expect(names.first).to_have_text("tb.rst_n")
    click("Remove tb.dut.valid")
    page.get_by_label("Radix tb.dut.data0", exact=True).select_option("Signed")
    expect(page.locator(".trace-row").nth(2).locator("code").first).to_have_text("-2")
    check_width(page)
    names.nth(1).click()
    click("Zoom A–B")
    click("Next Edge →")
    expect(page.locator(".wave-controls")).to_contain_text("A 975 ns")
    assert bodies("waves/edge")[-1] == dict(signal_id="tb.clk", document_id=info["document_id"], from_x=250, direction="next")
    page.keyboard.press("[")
    expect(page.locator(".wave-controls")).to_contain_text("A 120 ns")
    page.keyboard.press("]")
    expect(page.locator(".wave-controls")).to_contain_text("A 975 ns")
    sim.update(cache_hit=True)
    signals[:] = [s for s in signals if s["id"] != "tb.dut.data1"]
    with page.expect_response("**/api/waveform/info*"):
        bar.get_by_text("Run", exact=True).click()
    expect(bar).to_contain_text("Cached build")
    expect(names.nth(3)).to_have_text("tb.dut.data2")
    expect(names.first).to_have_text("tb.rst_n")
    expect(page.locator(".wave-controls")).to_contain_text("A 975 ns")
    expect(page.get_by_label("Radix tb.dut.data0", exact=True)).to_have_value("Signed")
    expect(page.locator(".trace-row").nth(2).locator("code").first).to_have_text("-2")
    assert bodies("waveform/query")[-1]["x_range"] == [325, 1000]

    hold = True
    click("Re-run")
    expect(bar.get_by_text("Cancel")).to_be_visible()
    sockets[-1].send(json.dumps(dict(event="log_batch", run_id="sim-mychip", lines=[dict(text="Compiling", node_id="sim")])))
    expect(bar).to_contain_text("Compiling")
    sockets[-1].send(json.dumps(dict(event="log_batch", run_id="sim-mychip",
        lines=[dict(text="the simulation was cancelled", node_id="sim", severity="error")])))
    bar.get_by_text("Cancel", exact=True).click()
    expect(bar.get_by_role("status")).to_have_text("Cancelled")
    expect(modal).to_have_count(0)
    expect(page.get_by_text("Cancelled", exact=True)).to_have_count(1)
    click("Configure")
    expect(modal.locator(".sim-console")).not_to_contain_text("cancelled")
    hold = False
    sim.update(succeeded=False, stderr="%Error: /work/sources/frontend_core.sv:44:2: syntax error")
    with page.expect_response("**/api/waveform/info*"):
        click("Run simulation")
    expect(modal).to_have_count(0)
    expect(bar).to_contain_text("Failed · 320 ms")
    # The error console and editor links remain available after the waveform opens.
    click("Configure")
    modal.locator(".sim-console button").click()
    expect(page.locator(".cm-activeLine")).to_have_text("// line 44")
    print("Verification UI passed: lint and LVS, profile restore, scope filters, scroll, re-run camera, edges, streaming, cancellation and editor jumps")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=Path(__file__).resolve().parents[1] / "dist")
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        page = browser.new_page()
        page.set_default_timeout(5000)
        errors = []
        page.on("pageerror", lambda error: errors.append(str(error)))
        verification(page, f"http://127.0.0.1:{server.server_port}")
        assert not errors, errors
        browser.close()
        server.shutdown()
