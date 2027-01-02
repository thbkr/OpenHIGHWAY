"""Run against the production bundle with python -B tests/v090tools_browser.py."""
from playwright.sync_api import expect
from v033_browser import bodies, calls, frame_probe, project, responses, runs, sources, stamp
from v035_browser import click, fit
from v085_browser import Disk, load, main
from v085ams_browser import Lab, chip
from v086reliability_browser import waveform


def native_tools():
    responses["/api/viewers/status"] = [dict(viewer=tool, available=True, hint="Launch locally")
                                        for tool in ("vs_code", "k_layout", "magic", "xschem")]
    responses["/api/viewer/open"] = dict(launched=True, command="tool")


def change(server, *paths):
    server.send(event="workspace_files_changed", paths=list(paths), timestamp=stamp)


def editor(page, url):
    server = Disk(page, project, [dict(runs[-1], sources_fingerprint="before")])
    path = sources[0]
    server.files[path] = "first\nsecond\nthird"
    native_tools()
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="before")
    responses["/api/diagnostics/analyze"] = dict(diagnostics=[dict(id="line", rule_id="rtl", severity="error",
        title="Missing port", summary="Add the port", file_path=path, line_number=2, quick_fixes=[])])
    load(page, url)
    page.locator(".dock-head button").filter(has_text="Diagnostics").click()
    click(page.locator(".fix-list"), "Open in VS Code")
    expect(page.locator(".fix-list")).to_contain_text("Launched")
    assert bodies("viewer/open") == [dict(viewer="vs_code", artifact_path=path, line=2)]
    click(page, "Sources")
    cm = page.locator(".cm-content")
    expect(cm).to_contain_text("third")
    cm.click()
    page.keyboard.press("Control+End")
    click(page.locator(".editor"), "Open in VS Code")
    expect(page.locator(".editor")).to_contain_text("Launched")
    assert bodies("viewer/open")[-1] == dict(viewer="vs_code", artifact_path=path, line=3)
    badge = page.locator(".navigator .progress")
    expect(badge).not_to_contain_text("Outdated")
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="edited")
    server.files[path] = "fresh from disk"
    change(server, "other.sv", path)
    expect(cm).to_have_text("fresh from disk")
    expect(badge).to_contain_text("Outdated")
    # A previous save can finish reading after a newer one. Type while the reads are pending.
    held = []
    page.context.route("**/api/files/read?**", lambda route: held.append(route))
    with page.expect_request("**/api/files/read?**"):
        change(server, path)
    cm.click()
    page.keyboard.press("Control+End")
    page.keyboard.type(" draft")
    page.context.unroute("**/api/files/read?**")
    assert held
    server.files[path] = "later version"
    change(server, path)
    notice = page.locator(".editor .notice")
    expect(notice).to_contain_text("Changed on disk · Reload")
    for route in held:
        route.fulfill(json=dict(path=path, content="superseded"))
    expect(cm).to_have_text("fresh from disk draft")
    click(notice, "Keep mine")
    expect(cm).to_have_text("fresh from disk draft")
    server.files[path] = "latest version"
    change(server, path)
    click(notice, "Reload")
    expect(cm).to_have_text("latest version")
    assert not bodies("files/write")
    fit(page, 900)
    print("VS Code editor and diagnostic lines, live Outdated, clean and dirty reload passed")


def layout(page, url):
    server = Disk(page)
    native_tools()
    page.add_init_script(frame_probe)
    load(page, url)
    click(page, "Layout")
    page.get_by_label("Stage checkpoint").select_option("3_place.def")
    canvas = page.get_by_label("Binary RGBA8 layout").locator("visible=true")
    page.wait_for_function("draws > 0")
    click(page, "Edit in KLayout")
    expect(page.locator(".layout-tab")).to_contain_text("Launched")
    assert bodies("viewer/open") == [dict(viewer="k_layout", artifact_path="3_place.def", pdk=project["pdk"])]
    canvas.hover()
    page.mouse.wheel(0, -300)
    page.wait_for_timeout(500)
    box = canvas.bounding_box()
    page.mouse.down()
    page.mouse.move(box["x"] + 80, box["y"] + 100, steps=5)
    page.mouse.up()
    page.wait_for_timeout(500)
    before = page.evaluate("framesSent.at(-1)")
    page.evaluate("framesSent = []")
    count = len(bodies("viz/document"))
    change(server, "other.def")
    page.wait_for_timeout(300)
    assert len(bodies("viz/document")) == count and page.evaluate("framesSent.length") == 0
    change(server, "3_place.def", "3_place.def")
    page.wait_for_function("framesSent.length > 0")
    page.wait_for_timeout(300)
    assert page.evaluate("framesSent") == [before]
    assert len(bodies("viz/document")) == count + 1
    click(page, "Sources")
    page.wait_for_timeout(250)
    page.evaluate("framesSent = []")
    change(server, "3_place.def")
    change(server, "3_place.def")
    page.wait_for_timeout(250)
    assert page.evaluate("framesSent.length") == 0
    click(page, "Layout")
    page.wait_for_function("framesSent.length > 0")
    assert page.evaluate("framesSent") == [before]
    for path in ("dac.gds", "dac.mag"):
        entry = page.get_by_label("Workspace artifact path")
        entry.fill(path)
        entry.press("Enter")
        page.wait_for_function("id => framesSent.at(-1).document_id === id", arg=path)
        count = len(bodies("viz/document"))
        with page.expect_request("**/api/viz/document?*"):
            change(server, path)
        page.wait_for_timeout(150)
        assert len(bodies("viz/document")) == count + 1
    fit(page, 900)
    print("PDK-aware KLayout, GDS/DEF/Magic reload, unchanged viewport and zero unrelated frames passed")


def thumbnail(page, url):
    path = "results/final.gds"
    server = Disk(page, project, [dict(runs[-1], metrics=dict(runs[-1]["metrics"], extra=dict(layout_document=path)))])
    page.add_init_script(frame_probe)
    load(page, url)
    expect(page.locator(".thumbnail canvas")).to_be_visible()
    page.wait_for_function("framesSent.length > 0")
    page.wait_for_timeout(300)
    [first] = page.evaluate("framesSent")
    assert first["document_id"] == path

    def settled():
        page.wait_for_timeout(300)
        sent = page.evaluate("framesSent.splice(0)"), len(bodies("viz/document"))
        calls[:] = [call for call in calls if call[0] != "/api/viz/document"]
        return sent

    settled()
    for tab in ("Sources", "PPA & Timing", "Flow Config", "PPA & Timing"):
        click(page, tab)
        assert settled() == ([], 0), "a tab switch rendered the thumbnail again"
    change(server, "results/other.gds")
    assert settled() == ([], 0)
    change(server, path)
    frames, described = settled()
    assert described == 1 and frames and all(frame == first for frame in frames), (frames, described)
    click(page, "Sources")
    change(server, path)
    change(server, path)
    assert settled() == ([], 0)
    click(page, "PPA & Timing")
    assert settled() == (frames, 1), "a hidden change must reload the thumbnail once"
    click(page, "Sources")
    click(page, "PPA & Timing")
    assert settled() == ([], 0)
    print("Dashboard thumbnail: 0 frames per tab switch, one reload per visible or hidden change passed")


def schematic(page, url):
    path = "amp.sch"
    server = Lab(page, chip(source_files=[path], analog_setup=dict(layout_path="amp.mag", top_cell="amp")))
    server.files[path] = "xschem 1"
    native_tools()
    responses["/api/viewers/status"][0].update(available=False, hint="Install VS Code")
    response = dict(schematic_path=path, duration_ms=10, cache_hit=True, warnings=[],
        svg='<svg xmlns="http://www.w3.org/2000/svg" viewBox="-40 10 160 100"><rect width="10" height="10"/></svg>',
        probes=[dict(kind="device", name="Q1", bbox=[0, 40, 30, 20]), dict(kind="net", name="s", bbox=[60, 60, 20, 10])])
    responses["/api/analog/schematic-preview"] = response
    responses["/api/waveforms/mychip"] = [dict(path="tran.raw", format="spice_raw", label="Transient")]
    waveform("tran.raw", [("v(out)", "voltage"), ("v(s)", "voltage")])
    load(page, url)
    click(page, "Edit in Magic")
    expect(page.locator(".signoff")).to_contain_text("Launched")
    assert bodies("viewer/open")[-1] == dict(viewer="magic", pdk="sky130A", cell_name="amp", artifact_path="amp.mag")
    click(page, "Sources")
    code = page.get_by_role("button", name="Open in VS Code")
    expect(code).to_be_disabled()
    expect(code).to_have_attribute("title", "Install VS Code")
    click(page, "Schematic")
    click(page, "Edit in Xschem")
    expect(page.locator(".editor")).to_contain_text("Launched")
    assert bodies("viewer/open")[-1] == dict(viewer="xschem", pdk="sky130A", artifact_path=path)
    probe = page.get_by_role("button", name="Inspect device Q1")
    probe.click()
    expect(page.locator(".probe-card")).to_contain_text("Run OP analysis to inspect device bias")
    click(page, "Close probe")
    server.files[path] = "xschem 2 lab=s"
    response.update(cache_hit=False, duration_ms=23)
    with page.expect_request("**/api/analog/schematic-preview"):
        change(server, path)
    expect(page.locator(".editor")).to_contain_text("Rendered · 23 ms")
    assert [r["force_refresh"] for r in bodies("analog/schematic-preview")] == [False, True]
    expect(page.locator(".probe-map")).to_have_attribute("viewBox", "-40 10 160 100")
    probe.hover()
    page.mouse.wheel(0, -150)
    page.wait_for_timeout(150)
    assert page.locator(".probe-map").evaluate("e => e.style.transform === e.previousElementSibling.style.transform")
    fit(page, 900)
    click(page, "Fit")
    click(page, "Inspect net s")
    click(page, "Plot v(s) in Waveforms")
    expect(page.get_by_label("Waveform", exact=True)).to_have_value("tran.raw")
    expect(page.locator('.signal-list label[title="top.v(s)"] input')).to_be_checked()
    fit(page, 900)
    click(page, "Flow Config")
    options = page.locator('.ade-setup datalist[id$="-nodes"] option')
    expect(options).to_have_count(1)
    expect(options).to_have_attribute("value", "s")
    server.files[path] = "xschem 3 lab=sense"
    change(server, path)
    expect(options).to_have_attribute("value", "sense")
    assert len(bodies("analog/schematic-preview")) == 2
    click(page, "Sources")
    expect(page.locator(".probe-map")).to_be_visible()
    assert bodies("analog/schematic-preview")[-1]["force_refresh"]
    print("Availability hints, Magic, Xschem, forced SVG refresh, missing OP and waveform discovery passed")


def mock(page, url):
    page.goto(url.replace("mode=http", "mode=mock"))
    page.get_by_label("Project", exact=True).select_option("demo-opamp_top")
    click(page, "Sources")
    page.locator(".file-tree").get_by_text("demo.sch", exact=True).click()
    click(page, "Schematic")
    click(page, "Inspect device X1")
    card = page.locator(".probe-card")
    for text in ("M1", "360 µS", "Id", "Vgs", "Vds", "Vth", "Region", "saturation"):
        expect(card).to_contain_text(text)
    fit(page, 900)
    click(page, "Close probe")
    click(page, "Inspect net out")
    click(page, "Plot v(out) in Waveforms")
    signal = page.locator('.signal-list label[title$=".v(out)"] input')
    expect(signal).to_be_checked()
    signal.uncheck()
    click(page, "Sources")
    click(page, "Inspect net out")
    click(page, "Plot v(out) in Waveforms")
    expect(signal).to_be_checked()
    print("Mock device OP metrics and repeated net selection passed")


if __name__ == "__main__":
    main([editor, layout, thumbnail, schematic, mock])
