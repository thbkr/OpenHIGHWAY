"""Project isolation, disk conflicts and settings safety against a stubbed HTTP server.

Run after npm run build: python -B tests/v085_browser.py.
"""
import copy
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright
from v033_browser import bodies, calls, project, responses, runs, sources, stamp
from v035_browser import click, fit, popup
from v070_browser import dist
from v084_browser import Server, dialog, show, type_in

path, rtl = "mychip.ohw", sources[2]
sizes = ((1366, 768), (1440, 900))
schema = [dict(id="timing", title="Timing", fields=[
    dict(key="clock_period_ns", label="Clock Period", default_value=10, field_type=dict(type="float", min=0.5, max=1000, step=0.5)),
    dict(key="die_area", label="Die Area", default_value="", field_type=dict(type="string")),
    dict(key="core_area", label="Core Area", default_value="", field_type=dict(type="string"))])]


class Disk(Server):
    """Stores project files as well, with a new save time for every write like the real server."""

    def __init__(self, page, chip=project, history=runs):
        super().__init__(page, copy.deepcopy(chip))
        self.clock = 0
        self.files[path] = self.ohw(chip)
        responses["/api/project/open"] = dict(path=path, project=copy.deepcopy(chip), runs=copy.deepcopy(history))
        responses["/api/schema/orfs"] = dict(backend_id="orfs", sections=copy.deepcopy(schema))

    @staticmethod
    def ohw(value):
        return json.dumps(dict(format_version=1, project=value))

    def disk(self, at=None):
        return json.loads(self.files[at or path])["project"]

    def external(self, **changes):
        """Change the project file behind the app's back."""
        self.clock += 1
        value = dict(self.disk(), updated_at=f"2026-07-01T00:{self.clock:02}:00Z", **changes)
        self.files[path] = self.ohw(value)
        return value

    def api(self, route):
        url = urlsplit(route.request.url).path
        if url in ("/api/project/save", "/api/project/save-as"):
            body = route.request.post_data_json
            self.clock += 1
            saved = dict(body["project"], updated_at=f"2026-06-02T00:{self.clock:02}:00Z")
            # The backend keeps the config in a hash map, so the keys come out in another order.
            saved["config"] = dict(reversed(saved["config"].items()))
            self.files[body["path"]] = self.ohw(saved)
            calls.append((url, body))
            return route.fulfill(json=dict(path=body["path"], updated_at=saved["updated_at"]))
        if url == "/api/project/open":
            return route.fulfill(json=dict(responses[url], path=path, project=self.disk()))
        if "/mychip-" in url:
            # A copy has a new ID, so the server has no runs, sweeps or checkpoints for it.
            return route.fulfill(json=dict(markers=[], heatmaps=[]) if "/overlays/" in url else [])
        super().api(route)


def load(page, url):
    page.goto(url)
    page.locator(".recents button").click()
    expect(page.locator("footer")).to_contain_text("Ready")
    # The app reads the project file once more to learn what is on disk.
    page.wait_for_timeout(150)


def start(page, url, chip=project, history=runs):
    server = Disk(page, chip, history)
    load(page, url)
    return server


def rename(page, name):
    click(page, "Flow Config")
    page.locator("#project-name").fill(name)


def answer(page, accept, action, count=1):
    asked = []

    def reply(d):
        asked.append(d.message)
        d.accept() if accept else d.dismiss()

    page.on("dialog", reply)
    action()
    page.wait_for_timeout(120)
    page.remove_listener("dialog", reply)
    assert len(asked) == count, asked
    return asked[0] if asked else ""


def conflicts(page, url):
    server = start(page, url)
    unsaved, name = page.get_by_label("Unsaved project"), page.locator("#project-name")
    config = dict(custom_sdc_file="user.sdc", clock_period_ns=4)

    # A save in a row, and a rewrite with the same content, is no conflict.
    for text in ("One", "Two"):
        rename(page, text)
        page.keyboard.press("Control+s")
        expect(unsaved).to_have_count(0)
        assert server.disk()["name"] == text
    server.external()
    rename(page, "Three")
    page.keyboard.press("Control+s")
    expect(unsaved).to_have_count(0)
    expect(page.locator("dialog[open]")).to_have_count(0)
    assert server.disk()["name"] == "Three"

    rename(page, "Mine")
    theirs = server.external(name="Git pull", config=config)
    calls.clear()
    page.keyboard.press("Control+s")
    ask = dialog(page, "Project changed on disk")
    expect(ask).to_contain_text(path)
    for width, height in sizes:
        fit(page, width, height)
    click(ask, "Cancel")
    expect(page.locator(".save-notice")).to_contain_text("mychip.ohw was not saved")
    expect(name).to_have_value("Mine")
    expect(unsaved).to_have_count(1)
    assert not bodies("project/save") and server.disk() == theirs

    page.keyboard.press("Control+s")
    click(dialog(page, "Project changed on disk"), "Overwrite disk")
    expect(unsaved).to_have_count(0)
    assert server.disk()["name"] == "Mine" and "clock_period_ns" not in server.disk()["config"]

    rename(page, "Mine again")
    server.external(name="Git pull", config=config)
    calls.clear()
    page.keyboard.press("Control+s")
    click(dialog(page, "Project changed on disk"), "Reload from disk")
    expect(name).to_have_value("Git pull")
    expect(page.get_by_label("Clock Period", exact=True)).to_have_value("4")
    expect(unsaved).to_have_count(0)
    expect(page.locator(".save-notice")).to_contain_text("Reloaded mychip.ohw from disk")
    assert not bodies("project/save") and server.disk()["name"] == "Git pull"

    # Save & Run stops when the settings are replaced, because the user asked to run the old ones.
    rename(page, "Mine")
    server.external(name="Second pull")
    click(page, "Run to GDSII")
    click(dialog(page, "Unsaved changes"), "Save & Run")
    click(dialog(page, "Project changed on disk"), "Reload from disk")
    expect(page.locator("dialog[open]")).to_have_count(0)
    expect(page.locator(".save-notice")).to_contain_text("start the job again")
    expect(name).to_have_value("Second pull")
    assert not bodies("flow/run")
    print("External project changes offer Cancel, Overwrite and Reload, and unchanged content saves at once")


def windows(page, url):
    server = start(page, url)
    other = page.context.new_page()
    other.set_default_timeout(6000)
    load(other, url)
    name, theirs = page.locator("#project-name"), other.locator("#project-name")
    click(page, "Flow Config")
    click(other, "Flow Config")

    # A clean window takes over the save. Neither window then sees a conflict.
    rename(other, "From other")
    other.keyboard.press("Control+s")
    expect(name).to_have_value("From other")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    expect(page.locator(".save-notice")).to_contain_text("Reloaded mychip.ohw, which was saved in another window")
    rename(page, "And back")
    page.keyboard.press("Control+s")
    expect(theirs).to_have_value("And back")
    expect(page.locator("dialog[open]")).to_have_count(0)

    # A dirty window keeps its settings until the user decides.
    rename(page, "Draft")
    rename(other, "Saved first")
    other.keyboard.press("Control+s")
    notice = page.locator(".error.notice")
    expect(notice).to_contain_text("was saved in another window")
    expect(name).to_have_value("Draft")
    for width, height in sizes:
        fit(page, width, height)
    page.keyboard.press("Control+s")
    ask = dialog(page, "Project changed on disk")
    click(ask, "Cancel")
    assert server.disk()["name"] == "Saved first"
    click(notice, "Keep my settings")
    expect(notice).to_have_count(0)
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk()["name"] == "Draft"
    expect(theirs).to_have_value("Draft")

    rename(page, "Lost")
    rename(other, "Winner")
    other.keyboard.press("Control+s")
    click(notice, "Reload project")
    expect(name).to_have_value("Winner")
    expect(notice).to_have_count(0)

    # A detached window saves through the same file and causes no question in its main window.
    child = popup(page, "Flow Config")
    child.locator("#project-name").fill("Detached")
    child.keyboard.press("Control+s")
    expect(child.get_by_label("Unsaved project")).to_have_count(0)
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    expect(theirs).to_have_value("Detached")
    assert server.disk()["name"] == "Detached"
    fit(child, 640)
    child.close()
    other.close()
    print("Saves reach sibling and detached windows, and unsaved settings are never replaced silently")


def copies(page, url):
    history = [dict(runs[0], sources_fingerprint="before"), dict(runs[1], sources_fingerprint="before")]
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="after")
    server = start(page, url, history=history)
    selector = page.get_by_label("Project", exact=True)
    expect(page.locator(".snapshot")).to_have_count(2)
    expect(page.locator(".dash-head")).to_contain_text("Outdated")
    click(page, "Sources")
    show(page, rtl)
    type_in(page, "// draft\n")
    before = server.files[path]

    def save_as(name):
        page.locator(".file-button").click()
        page.locator(".file-menu").get_by_role("button", name="Save As…").click()
        box = page.get_by_role("dialog")
        box.get_by_label("New project path").fill(name)
        click(box, "Save As")
        expect(page.locator(".file-button")).to_have_attribute("title", name)
        return server.disk(name)["id"]

    first = save_as("copy.ohw")
    assert first != "mychip" and first.startswith("mychip-"), first
    expect(selector).to_have_value(first)
    expect(page.locator(".save-notice")).to_contain_text("its own run history")
    assert server.files[path] == before
    # The editor keeps its file and the unsaved edit.
    expect(page.locator(".cm-line").first).to_have_text("// draft")
    expect(page.get_by_label("Unsaved file")).to_have_count(1)
    click(page, "PPA & Timing")
    expect(page.locator(".snapshot")).to_have_count(0)
    expect(page.locator(".dash-head")).not_to_contain_text("Outdated")
    assert save_as("copy2.ohw") not in (first, "mychip")

    # A plain save keeps the ID.
    kept = server.disk("copy2.ohw")["id"]
    rename(page, "Renamed copy")
    page.keyboard.press("Control+Shift+s")
    page.keyboard.press("Escape")
    page.locator("#project-name").focus()
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk("copy2.ohw")["id"] == kept and server.disk("copy2.ohw")["name"] == "Renamed copy"
    print("Save As creates an independent project with no runs, and Save keeps the ID")


def scope(page, url):
    """Two projects in one workspace, where only one of them is open."""
    global path
    kept, path = path, "a/mychip.ohw"
    try:
        chip = dict(project, source_files=["a/rtl/core.sv"], sim_files=["a/sim/tb.sv"], config={})
        server = Disk(page, chip, [])
        tree = ["a/mychip.ohw", "a/rtl/core.sv", "a/rtl/extra.sv", "a/sim/tb.sv", "b/other.ohw", "b/evil.sv"]
        for file in tree[1:]:
            server.files[file] = "module " + file.split("/")[-1].split(".")[0] + "; endmodule\n"
        entry = lambda name, folder: dict(name=name.split("/")[-1], path=name, is_dir=folder)
        responses["/api/files/tree"] = [entry(name, True) for name in ("a", "a/rtl", "a/sim", "b")] + [entry(f, False) for f in tree]
        responses["/api/rtl/scan"].update(rtl_files=["a/rtl/core.sv", "a/rtl/extra.sv"], testbench_files=["a/sim/tb.sv"])
        responses["/api/sim/inspect"] = dict(testbenches=[dict(
            path="a/sim/tb.sv", top_module="tb", target_dut="core", is_legacy=False, has_dumpfile=True,
            recommended_sources=["a/rtl/core.sv"], recommended_helpers=[], detected_plusargs=[])])
        neighbor = ".openhighway-work/other/results/6_final.gds"
        responses["/api/project/mychip/checkpoints"] = [dict(node_id="finish", label="6_final", odb_path="6.odb", def_path=neighbor)]
        responses["/api/rtl/deep-scan"] = dict(engine="rust_fallback", cache_hit=False, duration_ms=1, warnings=[],
                                               report=dict(macro_instances=[], top_ports=[], detected_modules=[]))
        responses["/api/floorplan/validate"] = dict(valid=True, issues=[], macro_area_um2=0)
        load(page, url)
        click(page, "Sources")
        click(page, "Auto-Detect RTL")
        expect(page.locator("dialog[open]")).to_contain_text("a/rtl/extra.sv")
        assert bodies("rtl/scan")[-1] == dict(paths=["a"]), bodies("rtl/scan")
        page.keyboard.press("Escape")

        # Nested below this project, the other one is left out file by file.
        responses["/api/files/tree"] += [entry("a/ip", True), entry("a/ip/ip.ohw", False), entry("a/ip/ip.sv", False)]
        click(page, "Auto-Detect RTL")
        expect(page.locator("dialog[open]")).to_contain_text("a/rtl/extra.sv")
        assert sorted(bodies("rtl/scan")[-1]["paths"]) == ["a/rtl/core.sv", "a/rtl/extra.sv", "a/sim/tb.sv"], bodies("rtl/scan")[-1]
        page.keyboard.press("Escape")

        click(page, "Waveforms")
        click(page, "Configure")
        setup = page.locator("dialog[open]")
        expect(setup).to_contain_text("a/rtl/extra.sv")
        expect(setup).not_to_contain_text("evil.sv")
        expect(setup).not_to_contain_text("ip.sv")
        page.keyboard.press("Escape")

        # The checkpoint belongs to the neighbor, so Bounds starts without a layout.
        click(page, "Layout")
        click(page, "Floorplan Editor")
        expect(page.get_by_role("button", name="Use 6_final.gds in Bounds")).to_have_count(0)
        click(page, "Bounds")
        expect(page.get_by_label("Layout document")).to_have_value("")
    finally:
        path = kept
    print("Auto-Detect, simulation files and the default layout stay inside the open project")


def settings(page, url):
    snapshot = dict(clock_period_ns=4, die_area="0 0 100 100")
    chip = dict(project, config=dict(clock_period_ns=10))
    history = [dict(runs[0], config_snapshot=snapshot, pdk="sky130hd")]
    sweep = dict(sweep_id="s1", project_id="mychip", backend_id="orfs", pdk="sky130hd", name="Clock sweep", started_at=stamp,
                 completed=True, cancelled=False, axes=[dict(key="clock_period_ns", label="Clock Period", values=[6])],
                 points=[dict(index=0, label="6 ns", overrides=dict(clock_period_ns=6), status="completed", run_id="p0",
                              is_pareto=True, metrics=dict(extra={}, analog_corners=[], digital=dict(wns_ns=0.1, die_area_um2=100.0)))])
    responses["/api/sweeps/mychip"] = [sweep]
    start(page, url, chip, history)
    banner, clock = page.locator(".settings-undo"), page.get_by_label("Clock Period", exact=True)

    # Saved settings are replaced without a question, and one click brings them back.
    answer(page, True, lambda: click(page, "Restore Settings"), 0)
    expect(banner).to_contain_text("Settings applied — Undo")
    for width, height in sizes:
        fit(page, width, height)
    click(page, "Flow Config")
    expect(clock).to_have_value("4")
    click(banner, "Undo")
    expect(clock).to_have_value("10")
    expect(banner).to_have_count(0)
    expect(page.get_by_label("Unsaved project")).to_have_count(0)

    # Unsaved settings need a confirmation that names them.
    clock.fill("8")
    clock.press("Tab")
    click(page, "PPA & Timing")
    asked = answer(page, False, lambda: click(page, "Restore Settings"))
    assert "clock_period_ns" in asked and "unsaved" in asked, asked
    expect(banner).to_have_count(0)
    click(page, "Flow Config")
    expect(clock).to_have_value("8")
    click(page, "PPA & Timing")
    answer(page, True, lambda: click(page, "Restore Settings"))
    click(banner, "Undo")
    click(page, "Flow Config")
    expect(clock).to_have_value("8")

    click(page, "Sweep")
    page.locator(".sweep-results tbody tr").first.click()
    apply = page.get_by_role("button", name="Apply Config", exact=True)
    answer(page, False, apply.click)
    expect(banner).to_have_count(0)
    answer(page, True, apply.click)
    expect(clock).to_have_value("6")
    expect(banner).to_contain_text("Apply Config")
    clock.fill("7")
    clock.press("Tab")
    expect(banner).to_contain_text("Undo also reverts the settings you edited since")
    click(page, "Dismiss settings notice")
    expect(clock).to_have_value("7")
    print("Restore Settings and Apply Config ask about unsaved settings and offer one step back")


def bounds(page, url):
    chip = dict(project, config=dict(clock_period_ns=10, die_area="0 0 100 100"),
                floorplan=dict(die_area_um=[0, 0, 100, 100], core_area_um=[5, 5, 95, 95], macro_placements=[], io_pin_groups=[]))
    responses["/api/rtl/deep-scan"] = dict(engine="rust_fallback", cache_hit=False, duration_ms=1, warnings=[],
                                           report=dict(macro_instances=[], top_ports=[], detected_modules=[]))
    responses["/api/floorplan/validate"] = dict(valid=True, issues=[], macro_area_um2=0)
    responses["/api/files/tree"] = []
    server = start(page, url, chip)
    warning, saved = page.locator(".bounds-sync").locator("visible=true"), lambda: server.disk()

    def store():
        page.keyboard.press("Control+s")
        expect(page.get_by_label("Unsaved project")).to_have_count(0)

    # A Flow Config edit moves the floorplan with it.
    click(page, "Flow Config")
    die = page.get_by_label("Die Area", exact=True)
    die.fill("0 0 200 200")
    die.press("Tab")
    expect(warning).to_have_count(0)
    store()
    assert saved()["floorplan"]["die_area_um"] == [0, 0, 200, 200], saved()["floorplan"]

    # Undo in the editor takes back floorplan edits only.
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "IO pins")
    page.get_by_label("Port or pattern").fill("clk")
    page.get_by_role("button", name="+ Assign to", exact=False).click()
    expect(page.locator(".undo-controls").get_by_title("Undo (Ctrl+Z)")).to_be_enabled()
    click(page, "Flow Config")
    clock = page.get_by_label("Clock Period", exact=True)
    clock.fill("3")
    clock.press("Tab")
    die.fill("0 0 300 300")
    die.press("Tab")
    click(page, "Layout")
    page.locator(".undo-controls").get_by_title("Undo (Ctrl+Z)").click()
    # The floorplan is back at its earlier bounds while Flow Config keeps the newer ones.
    expect(warning).to_contain_text("Flow Config overrides the floorplan bounds")
    for width, height in sizes:
        fit(page, width, height)
    click(page, "Flow Config")
    expect(clock).to_have_value("3")
    expect(die).to_have_value("0 0 300 300")
    expect(warning).to_contain_text("0 0 200 200")
    for width, height in sizes:
        fit(page, width, height)
    click(warning, "Sync from Flow Config")
    expect(warning).to_have_count(0)
    store()
    assert saved()["floorplan"]["die_area_um"] == [0, 0, 300, 300] and saved()["floorplan"]["io_pin_groups"] == []

    # The other direction, with a conflict that already exists in the file.
    server.external(floorplan=dict(saved()["floorplan"], die_area_um=[0, 0, 150, 150], core_area_um=[5, 5, 95, 95]))
    rename(page, "Changed")
    page.keyboard.press("Control+s")
    click(dialog(page, "Project changed on disk"), "Reload from disk")
    click(warning, "Sync from Floorplan")
    expect(die).to_have_value("0 0 150 150")
    expect(warning).to_have_count(0)
    print("Bounds stay in sync, conflicts are shown, and floorplan undo keeps Flow Config")


cases = (conflicts, windows, copies, scope, settings, bounds)


def main(cases, *, show_scrollbars=False, **context):
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"),
                                     ignore_default_args=["--hide-scrollbars"] if show_scrollbars else None)
        for case in cases:
            defaults = copy.deepcopy(responses)
            page = browser.new_context(viewport=dict(width=1440, height=900), **context).new_page()
            page.set_default_timeout(6000)
            errors = []
            page.context.on("weberror", lambda e: errors.append(str(e.error)))
            case(page, f"http://127.0.0.1:{server.server_port}/?mode=http")
            assert not errors, errors
            page.context.close()
            responses.clear()
            responses.update(defaults)
        browser.close()
        server.shutdown()


if __name__ == "__main__":
    main(cases)
