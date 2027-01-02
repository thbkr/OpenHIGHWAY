"""Project file hashes and PROJECT_CONFLICT errors over HTTP, Tauri and the mock.

Run after npm run build: python -B tests/v085addendum_browser.py [case...].
"""
import json
import sys
from hashlib import sha256
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect
from v033_browser import bodies, calls, project, recent, responses, runs, sources
from v035_browser import click, fit, popup
from v084_browser import dialog, show
from v085_browser import Disk, load, main, path, rename, sizes

title = "Project changed on disk"
token = "conflict: PROJECT_CONFLICT: project file changed on disk since it was loaded"
missing = object()


class Hashed(Disk):
    """Checks the hash of a save like the real server, and does not let the app read project files.

    The desktop app cannot read them outside of the workspace, so a conflict has to come from the save.
    """

    error = None

    def hash(self, at=None):
        return sha256(self.files[at or path].encode()).hexdigest()

    def save(self, body, key):
        """Returns the response, or the error of a refused save."""
        at, expected = body["path"], body.get(key)
        if self.error:
            return None, self.error
        if expected is not None and (at not in self.files or self.hash(at) != expected):
            return None, token
        self.clock += 1
        saved = dict(body["project"], updated_at=f"2026-06-02T00:{self.clock:02}:00Z")
        self.files[at] = self.ohw(saved)
        return dict(path=at, updated_at=saved["updated_at"], file_hash=self.hash(at)), None

    def opened(self, at=None):
        return dict(path=at or path, project=self.disk(at), runs=runs, file_hash=self.hash(at))

    def api(self, route):
        url = urlsplit(route.request.url)
        body = route.request.post_data_json if route.request.post_data else None
        if url.path == "/api/files/read" and parse_qs(url.query)["path"][0].endswith(".ohw"):
            return route.fulfill(status=403, json=dict(error="outside of the workspace"))
        if url.path in ("/api/project/save", "/api/project/save-as"):
            calls.append((url.path, body))
            saved, error = self.save(body, "expected_file_hash")
            return route.fulfill(status=409, json=dict(error=error)) if error else route.fulfill(json=saved)
        if url.path == "/api/project/open":
            if body["path"] == recent["path"]:
                body["path"] = path
            if body["path"] not in self.files:
                return route.fulfill(status=404, json=dict(error="not found: " + body["path"]))
            return route.fulfill(json=self.opened(body["path"]))
        if url.path == "/api/project/create":
            self.files["designs/new.ohw"] = self.ohw(dict(project, name="New"))
            return route.fulfill(json=self.opened("designs/new.ohw"))
        if "/created-" in url.path:
            # The copy has a new ID, which the stubbed server knows nothing about.
            return route.fulfill(json=dict(markers=[], heatmaps=[]) if "/overlays/" in url.path else [])
        super().api(route)


def begin(page, url):
    server = Hashed(page)
    load(page, url)
    return server


def expected():
    """The hashes that the saves so far were sent with."""
    return [body.get("expected_file_hash", missing) for body in bodies("project/save")]


def store(page):
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    expect(page.locator("dialog[open]")).to_have_count(0)


def edit(field, sibling, text):
    """Change the name in one of two connected windows, and let the messages between them settle."""
    field.fill(text)
    expect(sibling).to_have_value(text)
    field.page.wait_for_timeout(200)


def saves(page, url):
    server = begin(page, url)
    unsaved, name = page.get_by_label("Unsaved project"), page.locator("#project-name")

    # Every save sends the hash that the previous one returned.
    chain = [server.hash()]
    for text in ("One", "Two", "Three"):
        rename(page, text)
        store(page)
        assert server.disk()["name"] == text
        chain.append(server.hash())
    assert expected() == chain[:-1], expected()

    rename(page, "Mine")
    server.external(name="Git pull", config=dict(clock_period_ns=4))
    theirs = server.files[path]
    calls.clear()
    for _ in range(2):
        page.keyboard.press("Control+s")
        ask = dialog(page, title)
        expect(ask).to_contain_text(path)
        for width, height in sizes:
            fit(page, width, height)
        click(ask, "Cancel")
        expect(page.locator(".save-notice")).to_contain_text("mychip.ohw was not saved")
    expect(name).to_have_value("Mine")
    expect(unsaved).to_have_count(1)
    expect(page.locator(".error")).to_have_count(0)
    # Cancel accepts nothing, so the second try is refused as well.
    assert expected() == [chain[-1]] * 2 and server.files[path] == theirs

    # Only Overwrite disk leaves out the hash, and the next save is checked again.
    calls.clear()
    page.keyboard.press("Control+s")
    click(dialog(page, title), "Overwrite disk")
    expect(unsaved).to_have_count(0)
    assert server.disk()["name"] == "Mine"
    forced = server.hash()
    rename(page, "Mine again")
    store(page)
    assert expected() == [chain[-1], missing, forced], expected()

    # Reload takes over the settings and the hash.
    rename(page, "Lost")
    server.external(name="Git pull", config=dict(clock_period_ns=4))
    pulled = server.hash()
    page.keyboard.press("Control+s")
    click(dialog(page, title), "Reload from disk")
    expect(name).to_have_value("Git pull")
    expect(page.get_by_label("Clock Period", exact=True)).to_have_value("4")
    expect(unsaved).to_have_count(0)
    calls.clear()
    rename(page, "On top")
    store(page)
    assert expected() == [pulled] and server.disk()["config"] == dict(clock_period_ns=4)

    # A deleted file is a conflict, too. Without a file to reload, the settings stay in the window.
    rename(page, "Kept")
    del server.files[path]
    page.keyboard.press("Control+s")
    click(dialog(page, title), "Reload from disk")
    expect(page.locator(".error")).to_contain_text("not found")
    expect(name).to_have_value("Kept")
    page.keyboard.press("Control+s")
    click(dialog(page, title), "Overwrite disk")
    expect(unsaved).to_have_count(0)
    assert server.disk()["name"] == "Kept"

    # Other refusals are errors without a choice.
    server.error = "conflict: 'mychip.ohw' is locked"
    rename(page, "Refused")
    page.keyboard.press("Control+s")
    expect(page.locator(".error")).to_contain_text("is locked")
    expect(page.locator("dialog[open]")).to_have_count(0)
    expect(unsaved).to_have_count(1)
    print("Saves send the latest hash, and a refused one offers Cancel, Overwrite and Reload")


def autosaves(page, url):
    server = begin(page, url)
    rename(page, "Draft")
    click(page, "Sources")

    def move(old, new):
        show(page, old)
        click(page, "Rename / Move")
        ask = dialog(page, "Rename / Move")
        ask.get_by_label("Workspace path").fill(new)
        click(ask, "Rename / Move")

    def moved(old, new):
        move(old, new)
        expect(page.locator(f'.file-tree button[title="{new}"]')).to_be_visible()
        expect(page.locator("dialog[open]")).to_have_count(0)

    # A rename in Sources saves the project by itself, twice in a row here.
    first = server.hash()
    moved(sources[1], "sources/stub.v")
    second = server.hash()
    moved("sources/stub.v", "sources/stub2.v")
    assert expected() == [first, second], expected()
    assert server.disk()["source_files"][1] == "sources/stub2.v" and server.disk()["name"] == "MyChip"

    third = server.hash()
    server.external(name="Git pull")
    theirs = server.files[path]
    calls.clear()
    move("sources/stub2.v", "sources/stub3.v")
    click(dialog(page, title), "Cancel")
    expect(page.locator(".error")).to_contain_text("still lists the old path")
    assert expected() == [third] and server.files[path] == theirs

    # Save & Run is checked like any other save.
    calls.clear()
    click(page, "Run to GDSII")
    click(dialog(page, "Unsaved changes"), "Save & Run")
    click(dialog(page, title), "Overwrite disk")
    page.wait_for_timeout(200)
    assert expected() == [third, missing] and server.disk()["name"] == "Draft"
    print("Automatic saves and Save & Run are checked against the disk as well")


def windows(page, url):
    server = begin(page, url)
    other = page.context.new_page()
    other.set_default_timeout(6000)
    load(other, url)
    name, theirs = page.locator("#project-name"), other.locator("#project-name")
    click(page, "Flow Config")
    click(other, "Flow Config")
    page.evaluate("""() => {
      window.saved = [];
      new BroadcastChannel("openhighway-sync").onmessage = ({ data }) => { if (data.type === "project_saved") saved.push(data); };
    }""")

    # A clean window takes over the settings and the hash, so that both can save in turns.
    rename(other, "From other")
    store(other)
    expect(name).to_have_value("From other")
    message = page.evaluate("saved.at(-1)")
    assert message["projectPath"] == path and message["project"]["name"] == "From other"
    assert message["fileHash"] == server.hash(), message["fileHash"]
    for window, sibling, text in ((page, theirs, "A"), (other, name, "B"), (page, theirs, "C")):
        rename(window, text)
        store(window)
        expect(sibling).to_have_value(text)

    # Unsaved settings do not take over the hash until the user decides.
    rename(page, "Draft")
    before = server.hash()
    rename(other, "Saved first")
    store(other)
    notice = page.locator(".error.notice")
    expect(notice).to_contain_text("was saved in another window")
    calls.clear()
    page.keyboard.press("Control+s")
    click(dialog(page, title), "Cancel")
    assert expected() == [before] and server.disk()["name"] == "Saved first"
    kept = server.hash()
    click(notice, "Keep my settings")
    store(page)
    assert expected() == [before, kept] and server.disk()["name"] == "Draft"
    expect(theirs).to_have_value("Draft")

    rename(page, "Lost")
    rename(other, "Winner")
    store(other)
    click(notice, "Reload project")
    expect(name).to_have_value("Winner")
    rename(page, "Next")
    store(page)
    assert server.disk()["name"] == "Next"

    # Another program changes the file. Both windows still know only the older version.
    server.external(name="Git pull")
    rename(other, "Theirs")
    other.keyboard.press("Control+s")
    click(dialog(other, title), "Overwrite disk")
    expect(name).to_have_value("Theirs")
    rename(page, "Synced")
    store(page)
    assert server.disk()["name"] == "Synced"
    print("Windows share the hash of each save, and keep the old one while they have unsaved settings")


def detached(page, url):
    # Can delay the news of a save on its way to the main window.
    page.add_init_script("""
      const Channel = BroadcastChannel;
      window.BroadcastChannel = class extends Channel {
        set onmessage(handle) {
          super.onmessage = e => window.slow && /saved/.test(e.data.action?.type ?? e.data.type) ? setTimeout(handle, 700, e) : handle(e);
        }
      };
    """)
    server = begin(page, url)
    name = page.locator("#project-name")
    click(page, "Flow Config")
    child = popup(page, "Flow Config")
    inner = child.locator("#project-name")

    # Both windows save in turns, without a break in between.
    for window, field, sibling, text in ((child, inner, name, "One"), (child, inner, name, "Two"), (page, name, inner, "Three"),
                                         (child, inner, name, "Four"), (page, name, inner, "Five")):
        edit(field, sibling, text)
        before = server.hash()
        store(window)
        assert expected()[-1] == before and server.disk()["name"] == text
        expect(page.get_by_label("Unsaved project")).to_have_count(0)

    # The main window answers an edit before it hears of the save. Its older state must not come back.
    page.evaluate("slow = true")
    edit(inner, name, "Fast")
    store(child)
    fast = server.hash()
    edit(inner, name, "Faster")
    store(child)
    assert expected()[-1] == fast and server.disk()["name"] == "Faster"
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    page.evaluate("slow = false")

    # A reload in the detached window reaches the main window. Neither can then write back the older settings.
    inner.fill("Lost")
    server.external(name="Git pull", config=dict(clock_period_ns=4))
    child.keyboard.press("Control+s")
    ask = dialog(child, title)
    fit(child, 640)
    click(ask, "Reload from disk")
    expect(inner).to_have_value("Git pull")
    expect(name).to_have_value("Git pull")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    edit(name, inner, "On top")
    store(child)
    assert server.disk()["name"] == "On top" and server.disk()["config"] == dict(clock_period_ns=4)
    child.close()

    # A new window reads the file itself, but it shows the settings of the main window. Those are older than the file.
    name.fill("Mine")
    server.external(name="Second pull")
    theirs = server.files[path]
    child = popup(page, "Flow Config")
    expect(child.locator("#project-name")).to_have_value("Mine")
    child.locator("#project-name").focus()
    child.keyboard.press("Control+s")
    click(dialog(child, title), "Cancel")
    assert server.files[path] == theirs
    child.keyboard.press("Control+s")
    click(dialog(child, title), "Overwrite disk")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    name.fill("Last")
    store(page)
    assert server.disk()["name"] == "Last"
    child.close()
    print("Detached windows save with the hash of the settings that they show")


def created(page, url):
    server = Hashed(page)
    page.goto(url)
    click(page, "Create New Project")
    modal = page.get_by_role("dialog")
    modal.get_by_label("Project name").fill("New")
    modal.get_by_label("Project location").fill("designs")
    click(modal, "Create & Open")
    at = "designs/new.ohw"
    expect(page.locator(".file-button")).to_have_attribute("title", at)
    expect(page.locator("footer")).to_contain_text("Ready")
    first = server.hash(at)
    rename(page, "Created")
    store(page)
    assert expected() == [first] and server.disk(at)["name"] == "Created"

    # Save As binds the copy with its own hash, and does not check the old one.
    page.locator(".file-button").click()
    page.locator(".file-menu").get_by_role("button", name="Save As…").click()
    modal.get_by_label("New project path").fill("designs/copy.ohw")
    click(modal, "Save As")
    expect(page.locator(".file-button")).to_have_attribute("title", "designs/copy.ohw")
    assert "expected_file_hash" not in bodies("project/save-as")[-1]
    copy = server.hash("designs/copy.ohw")
    rename(page, "Copy")
    store(page)
    assert expected() == [first, copy] and server.disk("designs/copy.ohw")["name"] == "Copy"
    assert server.disk(at)["name"] == "Created"
    print("New projects and copies are saved with the hash of their own file")


def native(page, url):
    """The Tauri bridge, with a project outside of the workspace that read_workspace_file refuses."""
    at = "D:\\elsewhere\\mychip.ohw"
    server = Hashed(page)
    server.files[at] = server.files.pop(path)
    commands = []
    fixtures = dict(probe_hw=responses["/api/hw"], list_backends=responses["/api/backends"],
                    list_waveforms=[], list_workspace_tree=[], get_dynamic_power=None,
                    list_recent_projects=[dict(recent, path=at)], get_config_schema=responses["/api/schema/orfs"],
                    plan_flow=responses["/api/flow/plan"], preview_generated_config=dict(files={}), list_checkpoints=[],
                    list_sweeps=[], scan_rtl_project=responses["/api/rtl/scan"], analyze_diagnostics=dict(diagnostics=[]))

    def ipc(cmd, args):
        commands.append((cmd, args))
        if cmd == "open_project":
            return dict(value=server.opened(args["path"]))
        if cmd == "save_project":
            value, error = server.save(args, "expectedFileHash")
            return dict(error=error) if error else dict(value=value)
        if cmd == "read_workspace_file":
            return dict(error="'" + args["path"] + "' is outside of the workspace")
        return dict(value=fixtures.get(cmd))

    def change(name):
        value = dict(server.disk(at), name=name, updated_at="2026-07-01T00:00:00Z")
        server.files[at] = server.ohw(value)
        return server.files[at]

    def sent():
        return [args.get("expectedFileHash", missing) for cmd, args in commands if cmd == "save_project"]

    page.expose_function("ipc", ipc)
    page.add_init_script("""
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
      window.__TAURI_INTERNALS__ = {
        transformCallback() { return 1; },
        async invoke(cmd, args) {
          // Like the real bridge, this drops undefined arguments and rejects with a string.
          const { value, error } = await ipc(cmd, JSON.parse(JSON.stringify(args ?? {})));
          if (error) throw error;
          return value;
        }
      };
    """)
    page.goto(url.split("?")[0])
    page.locator(".recents button").click()
    expect(page.locator("footer")).to_contain_text("Tauri IPC")
    expect(page.locator(".file-button")).to_have_attribute("title", at)
    unsaved, name = page.get_by_label("Unsaved project"), page.locator("#project-name")

    chain = [server.hash(at)]
    for text in ("One", "Two"):
        rename(page, text)
        store(page)
        chain.append(server.hash(at))
    assert sent() == chain[:-1], sent()

    rename(page, "Mine")
    theirs = change("Git pull")
    page.keyboard.press("Control+s")
    ask = dialog(page, title)
    expect(ask).to_contain_text(at)
    click(ask, "Cancel")
    expect(unsaved).to_have_count(1)
    assert server.files[at] == theirs
    page.keyboard.press("Control+s")
    click(dialog(page, title), "Overwrite disk")
    expect(unsaved).to_have_count(0)
    assert server.disk(at)["name"] == "Mine"
    assert sent()[2:] == [chain[-1], chain[-1], missing], sent()

    rename(page, "Lost")
    change("Second pull")
    pulled = server.hash(at)
    page.keyboard.press("Control+s")
    click(dialog(page, title), "Reload from disk")
    expect(name).to_have_value("Second pull")
    rename(page, "On top")
    store(page)
    assert sent()[-1] == pulled and server.disk(at)["name"] == "On top"
    # The path matters only for the save itself. Nothing tried to read the file.
    assert not [args for cmd, args in commands if cmd == "read_workspace_file" and args["path"] == at]
    print("The desktop app finds conflicts outside of the workspace and offers the same choices")


def mock(page, url):
    page.goto(url.split("?")[0] + "?mode=mock")
    click(page, "File")
    page.locator(".file-menu").get_by_role("button", name="Open…").click()
    modal = page.get_by_role("dialog")
    modal.get_by_label("Project path").fill("picorv32.ohw")
    click(modal, "Open")
    expect(page.locator(".file-button")).to_have_attribute("title", "picorv32.ohw")
    name = page.locator("#project-name")
    for text in ("One", "Two"):
        rename(page, text)
        store(page)

    child = popup(page, "Flow Config")
    inner = child.locator("#project-name")
    expect(inner).to_have_value("Two")
    for window, field, sibling, text in ((child, inner, name, "Three"), (page, name, inner, "Four"), (child, inner, name, "Five")):
        edit(field, sibling, text)
        store(window)
        expect(page.get_by_label("Unsaved project")).to_have_count(0)
    child.close()

    # Write to the files of this window behind the app's back.
    theirs = json.dumps(dict(format_version=1, project=dict(project, name="Git pull")))
    page.evaluate("""content => {
      const channel = new BroadcastChannel("openhighway-sync");
      channel.postMessage({ type: "file_saved", path: "picorv32.ohw", content });
    }""", theirs)
    rename(page, "Mine")
    for choice in ("Cancel", "Overwrite disk"):
        page.keyboard.press("Control+s")
        click(dialog(page, title), choice)
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    rename(page, "Again")
    store(page)
    print("The mock follows the same rules, also in a detached window")


cases = (saves, autosaves, windows, detached, created, native, mock)

if __name__ == "__main__":
    wanted = sys.argv[1:]
    main([case for case in cases if not wanted or case.__name__ in wanted])
