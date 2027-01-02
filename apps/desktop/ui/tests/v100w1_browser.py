"""Run after npm run build with python -B tests/v100w1_browser.py."""
import json

from playwright.sync_api import expect
from v033_browser import bodies, responses, stamp
from v035_browser import click, fit, popup
from v084_browser import show, started, type_in
from v085_browser import Disk, load, main, rtl, start
from v090tools_browser import change
from v092_browser import PowerDisk, result


def deferred(page):
    page.add_init_script("""
      window.prompts = [];
      window.confirm = message => new Promise(resolve => prompts.push({message, resolve}));
      window.reply = value => prompts.shift().resolve(value);
    """)


def prompt(page, *names):
    page.wait_for_function("prompts.length === 1")
    message = page.evaluate("prompts[0].message")
    for name in names:
        assert name in message, message


def unload_blocked(page):
    return page.evaluate("!dispatchEvent(new Event('beforeunload', { cancelable: true }))")


def reset(page, url):
    deferred(page)
    start(page, url)
    click(page, "Flow Config")
    clock = page.get_by_label("Clock Period", exact=True)
    clock.fill("33")
    clock.press("Tab")
    expect(page.get_by_label("Unsaved project")).to_be_visible()
    assert unload_blocked(page)
    click(page, "Reset defaults")
    click(page, "Reset defaults")
    prompt(page, "defaults")
    expect(clock).to_have_value("33")
    page.evaluate("reply(false)")
    expect(clock).to_have_value("33")
    click(page, "Reset defaults")
    prompt(page, "defaults")
    expect(clock).to_have_value("33")
    page.evaluate("reply(true)")
    expect(clock).not_to_have_value("33")
    print("Async reset blocks duplicate clicks, respects Cancel and waits for approval")


def cancel_flow(page, url):
    deferred(page)
    server = start(page, url)
    click(page, "Run to GDSII")
    started(page, server)
    assert unload_blocked(page)
    click(page, "Cancel")
    prompt(page, "running flow")
    assert not bodies("flow/cancel")
    page.evaluate("reply(false)")
    expect(page.get_by_role("button", name="Cancel", exact=True)).to_be_enabled()
    click(page, "Cancel")
    prompt(page, "running flow")
    assert not bodies("flow/cancel")
    with page.expect_response("**/api/flow/cancel"):
        page.evaluate("reply(true)")
    assert len(bodies("flow/cancel")) == 1
    print("The running flow is cancelled exactly once after approval")


def jobs(page, url):
    deferred(page)
    server = start(page, url)
    active = dict(project_id="mychip", started_at=stamp, completed=False, cancelled=False)
    server.send(event="sweep_updated", sweep=dict(active, sweep_id="s", points=[], parameters=[]))
    server.send(event="regression_updated", run=dict(active, reg_id="r", completed_tests=2, total_tests=5, results=[], tests=[]))
    server.send(event="monte_carlo_updated", run=dict(active, mc_id="m", completed_trials=1, total_trials=3))
    server.send(event="auto_tune_updated", run=dict(active, tune_id="t", trials=[], max_trials=4))
    names = ["Sweeping", "Regression", "Monte Carlo", "Auto-Tuning"]
    footer = page.locator("footer")
    for name in names:
        expect(footer).to_contain_text(name)
    assert unload_blocked(page)
    page.locator(".file-button").click()
    click(page, "Open…")
    modal = page.get_by_role("dialog")
    modal.get_by_label("Project path (.ohw or .json)").fill("other.ohw")
    click(modal, "Open")
    prompt(page, *names)
    page.evaluate("reply(false)")
    expect(modal).to_be_visible()
    click(modal, "Cancel")
    page.locator(".file-button").click()
    click(page, "Create New Project")
    modal.get_by_label("Project name").fill("New")
    modal.get_by_label("Project location").fill("designs")
    click(modal, "Create & Open")
    prompt(page, *names)
    page.evaluate("reply(false)")
    expect(modal).to_be_visible()
    assert not bodies("project/create")
    page.keyboard.press("Escape")
    prompt(page, "Discard")
    page.evaluate("reply(true)")
    expect(modal).to_have_count(0)
    for decision in (False, True):
        page.locator(".file-button").click()
        click(page, "Project Manager")
        prompt(page, *names)
        expect(footer).to_contain_text("Regression")
        page.evaluate("reply(" + json.dumps(decision) + ")")
    expect(page.locator(".manager")).to_be_visible()
    print("Four active jobs guard Open, Create & Open, Project Manager and beforeunload")


def lec(page, url):
    deferred(page)
    start(page, url)
    pending = []
    page.route("**/api/digital/lec", lambda route: pending.append(route))
    card = page.locator(".lec")
    with page.expect_request("**/api/digital/lec"):
        click(card, "Run LEC")
    expect(page.locator("footer")).to_contain_text("Equivalence check running")
    page.locator(".file-button").click()
    click(page, "Project Manager")
    prompt(page, "LEC")
    page.evaluate("reply(false)")
    expect(page.locator("footer")).to_contain_text("Equivalence check running")
    pending.pop().fulfill(json=dict(passed=True, engine="eqy", target_stage="post_synth", netlist_path="chip.v",
                                    checked_points=31, unproven_points=0, duration_ms=25, detail="Proven"))
    expect(card).to_contain_text("Pass")
    print("LEC stays visible after cancelling a project switch")


def power(page, url):
    deferred(page)
    server = PowerDisk(page)
    load(page, url)
    server.hold = True
    card = page.locator(".dynamic-power")
    card.get_by_label("Activity file").fill("sim/top.saif")
    click(card, "Run Dynamic Power")
    expect(page.locator("footer")).to_contain_text("Dynamic power running")
    expect(page.get_by_label("Backend", exact=True)).to_be_disabled()
    page.locator(".file-button").click()
    click(page, "Project Manager")
    prompt(page, "Dynamic Power")
    page.evaluate("reply(false)")
    expect(page.locator("footer")).to_contain_text("Dynamic power running")
    server.pending.fulfill(json=result)
    expect(card).to_contain_text("Toggle Coverage")
    print("Dynamic Power warns on project switch and continues on cancellation")


def line_endings(page, url):
    deferred(page)
    server = Disk(page)
    server.files[rtl] = "module m;\r\nendmodule\r\n"
    load(page, url)
    click(page, "Sources")
    show(page, rtl)
    editor = page.locator(".cm-content")
    footer = page.locator("footer")
    expect(editor).to_contain_text("module m;")
    for name in ("one", "two"):
        expect(footer).not_to_contain_text("Unsaved source")
        assert not unload_blocked(page)
        server.files[rtl] = f"module {name};\r\nendmodule\r\n"
        change(server, rtl)
        expect(editor).to_contain_text(f"module {name};")
        expect(page.get_by_label("Unsaved file")).to_have_count(0)
    for width in (900, 1280, 1600):
        fit(page, width)
    expect(footer).not_to_contain_text("Unsaved source")
    type_in(page, "// local\n")
    expect(footer).to_contain_text("Unsaved source")
    assert unload_blocked(page)
    page.locator(".file-button").click()
    click(page, "Project Manager")
    prompt(page, "unsaved source")
    page.evaluate("reply(false)")
    expect(editor).to_contain_text("// local")
    page.keyboard.press("Control+s")
    expect(footer).not_to_contain_text("Unsaved source")
    assert server.files[rtl] == "// local\r\nmodule two;\r\nendmodule\r\n"
    assert not unload_blocked(page)
    print("CRLF open, repeated watcher reloads, unsaved edits and byte-exact save with 0px overflow at all widths")


def detached_edits(page, url):
    start(page, url)
    click(page, "Sources")
    show(page, rtl)
    child = popup(page, "Sources")
    show(child, rtl)
    type_in(child, "// draft\n")
    expect(child.get_by_label("Unsaved file")).to_be_visible()
    page.wait_for_function("!dispatchEvent(new Event('beforeunload', { cancelable: true }))")
    child.once("dialog", lambda dialog: dialog.dismiss())
    click(child, "Dock back")
    expect(child.get_by_label("Unsaved file")).to_be_visible()
    child.once("dialog", lambda dialog: dialog.accept())
    with child.expect_event("close"):
        click(child, "Dock back")
    page.wait_for_function("dispatchEvent(new Event('beforeunload', { cancelable: true }))")
    print("Dock cancellation keeps the draft and an approved dock clears the main window warning")


def native_bridge(page):
    fixtures = dict(probe_hw=responses["/api/hw"], list_backends=responses["/api/backends"],
                    list_recent_projects=responses["/api/project/recent"], open_project=responses["/api/project/open"],
                    get_config_schema=responses["/api/schema/orfs"], plan_flow=responses["/api/flow/plan"],
                    preview_generated_config=dict(files={}), list_checkpoints=[], list_sweeps=[], list_waveforms=[],
                    list_workspace_tree=[], scan_rtl_project=dict(rtl_files=[], detected_modules=[], top_parameters=[]),
                    list_rtl_regressions=[], list_auto_tunes=[], get_run_logs=[], analyze_diagnostics=dict(diagnostics=[]))
    page.add_init_script("window.fixture = " + json.dumps(fixtures) + """
      window.destroyed = 0;
      window.listeners = {};
      window.quitCount = 0;
      window.prompts = [];
      window.reply = answer => prompts.shift().resolve(answer);
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
      window.__TAURI_INTERNALS__ = {
        metadata: {currentWindow: {label: location.search.includes('detached=logs') ? 'panel-logs' : 'main'}},
        transformCallback(fn) { return fn; },
        async invoke(cmd, args) {
          if (cmd === 'plugin:event|listen') listeners[args.event] = args.handler;
          if (cmd === 'confirm_app_quit') quitCount++;
          if (cmd === 'plugin:event|listen' && args.event === 'tauri://close-requested')
            window.requestClose = () => args.handler({event: args.event, id: 1});
          if (cmd === 'plugin:window|destroy') destroyed++;
          if (cmd === 'plugin:window|hide' || cmd === 'plugin:window|close') {
            events.push([cmd, args.label, document.querySelector('.panel-bar').offsetWidth, performance.now()]);
            if (cmd === 'plugin:window|hide') throw Error('hide denied');
          }
          if (cmd === 'plugin:dialog|message')
            return new Promise(resolve => prompts.push({message: args.message, resolve}));
          return fixture[cmd] ?? null;
        }
      };
    """)


def native_close(page, url):
    native_bridge(page)
    page.goto(url)
    page.locator(".recents button").click()
    page.wait_for_function("typeof requestClose === 'function'")
    click(page, "Flow Config")
    page.locator("#project-name").fill("Changed")
    expect(page.get_by_label("Unsaved project")).to_be_visible()
    page.evaluate("void requestClose(); void requestClose()")
    prompt(page, "unsaved project")
    assert page.evaluate("destroyed") == 0
    page.evaluate("reply('Cancel')")
    assert page.evaluate("destroyed") == 0
    page.evaluate("void requestClose()")
    prompt(page, "unsaved project")
    page.evaluate("reply('Ok')")
    page.wait_for_function("destroyed === 1")
    print("Tauri close events prevent re-entry, respect Cancel and destroy once after Ok")


def native_dock(page, url):
    native_bridge(page)
    page.goto(url + "&detached=logs&projectId=mychip&projectPath=mychip.ohw")
    expect(page.locator(".logs")).to_be_visible()
    page.evaluate("""() => {
      window.events = [];
      window.channel = new BroadcastChannel('openhighway-sync');
      channel.onmessage = ({data}) => { if (data.action?.type === 'dock') events.push(['dock', data.action.panel]); };
      window.start = performance.now();
      const button = document.querySelector('.panel-bar button');
      button.click();
      button.click();
    }""")
    page.wait_for_function("events.some(e => e[0] === 'plugin:window|close')")
    dock, hide, close = page.evaluate("events")
    assert dock == ["dock", "logs"]
    assert hide[:3] == ["plugin:window|hide", "panel-logs", 0]
    assert close[:3] == ["plugin:window|close", "panel-logs", 0]
    assert hide[3] - page.evaluate("start") >= 50
    print("Tauri dock back quiesces before hide, waits at least 50 ms and closes once")


if __name__ == "__main__":
    main((reset, cancel_flow, jobs, lec, power, line_endings, detached_edits, native_close, native_dock))
