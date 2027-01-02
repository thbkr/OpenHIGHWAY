"""Saving, live job state and window sync against a stubbed HTTP server.

Run after npm run build: python tests/v084_browser.py.
"""
import copy
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright
from v033_browser import bodies, calls, project, responses, runs, serve, sources, stamp
from v035_browser import click, fit, popup
from v070_browser import dist

rtl = sources[2]


class Server:
    """Keeps files, the saved project and the event sockets of one browser context."""

    def __init__(self, page, chip):
        calls.clear()
        self.files = {path: "module " + path.split("/")[-1].split(".")[0] + "; endmodule\n" for path in sources}
        self.sockets, self.online = [], True
        self.saved = [chip]
        responses.update({
            "/api/project/open": dict(path="mychip.ohw", project=chip, runs=runs),
            "/api/project/preflight": dict(ready=True, issues=[]),
            "/api/flow/run": dict(run_id="live"),
            "/api/flow/cancel": dict(cancelled=True),
            "/api/project/mychip/report": dict(backend_id="orfs", critical_paths=[], hierarchy_area=[], sta_corners=[]),
            "/api/rtl/scan": dict(rtl_files=sources, package_files=[], testbench_files=[], sim_helper_files=[],
                                  suggested_top_module=project["top_module"], top_parameters=[], detected_modules=[]),
            "/api/files/tree": [dict(name=name, path=name, is_dir=True) for name in ("sources", "sim")]
            + [dict(name=p.split("/")[-1], path=p, is_dir=False) for p in sources],
        })
        context = page.context
        context.route("**/api/**", self.api)
        context.route_web_socket("**/api/events", self.connect)

    def connect(self, ws):
        self.sockets.append(ws)

    def send(self, **event):
        for ws in self.sockets:
            ws.send(json.dumps(event))

    def drop(self, page):
        """Close the event stream and refuse new connections until online again."""
        self.online = False
        page.evaluate("""() => {
          const Mock = WebSocket;
          window.offline = true;
          window.WebSocket = class { constructor(url) {
            if (!window.offline) return new Mock(url);
            this.close = () => {};
            setTimeout(() => { this.onerror?.(new Event('error')); this.onclose?.(new CloseEvent('close')); });
          } };
        }""")
        for ws in self.sockets:
            ws.close()
        self.sockets.clear()

    def api(self, route):
        request, url = route.request, urlsplit(route.request.url)
        body = request.post_data_json if request.post_data else None
        if not self.online:
            return route.abort()
        if url.path == "/api/files/read":
            path = parse_qs(url.query)["path"][0]
            if path in self.files:
                return route.fulfill(json=dict(path=path, content=self.files[path]))
            return route.fulfill(status=404, json=dict(error="File not found: " + path))
        if url.path == "/api/files/write":
            self.files[body["path"]] = body["content"]
            calls.append((url.path, body))
            return route.fulfill(json=dict(path=body["path"], bytes=len(body["content"])))
        if url.path == "/api/files" and request.method == "DELETE":
            path = parse_qs(url.query)["path"][0]
            self.files.pop(path)
            responses["/api/files/tree"] = [e for e in responses["/api/files/tree"] if e["path"] != path]
            return route.fulfill(json=dict(deleted=True))
        if url.path == "/api/files/rename":
            self.files[body["to"]] = self.files.pop(body["from"])
            entry = dict(name=body["to"].split("/")[-1], path=body["to"], is_dir=False)
            responses["/api/files/tree"] = [entry if e["path"] == body["from"] else e for e in responses["/api/files/tree"]]
            return route.fulfill(json=entry)
        if url.path == "/api/project/save":
            self.saved.append(body["project"])
            calls.append((url.path, body))
            return route.fulfill(json=dict(path=body["path"], updated_at=stamp))
        return serve(route)


def launch(page, url, chip=project):
    server = Server(page, copy.deepcopy(chip))
    page.goto(url)
    page.locator(".recents button").click()
    expect(page.locator("footer")).to_contain_text("Ready")
    return server


def show(page, path):
    file = page.locator(f'.file-tree button[title="{path}"]')
    folder = page.locator(f'.file-tree button[title="{path.split("/")[0]}"]')
    expect(folder).to_be_visible()
    if not file.count():
        folder.click()
    file.click()
    expect(page.locator(".editor .strip code")).to_have_text(path)


def type_in(page, text):
    page.locator(".cm-content").click()
    page.keyboard.press("Control+Home")
    page.keyboard.type(text)


def rename(page, name):
    """Leave an unsaved project edit and return to Sources."""
    click(page, "Flow Config")
    page.locator("#project-name").fill(name)
    click(page, "Sources")


def started(page, server, run_id="live"):
    """Wait for the request, then let the server confirm the run."""
    expect(page.locator("footer")).to_contain_text("Running")
    assert len(bodies("flow/run")) == 1, bodies("flow/run")
    server.send(event="run_started", run_id=run_id, graph=responses["/api/flow/plan"])
    expect(page.get_by_role("button", name="Cancel", exact=True)).to_be_enabled()


def dialog(page, title):
    box = page.locator("dialog[open]").filter(has=page.get_by_role("heading", name=title))
    expect(box).to_be_visible()
    return box


def saving(page, url):
    server = launch(page, url)
    click(page, "Sources")
    show(page, rtl)
    original = server.files[rtl]
    type_in(page, "// one\n")
    rename(page, "Chip A")

    # Cancel changes nothing. Neither the run nor any save may start.
    click(page, "Run to GDSII")
    ask = dialog(page, "Unsaved changes")
    expect(ask).to_contain_text(rtl)
    expect(ask).to_contain_text("mychip.ohw")
    expect(ask.get_by_role("button", name="Save & Run")).to_be_focused()
    fit(page, 900)
    click(ask, "Cancel")
    assert not bodies("project/save") and not bodies("flow/run") and server.files[rtl] == original

    # Run without saving leaves the disk alone, but still runs once.
    click(page, "Run to GDSII")
    click(dialog(page, "Unsaved changes"), "Run without saving")
    started(page, server)
    assert not bodies("project/save") and server.files[rtl] == original
    expect(page).to_have_title("Chip A* — OpenHIGHWAY")
    finish(server, "live", succeeded=True)
    expect(page.locator("footer")).to_contain_text("Flow finished")

    # Save & Run writes the source first, then the manifest, and only then runs.
    calls.clear()
    click(page, "Run to GDSII")
    click(dialog(page, "Unsaved changes"), "Save & Run")
    started(page, server)
    order = [path for path, _ in calls if path in ("/api/files/write", "/api/project/save", "/api/flow/run")]
    assert order == ["/api/files/write", "/api/project/save", "/api/flow/run"], order
    assert server.files[rtl] == "// one\n" + original and server.saved[-1]["name"] == "Chip A"
    expect(page.get_by_label("Unsaved file")).to_have_count(0)
    finish(server, "live", succeeded=True)
    expect(page).to_have_title("Flow finished · Chip A — OpenHIGHWAY")

    # Ctrl+S saves the source and the project together and says so.
    type_in(page, "// two\n")
    rename(page, "Chip B")
    calls.clear()
    page.keyboard.press("Control+s")
    expect(page.locator(".save-notice")).to_have_text("Saved frontend_core.sv and mychip.ohw.")
    assert server.files[rtl].startswith("// two\n// one\n") and server.saved[-1]["name"] == "Chip B"
    assert len(bodies("project/save")) == 1
    expect(page.locator(".save-notice")).to_have_count(0)
    # On another tab only the project is written, and the open source is mentioned.
    type_in(page, "// three\n")
    click(page, "Flow Config")
    page.locator("#project-name").fill("Chip C")
    page.keyboard.press("Control+s")
    expect(page.locator(".save-notice")).to_contain_text("Saved mychip.ohw. frontend_core.sv still has unsaved edits")
    assert "// three" not in server.files[rtl]
    click(page, "Sources")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved file")).to_have_count(0)
    print("Save & Run order, Run without saving, Cancel and combined Ctrl+S passed")

    # An external edit is never overwritten silently.
    for choice, disk in [("Cancel", "// git pull\n"), ("Overwrite disk", None), ("Reload from disk", "// git pull\n")]:
        type_in(page, "// mine\n")
        mine = page.locator(".cm-line").first
        server.files[rtl] = "// git pull\n"
        calls.clear()
        page.keyboard.press("Control+s")
        ask = dialog(page, "File changed on disk")
        expect(ask).to_contain_text(rtl)
        click(ask, choice)
        expect(page.locator("dialog[open]")).to_have_count(0)
        if choice == "Overwrite disk":
            expect(page.get_by_label("Unsaved file")).to_have_count(0)
            assert server.files[rtl].startswith("// mine\n")
        else:
            assert server.files[rtl] == disk and not bodies("files/write")
            expect(mine).to_have_text("// mine" if choice == "Cancel" else "// git pull")
        expect(page.get_by_label("Unsaved file")).to_have_count(1 if choice == "Cancel" else 0)
    # A conflict during Save & Run stops the run when the user backs out.
    type_in(page, "// again\n")
    server.files[rtl] = "// second pull\n"
    calls.clear()
    click(page, "Run to GDSII")
    click(dialog(page, "Unsaved changes"), "Save & Run")
    click(dialog(page, "File changed on disk"), "Cancel")
    expect(dialog(page, "Unsaved changes").get_by_role("button", name="Save & Run")).to_be_enabled()
    assert not bodies("flow/run") and server.files[rtl] == "// second pull\n"
    click(dialog(page, "Unsaved changes"), "Cancel")
    print("External edits offer Cancel, Overwrite and Reload, also from Save & Run")


def sync(page, url):
    server = launch(page, url)
    click(page, "Sources")
    show(page, rtl)
    child = popup(page, "Sources")
    show(child, rtl)
    click(page, "Sources")
    show(page, rtl)

    # A clean window follows the save. The caret window needs no second read.
    type_in(child, "// from popout\n")
    child.keyboard.press("Control+s")
    expect(child.locator(".save-notice")).to_contain_text("Saved frontend_core.sv")
    expect(page.locator(".cm-line").first).to_have_text("// from popout")
    expect(page.get_by_label("Unsaved file")).to_have_count(0)

    # A dirty window keeps its edits and offers the choice.
    type_in(page, "// main\n")
    type_in(child, "// child\n")
    child.keyboard.press("Control+s")
    banner = page.locator(".error.notice")
    expect(banner).to_contain_text("saved in another window")
    expect(page.locator(".cm-line").first).to_have_text("// main")
    for width in (900, 1440):
        fit(page, width)
    click(banner, "Keep my edits")
    expect(banner).to_have_count(0)
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved file")).to_have_count(0)
    expect(child.locator(".cm-line").first).to_have_text("// main")
    type_in(child, "// c2\n")
    type_in(page, "// m2\n")
    page.keyboard.press("Control+s")
    click(child.locator(".error.notice"), "Reload")
    expect(child.locator(".cm-line").first).to_have_text("// m2")
    expect(child.get_by_label("Unsaved file")).to_have_count(0)
    fit(child, 640)

    # The main window can save a draft that lives in the popout before it runs.
    type_in(child, "// draft\n")
    click(page, "PPA & Timing")
    click(page, "Run to GDSII")
    ask = dialog(page, "Unsaved changes")
    expect(ask).to_contain_text("open in another window")
    click(ask, "Save & Run")
    expect(child.get_by_label("Unsaved file")).to_have_count(0)
    started(page, server)
    assert server.files[rtl].startswith("// draft\n")
    finish(server, "live", succeeded=True)
    child.close()
    print("Popout saves reload clean windows, ask dirty ones and are included in Save & Run")


def files(page, url):
    chip = dict(project, config=dict(custom_sdc_file=sources[1]))
    server = launch(page, url, chip)
    click(page, "Sources")
    # Unrelated edits stay unsaved while the changed path is written at once.
    rename(page, "Draft name")
    show(page, sources[1])
    click(page, "Rename / Move")
    ask = dialog(page, "Rename / Move")
    ask.get_by_label("Workspace path").fill("sources/stub.v")
    click(ask, "Rename / Move")
    expect(page.locator("dialog[open]")).to_have_count(0)
    page.wait_for_timeout(100)
    saved = server.saved[-1]
    assert saved["source_files"] == [sources[0], "sources/stub.v", sources[2]], saved["source_files"]
    assert saved["config"]["custom_sdc_file"] == "sources/stub.v" and saved["name"] == "MyChip"
    expect(page).to_have_title("Draft name* — OpenHIGHWAY")
    expect(page.locator(".sources aside")).to_contain_text("sources/stub.v")

    click(page, "Delete")
    ask = dialog(page, "Delete")
    expect(ask.locator(".delete-warning")).to_contain_text("Design source")
    expect(ask.locator(".delete-warning")).to_contain_text("custom_sdc_file")
    fit(page, 900)
    click(ask, "Delete")
    expect(page.locator("dialog[open]")).to_have_count(0)
    page.wait_for_timeout(100)
    assert server.saved[-1]["source_files"] == [sources[0], sources[2]]
    assert "custom_sdc_file" not in server.saved[-1]["config"]
    assert len(bodies("project/save")) == 2

    # Browsing and reading continue during a run. Writes do not.
    # The changed source list needs a new plan and a new event subscription first.
    expect(page.locator("footer")).to_contain_text("Ready")
    server.send(event="run_started", run_id="cli", graph=responses["/api/flow/plan"])
    server.send(event="node_status_changed", run_id="cli", node_id="synth", status="running")
    expect(page.get_by_role("button", name="Cancel", exact=True)).to_be_enabled()
    show(page, sources[0])
    expect(page.locator(".cm-content")).to_contain_text("module types_pkg")
    for name in ("Save", "Save As…", "Rename / Move", "Delete"):
        expect(page.locator(".sources").get_by_role("button", name=name, exact=True)).to_be_disabled()
    calls.clear()
    page.keyboard.press("Control+s")
    expect(page.locator(".save-notice")).to_contain_text("locked while a job is running")
    assert not bodies("files/write") and not bodies("project/save")
    print("Renames and deletions update the saved project, and files stay readable during a run")


def finish(server, run_id, succeeded, project_id="mychip", **digital):
    record = dict(runs[0], run_id=run_id, project_id=project_id, succeeded=succeeded, label=run_id, target_node_id=None,
                  metrics=dict(extra={}, analog_corners=[], digital=digital))
    server.send(event="run_finished", record=record)


def live(page, url):
    server = launch(page, url)
    page.on("dialog", lambda d: d.accept())
    footer, banner = page.locator("footer"), page.locator(".run-banner")
    responses["/api/diagnostics/analyze"] = dict(diagnostics=[dict(
        id="missing", rule_id="missing_tool", severity="error", title="Yosys is not installed", summary="", quick_fixes=[
            dict(id="hint", label="Install Yosys", description="Run brew", action=dict(kind="run_command_hint", command="brew")),
            dict(id="docker", label="Run in Docker", description="Use the image", action=dict(kind="switch_target", target=dict(kind="docker", image="", mounts=[]))),
        ])])

    def start(run_id):
        calls.clear()
        responses["/api/flow/run"] = dict(run_id=run_id)
        click(page, "Run to GDSII")
        started(page, server, run_id)
        server.send(event="log_batch", run_id=run_id, lines=[
            dict(timestamp=stamp, seq=1, severity="error", text="yosys: not found", node_id="synth")])
        expect(page.locator(".logs")).to_contain_text("yosys: not found")

    start("failed")
    finish(server, "failed", False)
    expect(footer).to_contain_text("Run failed")
    expect(page).to_have_title("Run failed · MyChip — OpenHIGHWAY")
    expect(banner).to_contain_text("Yosys is not installed")
    expect(banner.get_by_role("button", name="Run in Docker")).to_be_visible()
    for width in (900, 1280, 1600):
        fit(page, width)
    fit(page, 1440)
    click(banner, "Run in Docker")
    expect(banner).to_contain_text("Applied Run in Docker")
    expect(footer).to_contain_text("Execution · docker")
    click(page, "Dismiss run result")
    expect(banner).to_have_count(0)
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)

    start("slow")
    finish(server, "slow", True, wns_ns=-0.12)
    expect(footer).to_contain_text("Flow finished · Timing violation (WNS -0.12 ns)")
    expect(page).to_have_title("Flow finished · Timing violation (WNS -0.12 ns) · MyChip — OpenHIGHWAY")
    click(banner, "Open Diagnostics (1)")
    expect(page.locator(".dock-head button[aria-pressed=true]").filter(has_text="Diagnostics")).to_have_count(1)
    click(page, "Dismiss run result")

    # Results and errors of another project must not appear here.
    finish(server, "elsewhere", False, project_id="other")
    server.send(event="sweep_updated", sweep=dict(sweep_id="theirs", project_id="other", points=[], completed=False, cancelled=False))
    server.send(event="error", message="sweep 'theirs' failed: foreign")
    page.wait_for_timeout(150)
    expect(footer).to_contain_text("Timing violation")
    expect(page.locator("main > .error")).to_have_count(0)
    server.send(event="sweep_updated", sweep=dict(sweep_id="mine", project_id="mychip", started_at=stamp, points=[
        dict(index=i, overrides={}, status=s, metrics=None) for i, s in enumerate(["completed", "running", "pending"])],
        completed=False, cancelled=False, parameters=[]))
    expect(footer).to_contain_text("Sweeping · 1 / 3")
    expect(page.get_by_role("button", name="Run to GDSII")).to_be_disabled()
    regression = dict(reg_id="reg", project_id="mychip", started_at=stamp, completed_tests=2, total_tests=5, results=[],
                      tests=[], completed=False, cancelled=False)
    server.send(event="regression_updated", run=regression)
    expect(footer).to_contain_text("Regression · 2 / 5")
    for width in (900, 1280, 1600):
        fit(page, width)
    fit(page, 1440)
    server.send(event="regression_updated", run=dict(regression, completed=True))
    server.send(event="sweep_updated", sweep=dict(sweep_id="mine", project_id="mychip", started_at=stamp, points=[],
                                                  completed=True, cancelled=False, parameters=[]))
    expect(footer).not_to_contain_text("Sweeping")
    expect(page.get_by_role("button", name="Run to GDSII")).to_be_enabled()
    server.send(event="error", message="sweep 'mine' failed: ours")
    expect(page.get_by_role("alert").filter(has_text="ours")).to_be_visible()
    print("Title, footer, failure banner, quick fix, job progress and project isolation passed")


def console(page, url):
    server = launch(page, url)
    logs = page.locator(".logs")
    expect(logs).to_contain_text("Restored r2")
    expect(page.locator(".session-note")).to_have_count(0)
    click(page, "Run to GDSII")
    started(page, server)

    def log(first, count):
        server.send(event="log_batch", run_id="live", lines=[
            dict(timestamp=stamp, seq=i, severity="info", text=f"line {i}", node_id="synth") for i in range(first, first + count)])

    follow = page.get_by_role("button", name="Follow latest")
    log(0, 200)
    expect(logs).to_contain_text("line 199")
    expect(follow).to_have_attribute("aria-pressed", "true")
    logs.hover()
    page.mouse.wheel(0, -900)
    expect(follow).to_have_attribute("aria-pressed", "false")
    top = logs.evaluate("el => el.scrollTop")
    log(200, 50)
    page.wait_for_timeout(150)
    assert abs(logs.evaluate("el => el.scrollTop") - top) < 2
    page.mouse.wheel(0, 100000)
    expect(follow).to_have_attribute("aria-pressed", "true")
    log(250, 1)
    expect(logs).to_contain_text("line 250")
    server.send(event="log_batch", run_id="live", lines=[dict(timestamp=stamp, seq=900, severity="error", text="bad", node_id="synth")])
    responses["/api/diagnostics/analyze"] = dict(diagnostics=[dict(id="kept", rule_id="kept", severity="error",
                                                                   title="Kept finding", summary="", quick_fixes=[])])

    # Cancelling needs a confirmation.
    page.once("dialog", lambda d: d.dismiss())
    click(page, "Cancel")
    page.wait_for_timeout(100)
    assert not bodies("flow/cancel")
    page.once("dialog", lambda d: d.accept())
    with page.expect_response("**/api/flow/cancel"):
        click(page, "Cancel")
    server.send(event="node_status_changed", run_id="live", node_id="synth", status="cancelled")
    finish(server, "live", False)
    expect(page.locator("footer")).to_contain_text("Run cancelled")
    expect(page.locator(".run-banner")).to_have_count(0)

    tab = page.locator(".dock-head button").filter(has_text="Diagnostics")
    expect(tab.locator("small")).to_have_text("1")
    click(page, "Clear logs")
    expect(logs).to_contain_text("Logs cleared from view; saved log intact")
    expect(logs).not_to_contain_text("line 1")
    expect(tab.locator("small")).to_have_text("1")
    click(page, "Show again")
    expect(logs).to_contain_text("bad")
    print("Follow, Clear logs, Diagnostics and flow cancellation passed")


def offline(page, url):
    server = launch(page, url)
    click(page, "Sources")
    show(page, rtl)
    type_in(page, "// kept\n")
    banner = page.locator(".disconnected")
    server.drop(page)
    expect(banner).to_contain_text("Server disconnected — reconnecting…")
    expect(page.locator("footer")).to_contain_text("Server disconnected")
    page.keyboard.press("Control+s")
    expect(page.get_by_role("alert").filter(has_text="Not saved. The server is disconnected")).to_be_visible()
    expect(page.locator(".cm-line").first).to_have_text("// kept")
    for width in (900, 1280, 1600):
        fit(page, width)
    server.online = True
    page.evaluate("window.offline = false")
    expect(banner).to_have_count(0, timeout=12000)
    page.locator(".cm-content").click()
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved file")).to_have_count(0)
    assert server.files[rtl].startswith("// kept\n")
    expect(page.get_by_role("alert")).to_have_count(0)
    print("Disconnect banner, friendly save error and recovery passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (saving, sync, files, live, console, offline):
            defaults = copy.deepcopy(responses)
            page = browser.new_page(viewport={"width": 1440, "height": 900})
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            case(page, f"http://127.0.0.1:{server.server_port}/?mode=http")
            assert not errors, errors
            page.context.close()
            responses.clear()
            responses.update(defaults)
        browser.close()
