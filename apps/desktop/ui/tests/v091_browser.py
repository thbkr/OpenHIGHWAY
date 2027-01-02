"""Run after npm run build with python -B tests/v091_browser.py."""
import json
from urllib.parse import urlsplit

from playwright.sync_api import expect
from v033_browser import bodies, responses, runs, sources
from v035_browser import click, fit, popup
from v084_browser import dialog
from v085_browser import Disk, load, main, path
from v090tools_browser import change


def variables(page, url):
    server = Disk(page)
    responses["/api/schema/orfs"]["sections"][0]["fields"].append(dict(
        key="extra_mk_vars", label="Extra Make Variables", default_value={}, field_type=dict(type="key_value_map")))
    load(page, url)
    click(page, "Flow Config")
    field = page.get_by_label("Extra Make Variables")
    expect(page.get_by_text("Enter a JSON object or KEY = value (one per line).")).to_be_visible()
    for text in ("export MAX_ROUTING_LAYER = met4", '{"MAX_ROUTING_LAYER":"met4"}'):
        field.fill(text)
        field.blur()
        assert json.loads(field.input_value()) == {"MAX_ROUTING_LAYER": "met4"}
    for text in ("MAX_ROUTING_LAYER =", '{"unfinished":', "wrong name = met4"):
        field.fill(text)
        field.blur()
        expect(field).to_have_value(text)
        expect(field).to_have_attribute("aria-invalid", "true")
        expect(page.locator(".config-map [role=alert]")).to_be_visible()
    fit(page, 900)
    page.keyboard.press("Control+s")
    expect(page.locator(".extra-error")).to_contain_text("invalid variable name")
    assert server.clock == 0
    expect(field).to_have_value(text)
    field.fill("RUN_DRC = false")
    field.blur()
    expect(page.locator(".config-map [role=alert]")).to_have_count(0)
    assert json.loads(field.input_value()) == {"RUN_DRC": False}
    page.keyboard.press("Control+s")
    expect(page.locator(".save-notice")).to_contain_text("Saved")
    assert server.disk()["config"]["extra_mk_vars"] == {"RUN_DRC": False}
    print("Extra variables normalize valid input and retain invalid drafts through blur and save")


class ProjectDisk(Disk):
    def api(self, route):
        if urlsplit(route.request.url).path == "/api/project/open":
            if path not in self.files:
                return route.fulfill(status=404, json=dict(error="File not found"))
            return route.fulfill(json=dict(path=path, project=self.disk(), runs=runs, file_hash=str(self.clock)))
        super().api(route)


def projects(page, url):
    server = ProjectDisk(page)
    load(page, url)
    click(page, "Flow Config")
    name = page.locator("#project-name")
    server.external(name="New settings", config=dict(clock_period_ns=4))
    change(server, path)
    expect(name).to_have_value("New settings")
    expect(page.get_by_label("Clock Period", exact=True)).to_have_value("4")
    expect(page.locator(".save-notice")).to_have_text("Reloaded mychip.ohw, which changed on disk.")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    name.fill("My edits")
    # A delayed notification for the version already read must not replace local edits.
    with page.expect_response("**/api/project/open"):
        change(server, path)
    expect(name).to_have_value("My edits")
    expect(page.locator("main > .notice")).to_have_count(0)
    server.external(name="Another edit")
    page.evaluate("window.dispatchEvent(new Event('focus'))")
    alert = page.locator("main > .notice")
    expect(alert).to_contain_text(path + " changed on disk.")
    expect(name).to_have_value("My edits")
    click(alert, "Keep my settings")
    expect(alert).to_have_count(0)
    expect(name).to_have_value("My edits")
    server.external(name="Latest settings", config=dict(clock_period_ns=7))
    change(server, path)
    click(alert, "Reload project")
    expect(name).to_have_value("Latest settings")
    del server.files[path]
    change(server, path)
    expect(alert).to_contain_text(path + " was deleted or moved on disk.")
    fit(page, 900)
    click(alert, "Save again")
    expect(alert).to_have_count(0)
    assert server.disk()["name"] == "Latest settings"
    with page.expect_response("**/api/project/open"):
        change(server, path)
    expect(page.locator(".save-notice")).to_have_text("Saved mychip.ohw.")
    server.external(name="Ready to run", config=dict(clock_period_ns=3))
    change(server, path)
    expect(name).to_have_value("Ready to run")
    click(page, "Run to GDSII")
    expect(page.locator("footer")).to_contain_text("Running")
    assert bodies("flow/run")[-1]["project"]["config"]["clock_period_ns"] == 3
    server.external(name="Locked")
    change(server, path)
    expect(alert.get_by_role("button", name="Reload project")).to_be_disabled()
    expect(name).to_have_value("Ready to run")
    print("Clean reload, dirty focus conflict, project recreation, live run inputs and locked notice passed")


def project_windows(page, url):
    server = ProjectDisk(page)
    load(page, url)
    click(page, "Flow Config")
    name = page.locator("#project-name")
    child = popup(page, "Flow Config")
    other = child.locator("#project-name")
    server.external(name="From disk")
    child.evaluate("window.dispatchEvent(new Event('focus'))")
    expect(name).to_have_value("From disk")
    expect(other).to_have_value("From disk")
    other.fill("Unsaved")
    expect(name).to_have_value("Unsaved")
    server.external(name="Another version")
    change(server, path)
    notice = page.locator("main > .notice")
    expect(notice).to_contain_text("changed on disk")
    expect(other).to_have_value("Unsaved")
    click(notice, "Reload project")
    expect(other).to_have_value("Another version")
    expect(child.locator("main > .notice")).to_have_count(0)
    child.close()
    server.external(id="different", name="Different project")
    change(server, path)
    expect(notice).to_contain_text("changed on disk")
    expect(name).to_have_value("Another version")
    click(notice, "Keep my settings")
    del server.files[path]
    change(server, path)
    expect(notice).to_contain_text("deleted or moved")
    server.files[path] = server.ohw(dict(server.saved[0], name="Returned"))
    click(notice, "Save again")
    click(dialog(page, "Project changed on disk"), "Reload from disk")
    expect(name).to_have_value("Returned")
    assert not bodies("project/save")
    print("Detached sync, changed IDs and restored project conflict checks passed")


def files(page, url):
    server = Disk(page)
    load(page, url)
    click(page, "Sources")
    source = sources[0]
    cm = page.locator(".cm-content")
    expect(cm).to_contain_text("types_pkg")
    selected = page.locator(f'.file-tree button[title="{source}"]')
    expect(selected).to_have_attribute("aria-pressed", "true")
    tree = responses["/api/files/tree"]
    added = "sources/added.v"
    tree.append(dict(name="added.v", path=added, is_dir=False))
    change(server, added)
    new = page.locator(f'.file-tree button[title="{added}"]')
    expect(new).to_be_visible()
    expect(selected).to_have_attribute("aria-pressed", "true")
    tree.pop()
    change(server, added)
    expect(new).to_have_count(0)
    cm.click()
    page.keyboard.press("Control+End")
    page.keyboard.type("// keep this edit")
    del server.files[source]
    change(server, "sources")
    alert = page.locator(".editor .notice")
    expect(alert).to_contain_text(source + " was deleted or moved on disk.")
    expect(page.locator(".editor .strip")).to_contain_text("Deleted on disk")
    fit(page, 900)
    click(alert, "Save again")
    expect(alert).to_have_count(0)
    assert server.files[source].endswith("// keep this edit")
    del server.files[source]
    change(server, source)
    click(alert, "Close file")
    expect(cm).to_have_count(0)
    expect(page.locator(".editor .strip")).to_contain_text("No file open")
    print("Tree updates retain selection and deleted buffers can be restored or closed")


def eco(page, url):
    server = Disk(page)
    load(page, url)
    tcl = "  repair_timing -hold\nreport_checks\n# " + "long_comment_" * 12 + "\n"
    sdc = "constraints/changed.sdc"
    click(page, "Resume from Place")
    box = dialog(page, "Incremental ECO & Resume")
    box.get_by_label("Updated SDC").fill(sdc)
    box.get_by_label("Inline ECO Tcl").fill(tcl)
    click(box, "Cancel")
    click(page, "Resume from Place")
    expect(box.get_by_label("Inline ECO Tcl")).to_have_value(tcl)
    click(box, "Resume flow")
    expect(page.locator("footer")).to_contain_text("Running")
    resume = dict(from_node_id="place", eco_tcl=tcl, eco_sdc_path=sdc)
    assert all(bodies("flow/run")[-1][key] == val for key, val in resume.items())
    failed = dict(runs[-1], run_id="live", succeeded=False, label="Failed ECO",
                  metrics=dict(extra=dict(flow_resume=resume), analog_corners=[]))
    server.send(event="run_started", run_id="live", graph=responses["/api/flow/plan"])
    server.send(event="run_finished", record=failed)
    panel = page.locator(".eco-panel")
    expect(panel).to_contain_text("ECO from place")
    expect(panel).to_contain_text(sdc)
    assert panel.locator("pre code").text_content() == tcl
    click(panel, "Copy Tcl")
    assert page.evaluate("navigator.clipboard.readText()") == tcl
    preview = page.locator(".comparison .eco-preview")
    expect(preview).to_contain_text("repair_timing")
    assert preview.get_attribute("title") == sdc + "\n" + tcl
    fit(page, 900)
    click(page, "Resume from Place")
    expect(box.get_by_label("Updated SDC")).to_have_value(sdc)
    expect(box.get_by_label("Inline ECO Tcl")).to_have_value(tcl)
    click(box, "Clear")
    click(box, "Cancel")
    click(page, "Resume from Place")
    expect(box.get_by_label("Inline ECO Tcl")).to_have_value("")
    click(box, "Cancel")
    responses["/api/project/open"]["runs"].append(failed)
    page.reload()
    click(page, "Resume from Place")
    expect(box.get_by_label("Updated SDC")).to_have_value(sdc)
    expect(box.get_by_label("Inline ECO Tcl")).to_have_value(tcl)
    print("Failed ECO drafts, reload recovery, clear, complete Tcl copy and comparison tooltip passed")


if __name__ == "__main__":
    main((variables, projects, project_windows, files, eco), permissions=["clipboard-read", "clipboard-write"])
