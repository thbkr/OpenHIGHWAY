"""Run against the production bundle with python -B tests/v0911allclear_browser.py."""
import json
import sys

from playwright.sync_api import expect
from v033_browser import frame_probe, project, recent, responses, runs, sources
from v035_browser import click, fit
from v084_browser import started
from v085_browser import Disk, load, main
from v085ams_browser import Lab, chip, corner, record
from v090_browser import macro
from v100w2_browser import widths


def desktop(page, url):
    warning = "Documents is read-only. Using /Users/test/Library/Application Support/OpenHIGHWAY."
    design = dict(project, macros=[macro("core", "digital")])
    data = dict(probe_hw=responses["/api/hw"], list_backends=responses["/api/backends"],
                get_startup_warning=warning, list_recent_projects=[dict(recent, path="chip.ohw")],
                open_project=dict(path="chip.ohw", project=design, runs=[]),
                get_config_schema=responses["/api/schema/orfs"], plan_flow=responses["/api/flow/plan"],
                preview_generated_config=dict(files={}), list_workspace_tree=responses["/api/files/tree"],
                check_external_viewers=[], list_checkpoints=[], list_sweeps=[], list_auto_tunes=[], list_rtl_regressions=[], list_waveforms=[],
                validate_floorplan=dict(issues=[]), inspect_macro_lef=dict(macro_name="core", width_um=40, height_um=10, pins=[]),
                scan_rtl_project=dict(rtl_files=sources, testbench_files=[], sim_helper_files=[], package_files=[],
                                      top_parameters=[], detected_modules=[], macro_instances=[]),
                analyze_diagnostics=dict(diagnostics=[]))
    page.add_init_script("window.fixture = " + json.dumps(data) + """
      const handlers = [], events = {};
      window.commands = [];
      window.menu = cmd => handlers[events['openhighway://edit-' + cmd]]({payload: null});
      window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
      window.__TAURI_INTERNALS__ = {
        metadata: {currentWindow: {label: 'main'}, currentWebview: {label: 'main'}},
        transformCallback(fn) { return handlers.push(fn) - 1; },
        async invoke(cmd, args) {
          commands.push([cmd, args]);
          if (cmd === 'plugin:event|listen') return events[args.event] = args.handler;
          if (cmd === 'read_workspace_file') return {path: args.path, content: args.path.endsWith('.ohw')
            ? JSON.stringify(fixture.open_project) : 'module core; endmodule\\n// second'};
          if (cmd === 'plugin:dialog|open') return '/external/core.gds';
          if (cmd === 'import_files_to_workspace') {
            const dir = args.req.target_dir;
            return dir.includes('/views-') ? {imported_paths: [dir + '/core.gds'], skipped: []}
              : {imported_paths: [], skipped: ['core.gds already exists']};
          }
          if (cmd === 'delete_workspace_entry') return new Promise(resolve => {
            window.finishDeletion = () => resolve({deleted: true});
          });
          return fixture[cmd] ?? null;
        }
      };
    """)
    page.goto(url.split("?")[0])
    banner = page.locator(".startup-warning")
    expect(banner).to_contain_text(warning)
    page.locator(".recents button").click()
    expect(page.locator("footer")).to_contain_text("Tauri IPC")
    expect(banner).to_contain_text(warning)
    click(banner, "Dismiss")
    expect(banner).to_have_count(0)
    assert page.evaluate("commands.filter(([cmd]) => cmd === 'get_startup_warning').length") == 1

    click(page, "Sources")
    editor = page.locator(".cm-content")
    assert page.evaluate("""commands.filter(([cmd, a]) => cmd === 'plugin:event|listen' &&
      a.event.startsWith('openhighway://edit-')).map(([, a]) => a.target)""") == [
        dict(kind="WebviewWindow", label="main")] * 2
    editor.focus()
    page.keyboard.press("Control+Home")
    page.keyboard.press("Tab")
    line = page.locator(".cm-line").first
    original = "module core; endmodule"
    indented = line.text_content()
    assert indented != original and indented.lstrip() == original
    page.evaluate("menu('undo')")
    assert line.text_content() == original
    page.evaluate("menu('redo')")
    assert line.text_content() == indented
    page.keyboard.press("Alt+ArrowDown")
    expect(line).to_have_text("// second")
    page.evaluate("menu('undo')")
    assert line.text_content() == indented
    page.evaluate("menu('redo')")
    expect(line).to_have_text("// second")
    page.evaluate("menu('undo')")
    page.keyboard.press("End")
    page.keyboard.insert_text(" // typed")
    assert line.text_content() == indented + " // typed"
    page.evaluate("menu('undo')")
    assert line.text_content() == indented
    field = page.get_by_label("Filter files")
    field.focus()
    page.keyboard.insert_text("core")
    page.evaluate("menu('undo')")
    expect(field).to_have_value("")
    page.evaluate("menu('redo')")
    expect(field).to_have_value("core")
    click(page, "Sweep")
    sweep = page.get_by_label("Sweep name")
    sweep.fill("test")
    sweep.press_sequentially("1")
    click(page, "PPA & Timing")
    page.evaluate("menu('undo')")
    expect(sweep).to_have_value("test1")
    expect(field).to_have_value("core")
    assert line.text_content() == indented

    click(page, "Layout")
    click(page, "Floorplan Editor")
    edit = page.get_by_role("button", name="Edit views · core")
    edit.click()
    page.get_by_title("GDS layout", exact=True).click()
    gds = page.get_by_label("GDS layout")
    expect(gds).not_to_have_value("core.gds")
    path = gds.input_value()
    assert path.startswith("macros/core/views-") and path.endswith("/core.gds"), path
    click(page, "Update views")
    expect(edit).to_have_attribute("title", "core.lef\n" + path)
    page.evaluate("menu('undo')")
    expect(edit).to_have_attribute("title", "core.lef\ncore.gds")
    page.wait_for_function("commands.some(([cmd]) => cmd === 'delete_workspace_entry')")
    assert page.evaluate("commands.filter(([cmd]) => cmd === 'delete_workspace_entry').map(x => x[1])") == [
        dict(path=path.rsplit("/", 1)[0], recursive=True)]
    page.evaluate("menu('redo')")
    # Redo cannot point the manifest at deleted files while cleanup is outstanding.
    expect(edit).to_have_attribute("title", "core.lef\ncore.gds")
    page.evaluate("finishDeletion()")
    expect(edit).to_have_attribute("title", "core.lef\n" + path)
    assert page.evaluate("commands.filter(([cmd]) => cmd === 'import_files_to_workspace').length") == 3
    click(page, "I/O Padring")
    enable = page.get_by_label("Enable Full-Chip Padring")
    enable.check()
    enable.blur()
    page.evaluate("menu('undo')")
    expect(enable).not_to_be_checked()
    page.evaluate("menu('redo')")
    expect(enable).to_be_checked()
    click(page, "Add Pad")
    signal = page.get_by_label("Signal", exact=True)
    signal.click()
    page.evaluate("menu('undo')")
    expect(signal).to_have_count(0)
    page.evaluate("menu('redo')")
    expect(signal).to_be_visible()
    click(page, "PPA & Timing")
    page.evaluate("menu('undo')")
    expect(enable).to_be_checked()
    assert page.evaluate("commands.filter(([cmd]) => cmd === 'get_startup_warning').length") == 1
    print("Startup fallback, native history priority, hidden inputs, macro cleanup and padring passed")


def files(page, url):
    server = Disk(page)
    server.files[sources[0]] = "first\r\nsecond\nthird\r\nlast"
    order = [sources[2], sources[0]]
    responses["/api/rtl/import-filelist"] = dict(source_files=order, defines=["USE_TEST"], include_dirs=[], warnings=[])
    load(page, url)
    expect(page.locator(".startup-warning")).to_have_count(0)
    click(page, "Sources")
    expect(page.locator(".editor .strip")).to_contain_text("Mixed EOL")
    page.locator(".cm-content").focus()
    page.keyboard.press("Control+Home")
    page.keyboard.press("ArrowDown")
    page.keyboard.insert_text("inserted\n")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved file")).to_have_count(0)
    assert server.files[sources[0]] == "first\r\ninserted\r\nsecond\nthird\r\nlast", server.files
    click(page, "Import .f Filelist")
    dialog = page.get_by_role("dialog")
    dialog.get_by_placeholder("rtl/design.f").fill("sources/design.f")
    click(dialog, "Read")
    dialog.get_by_role("checkbox").check()
    click(dialog, "Apply Filelist")
    paths = page.locator(".compile-order .source-path")
    expect(paths).to_have_count(len(order))
    assert paths.evaluate_all("buttons => buttons.map(b => b.title)") == order
    click(page.locator(".settings-undo"), "Undo")
    expect(paths).to_have_count(len(sources))
    assert paths.evaluate_all("buttons => buttons.map(b => b.title)") == sources
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    widths(page)
    print("Mixed endings, filelist order, optional defines and undo passed")


def retina(page, url):
    page.add_init_script(frame_probe)
    Disk(page)
    page.set_viewport_size(dict(width=2800, height=850))
    load(page, url)
    click(page, "Layout")
    page.get_by_label("Stage checkpoint").select_option("3_place.def")
    canvas = page.get_by_label("Binary RGBA8 layout")
    page.wait_for_function("draws > 0")
    assert canvas.evaluate("c => c.clientWidth > 2048 && c.width === 4096")
    assert page.evaluate("framesSent.map(f => f.width_px)") == [4096]
    click(page, "Sources")
    click(page, "Layout")
    page.wait_for_timeout(300)
    assert page.evaluate("framesSent.length") == 1
    print("Retina width capped at 4096 with zero extra tab-switch frames")


def ellipsis(element, text):
    expect(element).to_have_attribute("title", text)
    assert element.evaluate("""e => {
      const style = getComputedStyle(e);
      return style.whiteSpace === 'nowrap' && style.textOverflow === 'ellipsis' &&
        style.overflow === 'hidden' && e.scrollWidth > e.clientWidth && e.clientWidth > 0;
    }""")


def status(page, url):
    server = Disk(page, history=[])
    load(page, url)
    click(page, "Run to GDSII")
    started(page, server)
    metrics = dict(runs[0]["metrics"], digital=dict(wns_ns=-1, drc_violations=101, antenna_violations=222),
                   extra=dict(whs_ns=-29.5, max_slew_violations=456, max_cap_violations=789))
    server.send(event="run_finished", record=dict(runs[0], run_id="live", metrics=metrics))
    summary = page.locator("footer .job-summary")
    expect(summary).to_contain_text("789 Capacitance violations")
    fit(page, 900)
    ellipsis(summary, summary.text_content())
    widths(page)
    print("Status bar keeps the complete violation tooltip")


def devices(page, url):
    instance = "m.xamp.xdifferential_pair." + "very_long_mosfet_name_" * 5
    Lab(page, chip(), [record("op", [corner("tt", 1.8)])])
    page.route("**/api/analog/op-report*", lambda r: r.fulfill(json=dict(
        corner="tt", available_corners=["tt"], devices=[dict(instance=instance, model="nfet",
        device_type="nmos", region="saturation")])))
    load(page, url)
    for width in (900, 1280, 1600):
        fit(page, width)
        label = page.locator(".ade-op .device-instance")
        expect(label).to_have_attribute("title", instance)
        expect(label).to_have_text(instance.split(".")[-1])
        assert label.evaluate("""e => {
          const style = getComputedStyle(e);
          return style.whiteSpace === 'normal' && style.overflowWrap === 'anywhere' &&
            style.textOverflow !== 'ellipsis' && e.scrollWidth <= e.clientWidth && e.scrollHeight <= e.clientHeight;
        }""")
    print("Device names fit wide and stacked tables with the full tooltip")


if __name__ == "__main__":
    cases = [desktop, files, status, devices]
    main([case for case in cases if len(sys.argv) == 1 or case.__name__ in sys.argv])
    if len(sys.argv) == 1 or "retina" in sys.argv:
        main([retina], device_scale_factor=2)
