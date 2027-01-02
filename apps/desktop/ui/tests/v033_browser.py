"""Run after npm run build with Python Playwright and Chromium: python tests/v033_browser.py."""
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import which
from threading import Thread
from urllib.parse import urlsplit, parse_qs

from playwright.sync_api import sync_playwright, expect

stamp = "2026-06-01T00:00:00Z"
sources = ["sources/types_pkg.sv", "sources/legacy_stub.v", "sources/frontend_core.sv"]
tb = "sim/tb_frontend_core.sv"
helper = "sim/scoreboard.sv"
project = dict(id="mychip", name="MyChip", backend_id="orfs", domain="digital", pdk="sky130hd",
               top_module="frontend_core", config=dict(custom_sdc_file="user.sdc"), target=dict(kind="local"),
               source_files=sources, sim_files=[tb, helper], macros=[], created_at=stamp, updated_at=stamp)
recent = dict(path="designs/mychip.ohw", name="MyChip", backend_id="orfs", pdk="sky130hd", opened_at=stamp)
runs = [dict(run_id=f"r{i}", label=f"Synthesis {i}", project_id="mychip", backend_id="orfs", pdk="sky130hd",
             started_at=stamp, succeeded=True, metrics=dict(extra={}, analog_corners=[], digital=dict(
                 synth_area_um2=523.75, instance_count=300+i, sequential_count=12))) for i in [1, 2]]
bench = dict(path=tb, top_module="tb_soc", target_dut="frontend_core", is_legacy=False, has_dumpfile=True,
             recommended_sources=[sources[0], sources[2]], recommended_helpers=[helper], detected_plusargs=["TRACE"])
folders = ["sources", "sim", "constraints", "outputs", "logs"]
files = sources + [tb, helper, "constraints/board.xdc"]
stages = ["1_synth", "2_floorplan", "3_place"]
responses = {
    "/api/viewers/status": [],
    "/api/project/mychip/report": dict(backend_id="orfs", critical_paths=[], hierarchy_area=[], sta_corners=[]),
    "/api/project/fingerprint": dict(sources_fingerprint="current"),
    "/api/hw": dict(device_class="cpu_fallback"),
    "/api/backends": [dict(id="orfs", supported_domains=["digital"], supported_pdks=["sky130hd"]),
                      dict(id="spice", supported_domains=["analog"], supported_pdks=["sky130A"])],
    "/api/project/recent": [recent],
    "/api/project/save": dict(path=recent["path"], updated_at=stamp),
    "/api/project/create": dict(path="designs/mychip.ohw", project=project, runs=[]),
    "/api/project/open": dict(path=recent["path"], project=project, runs=runs),
    "/api/doctor": dict(ready=True, target_kind="local", checks=[]),
    "/api/schema/orfs": dict(backend_id="orfs", sections=[]),
    "/api/config/preview": dict(files={}),
    "/api/flow/plan": dict(id="mychip", backend_id="orfs", nodes=[
        dict(id=s[2:], group="Design", label=s, status="pending", produced_artifacts=[]) for s in stages]),
    "/api/sweeps/mychip": [],
    "/api/autotune": [],
    "/api/rtl/regression": [],
    "/api/diagnostics/analyze": dict(diagnostics=[]),
    "/api/project/mychip/checkpoints": [dict(node_id=s[2:], label=s, odb_path=s + ".odb",
                                          def_path="3_place.def" if s == "3_place" else None) for s in stages],
    "/api/project/mychip/netlist": dict(project_id="mychip", total_instances=302, sequential_count=12,
        combinational_count=290, cell_area_um2=523.75, top_module="frontend_core",
        cell_types=[dict(cell_name="sky130_fd_sc_hd__dfxtp_1", category="sequential", count=12)],
        modules=[dict(module_name="u_core", instance_count=302)], ports=[dict(name="data", direction="input", width=8)]),
    "/api/viz/overlays/mychip": dict(project_id="mychip", markers=[], heatmaps=[]),
    "/api/viz/extract-odb": dict(def_path="cache/2_floorplan.def"),
    "/api/files/tree": [dict(name=p.split("/")[-1], path=p, is_dir=p in folders) for p in folders + files],
    "/api/files/read": dict(path=sources[0], content="package types_pkg; endpackage"),
    "/api/waveforms/mychip": [],
    "/api/sim/inspect": dict(testbenches=[dict(bench, path="legacy/tb_old.sv", is_legacy=True, detected_plusargs=[]), bench]),
    "/api/sim/rtl": dict(succeeded=True, waveform_path=None),
}
calls = []


def serve(route):
    url = urlsplit(route.request.url)
    path = url.path
    calls.append((path, route.request.post_data_json if route.request.post_data else None))
    if path.endswith("/logs"):
        return route.fulfill(json=[dict(timestamp=stamp, seq=1, severity="info", text="Restored " + path.split("/")[-2])])
    if path == "/api/viz/document":
        return route.fulfill(json=dict(document_id=parse_qs(url.query)["id"][0], top_cell="mychip", bounds_um=[0, 0, 200, 200],
                                       layers=[], overlay_markers=0))
    if path.startswith(("/api/signoff/lvs/", "/api/analog/pex/", "/api/rtl/cdc-audit/latest", "/api/digital/sdc-audit/latest")):
        return route.fulfill(body=json.dumps(responses.get(path)), content_type="application/json")
    if path.startswith("/api/digital/dynamic-power/") and responses.get(path) is None:
        return route.fulfill(body="null", content_type="application/json")
    if path.startswith(("/api/analog/verify/", "/api/ams/cosim/", "/api/digital/dynamic-power/")):
        return route.fulfill(json=responses.get(path))  # Null without an earlier result.
    if path == "/api/rtl/deep-scan" and path not in responses:
        return route.fulfill(json=dict(report=dict(top_ports=[])))  # A mixed-signal project scans when it opens.
    route.fulfill(json=responses[path])


def bodies(path):
    return [body for url, body in calls if url == "/api/" + path]


def check_width(page):
    for width in (900, 1280, 1600):
        page.set_viewport_size(dict(width=width, height=850))
        overflow = page.evaluate("""() => [...document.querySelectorAll(
            'dialog[open],.manager,.workspace,.panel,.sources aside,.netlist,.layout-tab,.table-wrap,.testbenches,.sim-extras,.folder-preview,.sim-setup,.sim-console,.sim-runner,.wave-controls,.wave-grid,.wave-scroll,.signal-tree,.scope-list,.signal-list,.trace-actions,.lint-results,.lvs-results,.dash-head,.source-tools,.navigator h3'
        )].filter(el => el.clientWidth && el.scrollWidth > el.clientWidth)
          .map(el => [el.className,el.scrollWidth-el.clientWidth])""")
        assert not overflow, (width, overflow)


# Hold the backend frame until after local reprojection, then release the render pump.
frame_probe = """
window.framesSent = [];
window.draws = 0;
const draw = CanvasRenderingContext2D.prototype.drawImage;
CanvasRenderingContext2D.prototype.drawImage = function(...args) {
  if (this.canvas.closest('.viewport')) window.draws++;
  return draw.apply(this, args);
};
const send = window.fetch;
window.fetch = async (url, opts) => {
  if (url !== "/api/viz/frame") return send(url, opts);
  const req = JSON.parse(opts.body);
  window.framesSent.push(req);
  if (window.hold) await new Promise(resolve => window.release = resolve);
  return new Response(new Uint8Array(req.width_px * req.height_px * 4));
};
"""


def check_canvas(page):
    canvas = page.get_by_label("Binary RGBA8 layout").locator("visible=true")
    expect(canvas).to_be_visible()
    page.wait_for_function("draws > 0")
    canvas.click()
    page.keyboard.press("r")
    expect(page.locator(".ruler-overlay")).to_be_visible()
    canvas.click(position=dict(x=60, y=70))
    canvas.click(position=dict(x=160, y=140))
    expect(page.locator(".ruler-readout")).to_contain_text("µm")
    page.keyboard.press("Escape")
    page.wait_for_timeout(180)
    assert page.evaluate("framesSent.length") == 1
    rect = canvas.bounding_box()
    page.mouse.move(rect["x"] + 100, rect["y"] + 100)
    for action in ["zoom", "pan"]:
        page.evaluate("window.hold = true; window.draws = 0; window.framesSent = []")
        if action == "zoom":
            page.mouse.wheel(0, -100)
        else:
            page.mouse.down()
            page.mouse.move(rect["x"] + 180, rect["y"] + 160, steps=5)
            page.mouse.up()
        page.wait_for_function("draws > 0 && framesSent.length === 1")
        page.wait_for_timeout(160)
        page.evaluate("window.hold = false; window.release()")
        page.wait_for_function("framesSent.length === 2")
        page.wait_for_timeout(160)
        frames = page.evaluate("framesSent")
        assert len(frames) == 2 and frames[0]["width_px"] < frames[1]["width_px"] == rect["width"], frames


def exercise(page, url):
    page.set_default_timeout(5000)
    page.route("**/api/**", serve)
    page.route_web_socket("**/api/events", lambda ws: None)
    page.add_init_script(frame_probe)
    page.goto(url)
    click = lambda text: page.get_by_role("button", name=text, exact=True).click()
    expect(page.get_by_text("Project Manager")).to_be_visible()
    expect(page.locator(".recents button")).to_be_visible()
    assert set(path for path, _ in calls) == {"/api/hw", "/api/backends", "/api/project/recent"}
    check_width(page)
    click("Environment Doctor")
    expect(page.get_by_text("Ready")).to_be_visible()
    click("Close")
    click("Create New Project")
    modal = page.get_by_role("dialog")
    modal.get_by_label("Project name").fill("My Chip")
    modal.get_by_label("Project location").fill("designs/" + "long_path" * 16)
    check_width(page)
    modal.get_by_label("Project location").fill("designs")
    modal.get_by_label("Domain").select_option("analog")
    expect(modal.get_by_label("Backend")).to_have_value("spice")
    modal.get_by_label("Domain").select_option("digital")
    modal.locator("textarea").fill("rtl\ntb")
    expect(modal.get_by_label("Copy sources into project")).to_be_checked()
    expect(modal).to_contain_text("designs/my_chip/my_chip.ohw")
    click("Create & Open")
    expect(page.get_by_label("Project", exact=True)).to_have_value("mychip")
    assert bodies("project/create")[0]["destination_dir"] == "designs/my_chip"
    assert bodies("project/create")[0]["import_paths"] == ["rtl", "tb"]
    expect(page.locator(".comparison")).to_contain_text("Completed runs")
    assert "PicoRV32" not in page.locator("body").text_content()
    click("Sources")
    expect(page.locator(".compile-order")).to_contain_text("Design Sources")
    expect(page.locator(".source-group").first).to_contain_text("Simulation Sources")
    expect(page.locator(".source-group").last).to_contain_text("user.sdc")
    expect(page.locator(".source-group").last).to_contain_text("board.xdc")
    for folder in folders:
        expect(page.locator(".file-tree")).to_contain_text(folder + "/")
    check_width(page)
    click("Move down " + sources[0])
    expect(page.locator(".source-path").first).to_contain_text("legacy_stub.v")
    click("Packages First")
    expect(page.locator(".source-path").first).to_contain_text("types_pkg.sv")
    click("+ Add Sim Files")
    check_width(page)
    click("Close")
    click("Waveforms")
    click("Configure")
    expect(modal.locator(".testbenches > div").first).to_contain_text("→ frontend_core")
    expect(modal.locator(".testbenches > div").last).to_contain_text("legacy")
    expect(modal).to_contain_text("$dumpfile")
    click("+TRACE")
    click("Auto-select DUT files")
    expect(modal.get_by_label("Plusargs")).to_have_value("+TRACE")
    expect(modal.locator(".sim-extras")).to_contain_text("Package / header")
    expect(modal.locator(".sim-extras").get_by_label("RTL " + sources[1])).not_to_be_checked()
    check_width(page)
    click("Run simulation")
    expect(modal).to_contain_text("No waveform generated")
    req = bodies("sim/rtl")[-1]
    assert req["source_files_override"] == bench["recommended_sources"] and req["extra_sources"] == [helper]
    assert req["plusargs"] == ["+TRACE"]
    for path in bench["recommended_sources"]:
        modal.locator(".sim-extras").get_by_label(path).uncheck()
    click("Run simulation")
    expect(modal).to_contain_text("No waveform generated")
    assert bodies("sim/rtl")[-1]["source_files_override"] == []
    click("Close")
    page.on("dialog", lambda dialog: dialog.accept())
    page.reload()
    expect(page.locator("footer")).to_contain_text("mychip.ohw")
    expect(page.locator(".logs")).to_contain_text("Restored r2")
    for text in ["Synth Cell Area", "523.75", "Instances", "302", "Sequential (FFs)", "12"]:
        expect(page.locator(".metrics")).to_contain_text(text)
    check_width(page)
    page.locator(".dock-head button").filter(has_text="Warnings").click()
    page.get_by_text("Synthesis 1", exact=True).click()
    expect(page.locator(".archive-id")).to_have_text("r1")
    expect(page.locator(".logs")).to_contain_text("Restored r1")
    page.locator('.stage-files button[title="1_synth.odb"]').click()
    for text in ["Synthesis Netlist Inspector", "dfxtp_1", "u_core", "data"]:
        expect(page.locator(".netlist")).to_contain_text(text)
    expect(page.locator(".netlist")).to_contain_text("3.97%")
    page.get_by_label("Sort cells").select_option("name")
    page.get_by_label("Search cells").fill("missing")
    expect(page.locator(".netlist")).not_to_contain_text("dfxtp_1")
    page.get_by_label("Search cells").fill("")
    check_width(page)
    picker = page.get_by_label("Stage checkpoint")
    picker.select_option("3_place.odb")
    expect(page.locator(".document-id")).to_have_text("3_place.def")
    assert not bodies("viz/extract-odb")
    click("Netlist Inspector")
    expect(page.locator(".netlist")).to_be_visible()
    page.evaluate("window.draws=0; window.framesSent=[]")
    picker.select_option("2_floorplan.odb")
    expect(page.locator(".document-id")).to_have_text("cache/2_floorplan.def")
    assert bodies("viz/extract-odb") == [dict(project=project, odb_path="2_floorplan.odb")]
    check_canvas(page)
    for width in (900, 1024, 1280):
        page.set_viewport_size(dict(width=width, height=850))
        page.wait_for_timeout(250)
        count = page.evaluate("framesSent.length")
        page.keyboard.press("r")
        expect(page.locator(".ruler-overlay")).to_be_visible()
        page.wait_for_timeout(100)
        page.keyboard.press("r")
        expect(page.locator(".ruler-overlay")).to_have_count(0)
        page.wait_for_timeout(100)
        assert page.evaluate("framesSent.length") == count, width
    assert not page.evaluate("performance.getEntriesByType('resource').some(r => r.name.includes('mockClient'))")
    assert not any("demo" in str(body) or "demo" in path for path, body in calls)
    print("HTTP workbench passed, 0px overflow at 900/1280/1600, ruler +0, pan and zoom each LOD + final frame")


def exercise_tauri(page, url):
    # Model the native IPC bridge, including Windows defaults and picker results.
    fixtures = dict(probe_hw=responses["/api/hw"], list_backends=responses["/api/backends"],
                    list_waveforms=[], list_workspace_tree=[], get_dynamic_power=None,
                    list_recent_projects=[], create_project=responses["/api/project/create"],
                    get_config_schema=responses["/api/schema/orfs"], plan_flow=responses["/api/flow/plan"],
                    preview_generated_config=dict(files={}), list_checkpoints=[], list_sweeps=[])
    page.add_init_script("window.fixture = " + json.dumps(fixtures) + """
      Object.defineProperty(navigator, 'platform', {value:'Win32'});
      window.commands = [];
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {unregisterListener() {}};
      window.__TAURI_INTERNALS__ = {
        transformCallback() { return 1; },
        async invoke(cmd, args) {
          commands.push([cmd,args]);
          if (cmd === "plugin:dialog|open") return args.options.multiple ? ["D:/rtl/design.v"] : "D:/projects/mychip";
          return fixture[cmd] ?? null;
        }
      };
    """)
    page.goto(url)
    expect(page.get_by_text("Project Manager")).to_be_visible()
    page.get_by_text("Create New Project").click()
    modal = page.get_by_role("dialog")
    expect(modal.get_by_label("Execution target")).to_have_value("docker")
    modal.get_by_label("Project name").fill("MyChip")
    modal.get_by_label("Project location").fill("D:\\designs\\")
    expect(modal.locator(".folder-preview code")).to_have_text("D:\\designs\\mychip\\mychip.ohw")
    modal.get_by_text("Browse…").click()
    expect(modal).to_contain_text("D:/projects/mychip/mychip.ohw")
    modal.get_by_role("button", name="Add Files", exact=True).click()
    modal.get_by_label("Copy sources into project").uncheck()
    check_width(page)
    modal.get_by_text("Create & Open").click()
    expect(page.get_by_label("Project", exact=True)).to_have_value("mychip")
    req = page.evaluate("commands.find(([name]) => name === 'create_project')[1].req")
    assert req["destination_dir"] == "D:/projects/mychip" and req["import_paths"] == ["D:/rtl/design.v"]
    assert req["target"]["kind"] == "docker" and not req["copy_sources"]
    assert "demo" not in page.evaluate("JSON.stringify(commands)")
    print("Tauri IPC fixture passed, including Windows defaults and native picker arguments")


def exercise_mock(page, url):
    page.goto(url + "?mode=mock")
    expect(page.get_by_label("Project", exact=True)).to_have_value("demo-picorv32")
    expect(page.locator(".comparison tbody tr")).to_have_count(10)
    page.locator(".file-button").click()
    page.get_by_text("Create New Project").click()
    modal = page.get_by_role("dialog")
    modal.get_by_label("Project name").fill("Counter")
    modal.get_by_label("Create project subdirectory").uncheck()
    modal.get_by_label("Destination directory").fill("my_counter")
    expect(modal.locator(".folder-preview code")).to_have_text("my_counter/counter.ohw")
    modal.locator("textarea").fill("apps/desktop/ui/examples/rtl/counter.v")
    modal.get_by_text("Create & Open").click()
    expect(page.locator(".file-button")).to_have_attribute("title", "my_counter/counter.ohw")
    expect(page.locator(".comparison tbody tr")).to_have_count(0)
    expect(page.locator(".thumbnail canvas")).to_have_count(0)
    page.get_by_role("button", name="Sources", exact=True).click()
    expect(page.locator(".compile-order")).to_contain_text("counter.v")
    for folder in folders:
        expect(page.locator(".file-tree")).to_contain_text(folder + "/")
    print("Mock demo and transition to a clean project passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=Path(__file__).resolve().parents[1] / "dist")
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for run in (exercise, exercise_tauri, exercise_mock):
            page = browser.new_page()
            page.set_default_timeout(5000)
            errors = []
            page.on("pageerror", lambda err: errors.append(str(err)))
            run(page, f"http://127.0.0.1:{server.server_port}")
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
