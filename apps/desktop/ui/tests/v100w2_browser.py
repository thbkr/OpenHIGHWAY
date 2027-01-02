"""Wave 2 desktop UI checks. Run after npm run build with python -B tests/v100w2_browser.py."""
import json

from playwright.sync_api import expect
from v033_browser import bodies, check_canvas, frame_probe, project, responses, runs, stamp
from v035_browser import click, fit
from v084_browser import dialog, show, started
from v085_browser import Disk, load, main, start
from v085ams_browser import Lab, chip, corner
from v090_browser import floorplan


def widths(page):
    for width in (900, 1280, 1600):
        fit(page, width)
        assert page.evaluate("document.documentElement.scrollWidth - innerWidth") == 0


def waveform(page, url):
    Disk(page)
    path = "outputs/selected.fst"
    signals = [dict(id="tb.clk", scope="tb", name="clk", bit_width=1, domain="digital", kind="wire"),
               dict(id="tb.out", scope="tb", name="out", bit_width=1, domain="analog", kind="voltage", unit="V")]
    responses["/api/waveform/info"] = dict(document_id="opaque", format="fst", signals=signals, x_bounds=[0, 100],
                                            x_unit="ns", x_axis_label="Time", x_is_log=False)
    responses["/api/viewer/open"] = dict(launched=True, command="surfer")
    queries, pending = [], []

    def answer(route, values):
        series = [dict(domain="digital", signal_id="tb.clk", bit_width=1, initial_value="0",
                       transitions=[dict(x=10, is_multi=True, value="1")]),
                  dict(domain="analog", signal_id="tb.out", unit="V", y_bounds=[0, 1],
                       buckets=[dict(x=0, first=0, last=1, min=0, max=1)])]
        route.fulfill(json=dict(document_id="opaque", series=series, x_range=[0, 100], cursor_values=values))

    def query(route):
        body = route.request.post_data_json
        queries.append(body)
        if body["max_buckets"] == 64:
            pending.append(route)
        else:
            answer(route, {"tb.clk": ["0"], "tb.out": ["0.25"]})

    def wait_for_lookup(count):
        for _ in range(100):
            if len(pending) >= count:
                break
            page.wait_for_timeout(25)
        assert len(pending) == count, queries

    page.route("**/api/waveform/query", query)
    load(page, url)
    click(page, "Waveforms")
    page.get_by_label("Waveform path").fill(path)
    click(page.locator(".waveforms"), "Open")
    codes = page.locator(".trace-row code")
    expect(codes).to_have_text(["0", "≋", "0.25V", "0V"])
    assert queries[0]["cursor_x"] == [25]
    canvas = page.get_by_label("Waveform traces")
    canvas.click(position=dict(x=canvas.bounding_box()["width"] * .4, y=45))
    expect(codes.first).to_have_text("≋")
    wait_for_lookup(1)
    assert len(queries[-1]["cursor_x"]) == 1
    canvas.click(position=dict(x=canvas.bounding_box()["width"] * .55, y=45))
    wait_for_lookup(2)
    answer(pending.pop(), {"tb.clk": ["1"], "tb.out": ["0.55123456"]})
    expect(codes).to_have_text(["1", "≋", "0.55123V", "0V"])
    answer(pending.pop(), {"tb.clk": ["0"], "tb.out": ["0.4"]})
    page.wait_for_timeout(80)
    expect(codes.first).to_have_text("1")
    click(page, "B 75 ns")
    wait_for_lookup(1)
    assert queries[-1]["cursor_x"][1] == 75
    answer(pending.pop(), {"tb.clk": ["1", "0"], "tb.out": ["0.55123456", "0.75"]})
    expect(codes).to_have_text(["1", "0", "0.55123V", "0.75V"])
    with page.expect_response("**/api/viewer/open"):
        click(page, "Open in Surfer")
    assert bodies("viewer/open")[-1] == dict(viewer="surfer", artifact_path=path)
    widths(page)
    print("Exact digital and analog cursors reject stale replies and Surfer opens the selected path", flush=True)


def viewers(page, url):
    path = "runs/r2/6_final.gds"
    Disk(page, history=[runs[0], dict(runs[-1], layout_snapshot_path=path)])
    responses["/api/viewers/status"] = [dict(viewer=v, available=True) for v in ("open_road_gui", "surfer")]
    responses["/api/viewer/open"] = dict(launched=True, command="viewer")
    responses["/api/project/mychip/checkpoints"].append(dict(node_id="finish", label="Finish", odb_path="work/6_final.odb"))
    responses["/api/waveforms/mychip"] = [
        dict(path=p, format=p.split(".")[-1], label=p, size_bytes=20, modified_at="2026-01-0" + str(i + 1) + "T00:00:00Z")
        for i, p in enumerate(("a.vcd", "b.fst", "tran.raw"))]
    page.add_init_script(frame_probe)
    load(page, url)
    click(page, "Layout")
    page.get_by_label("Stage checkpoint").select_option("3_place.def")
    page.wait_for_function("framesSent.at(-1)?.document_id === '3_place.def'")
    page.evaluate("window.framesSent = []; window.draws = 0")
    click(page, "Run result")
    check_canvas(page)
    assert page.evaluate("framesSent.at(-1).document_id") == path
    page.evaluate("window.framesSent = []")
    for name, viewer, file in [("OpenROAD GUI", "open_road_gui", "work/6_final.odb"), ("Surfer", "surfer", "b.fst")]:
        with page.expect_response("**/api/viewer/open"):
            click(page, name)
        assert bodies("viewer/open")[-1] == dict(viewer=viewer, artifact_path=file)
    responses["/api/waveforms/mychip"] = [dict(path="tran.raw", format="spice_raw")]
    click(page, "Surfer")
    expect(page.locator(".layout-tab [role=alert]")).to_contain_text("Run a simulation first")
    assert len(bodies("viewer/open")) == 2
    page.wait_for_timeout(200)
    assert page.evaluate("framesSent.length") == 0
    widths(page)
    print("OpenROAD and Surfer resolve run artifacts with zero extra frames and working reprojection", flush=True)


def binaries(page, url):
    Disk(page)
    responses["/api/files/tree"] += [dict(path="outputs", name="outputs", is_dir=True)] + [
        dict(path="outputs/" + name, name=name, is_dir=False) for name in ("chip.odb", "plot.png", "chip.oas", "chip.gds")]
    responses["/api/files/reveal"] = dict(revealed=True)
    page.add_init_script(frame_probe)
    load(page, url)
    click(page, "Sources")
    for name in ("chip.odb", "plot.png", "chip.oas", "chip.gds"):
        path = "outputs/" + name
        show(page, path)
        expect(page.locator(".file-tree [aria-pressed=true]")).to_have_attribute("title", path)
        expect(page.locator(".editor")).to_contain_text("Binary file")
        expect(page.get_by_role("button", name="Open in Layout", exact=True)).to_have_count(int(name != "plot.png"))
        page.locator(".tree-tools [title=Delete]").click()
        box = dialog(page, "Delete")
        expect(box).to_contain_text(path)
        expect(box).not_to_contain_text("all its contents")
        page.keyboard.press("Escape")
    with page.expect_response("**/api/files/reveal"):
        click(page.locator(".editor"), "Reveal")
    assert bodies("files/reveal")[-1]["path"] == "outputs/chip.gds"
    widths(page)
    click(page, "Open in Layout")
    page.wait_for_function("framesSent.length > 0")
    assert page.evaluate("framesSent.at(-1).document_id") == "outputs/chip.gds"
    print("Binary selection, delete target, Reveal and Layout passed at all three widths", flush=True)


def exports(page, url):
    server = start(page, url)
    # Keep the HTTP project fixture but emulate the Tauri save dialog and deferred native write.
    page.evaluate("""() => {
      window.writes = [];
      window.destination = null;
      window.__TAURI_INTERNALS__ = { invoke(cmd, args) {
        if (cmd === "plugin:dialog|save") return Promise.resolve(destination);
        if (cmd === "save_exported_text")
          return new Promise((resolve, reject) => writes.push({args, resolve, reject}));
        throw Error(cmd);
      } };
    }""")

    def export():
        page.locator(".file-button").click()
        click(page, "Export project.json")

    export()
    page.wait_for_timeout(100)
    assert page.evaluate("writes.length") == 0
    notice = page.locator(".save-notice")
    expect(notice).to_have_count(0)
    page.evaluate("window.destination = '/tmp/chip.json'")
    export()
    page.wait_for_function("writes.length === 1")
    expect(notice).to_have_count(0)
    assert json.loads(page.evaluate("writes[0].args.content"))["id"] == "mychip"
    page.evaluate("writes.shift().resolve()")
    expect(notice).to_have_text("Exported project.json to /tmp/chip.json")
    export()
    page.wait_for_function("writes.length === 1")
    page.evaluate("writes.shift().reject('Write denied')")
    expect(page.get_by_text("Write denied", exact=False).first).to_be_visible()
    expect(notice).to_have_count(0)
    click(page, "Run to GDSII")
    started(page, server)
    server.send(event="log_batch", run_id="live", lines=[
        dict(timestamp=stamp, seq=1, severity="info", text="log entry", node_id="synth")])
    expect(page.locator(".logs")).to_contain_text("log entry")
    page.evaluate("window.destination = '/tmp/open highway/log.txt'")
    click(page, "Save log (.txt)")
    page.wait_for_function("writes.length === 1")
    expect(notice).to_have_count(0)
    assert "log entry" in page.evaluate("writes[0].args.content")
    page.evaluate("writes.shift().resolve()")
    expect(notice).to_contain_text("to /tmp/open highway/log.txt")
    print("Native cancellation, deferred project and log writes, saved paths and write failure passed", flush=True)


def sweep(page, url):
    Lab(page, chip())
    points = [dict(index=i, status="succeeded", is_pareto=not i, label=label, overrides={},
                   metrics=dict(extra={}, analog_corners=[corner("tt", 1.8, passed=bool(i), power_mw=i+1, dc_gain_db=90-i)]))
              for i, label in enumerate(("Fails spec", "Passes spec"))]
    responses["/api/sweeps/mychip"] = [dict(sweep_id="analog", backend_id="spice", pdk="sky130A", project_id="mychip",
        name="Gain", started_at=stamp, completed=True, axes=[], points=points)]
    load(page, url)
    click(page, "Sweep")
    expect(page.locator(".sweep-results tbody button")).to_have_text(["#1 · Fails spec", "★ #2 · Passes spec"])
    expect(page.locator(".sweep-results")).to_contain_text("1 optimal")
    widths(page)
    print("Failed analog points receive neither the table star nor chart optimal status", flush=True)


def attachment(page, url):
    server = Disk(page)
    name = project["top_module"]
    stem = "macros/" + name + "/" + name
    ref = dict(name=name, kind="digital", lef_path=stem + ".lef", gds_path=stem + ".gds", lib_path=stem + ".lib")
    responses["/api/project/mychip/checkpoints"].append(dict(node_id="finish", label="Finish", gds_path="final.gds"))
    responses["/api/digital/package-macro"] = dict(macro_name=name, lef_path=ref["lef_path"], gds_path=ref["gds_path"],
        lib_paths=[ref["lib_path"]], blackbox_verilog_path=stem + ".bb.v", macro_reference=ref,
        width_um=60, height_um=30, pin_count=8, duration_ms=10)
    floorplan()
    load(page, url)
    click(page, "Package Digital Macro")
    box = dialog(page, "Package Digital Macro")
    click(box, "Package Digital Macro")
    expect(box.locator(".macro-file")).to_have_count(4)
    page.keyboard.press("Escape")
    page.locator(".file-button").click()
    click(page, "Project Manager")
    host = dict(project, id="mychip-parent", top_module="host")
    path = "host/host.ohw"
    server.files[path] = server.ohw(host)
    page.context.route("**/api/project/open", lambda r: r.fulfill(json=dict(project=host, path=path, runs=[])))
    files = [stem + "." + ext for ext in ("lef", "gds", "lib", "bb.v")]
    responses["/api/files/import"] = dict(imported_paths=["host/" + file for file in files], skipped=[])
    page.locator(".recents button").click()
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "+ Attach " + name)
    badge = page.locator(".fp-card .digital-badge")
    expect(badge).to_have_text("Digital")
    assert bodies("files/import") == [dict(source_paths=files, target_dir="host/macros/" + name)]

    def verify(attached):
        with page.expect_response("**/api/project/save"):
            page.keyboard.press("Control+s")
        expect(page.get_by_label("Unsaved project")).to_have_count(0)
        saved = server.disk(path)
        assert saved["source_files"] == host["source_files"] + (["host/" + stem + ".bb.v"] if attached else [])
        assert len(saved["macros"]) == int(attached)
        if attached:
            for key in ("lef_path", "gds_path", "lib_path"):
                assert saved["macros"][0][key] == "host/" + ref[key]

    verify(True)
    page.keyboard.press("Control+z")
    expect(badge).to_have_count(0)
    verify(False)
    page.keyboard.press("Control+y")
    expect(badge).to_have_count(1)
    verify(True)
    assert len(bodies("files/import")) == 1
    print("Cross-project imports, saved macro references, stub undo and redo passed", flush=True)


if __name__ == "__main__":
    main((waveform, viewers, binaries, exports, sweep, attachment))
