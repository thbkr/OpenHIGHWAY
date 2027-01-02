"""Run against the production bundle with python -B tests/v084polish_browser.py."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread

from playwright.sync_api import expect, sync_playwright
from v033_browser import frame_probe, project, responses, runs, serve, sources
from v035_browser import click, fit, popup
from v070_browser import dist
from v082_browser import mock_asset
from v084_browser import Server, show, started, type_in


def snapshots(page, url):
    snapshot = ".openhighway-work/mychip/snapshots/r1/6_final.gds"
    first = dict(runs[0], config_snapshot=dict(clock_period_ns=4), layout_snapshot_path=snapshot,
                 metrics=dict(runs[0]["metrics"], extra=dict(layout_document="current.gds")))
    second = dict(runs[1], sources_fingerprint="before", succeeded=False, target_node_id="place", config_snapshot=project["config"])
    responses["/api/project/open"].update(runs=[first, second])
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="before")
    responses["/api/schema/orfs"]["sections"] = [dict(id="timing", title="Timing", fields=[
        dict(key="clock_period_ns", label="Clock Period", default_value=10, advanced=True,
             field_type=dict(type="float", min=0.5, max=1000, step=0.5))])]
    responses["/api/diagnostics/analyze"] = dict(diagnostics=[dict(
        id="clock", rule_id="timing", severity="error", title="Timing", summary="Adjust clock",
        file_path=sources[0], line_number=1, quick_fixes=[dict(id="period", label="Set period",
        action=dict(kind="set_config", key="clock_period_ns", value=5))])])
    responses["/api/rtl/scan"] = dict(detected_modules=[], top_ports=[], top_parameters=[], inferred_clocks=[])
    page.context.route("**/api/**", serve)
    page.context.route_web_socket("**/api/events", lambda ws: None)
    page.context.add_init_script(frame_probe)
    page.goto(url + "?mode=http")
    page.locator(".recents button").click()
    expect(page.locator(".navigator")).to_contain_text("Partial (place)")
    expect(page.locator(".snapshot").first).to_contain_text("Partial (place)")
    expect(page.locator(".snapshot time")).to_have_count(2)
    expect(page.get_by_role("button", name="Export Tapeout ZIP")).to_be_disabled()
    fit(page, 1366, 768)
    assert page.get_by_label("PDK", exact=True).evaluate("""e => {
      const ctx = document.createElement("canvas").getContext("2d");
      ctx.font = getComputedStyle(e).font;
      return ctx.measureText(e.value).width + 14 <= e.clientWidth;
    }""")
    click(page, "View last successful run (#1)")
    click(page, "Layout")
    expect(page.locator(".document-id")).to_have_text(snapshot)
    expect(page.get_by_label("Run layout").locator("option").last).to_have_attribute("value", snapshot)
    click(page, "PPA & Timing")
    page.get_by_label("Sort runs").select_option("oldest")
    expect(page.locator(".snapshot").first).to_contain_text("clock_period_ns = 4")
    page.get_by_label("Filter runs").fill("#1")
    expect(page.locator(".snapshot")).to_have_count(1)
    responses["/api/project/fingerprint"] = dict(sources_fingerprint="after")
    click(page, "Restore Settings")
    expect(page.locator(".dash-head")).to_contain_text("Outdated")
    page.get_by_role("button", name="Diagnostics", exact=False).first.click()
    click(page, "Edit clock_period_ns")
    field = page.get_by_label("Clock Period", exact=True)
    expect(field).to_be_focused()
    expect(field).to_have_value("4")
    expect(page.get_by_label("Advanced")).to_be_checked()
    field.fill("2000")
    field.blur()
    expect(page.locator(".range-error")).to_contain_text("Allowed range: 0.5–1000")
    field.fill("3")
    assert float(page.get_by_label("Clock Period slider").input_value()) < 1.1
    page.locator("#project-name").fill("   ")
    expect(page.locator("#project-name")).to_have_attribute("aria-invalid", "true")
    page.locator("#project-name").fill("Test")
    page.locator("#design-top").fill("bad top")
    click(page, "PPA & Timing")
    click(page, "Edit Top Module")
    expect(page.locator("#design-top")).to_be_focused()
    page.locator("#design-top").fill("frontend_core")
    click(page, "Sources")
    page.get_by_placeholder("Filter files…").fill("TYpes_pkg")
    files = page.locator(".file-tree button")
    expect(files).to_have_count(1)
    files.click()
    expect(page.locator(".cm-content .source-error").first).to_have_attribute("title", "Adjust clock")
    page.get_by_title("New File", exact=True).click()
    expect(page.get_by_label("Workspace path")).to_have_value("sources/rtl/")
    expect(page.get_by_label("Add to Design Sources")).to_be_checked()
    click(page.locator("dialog"), "Cancel")
    print("Run snapshots, failure recovery, restore, diagnostic focus, range and inline errors passed")


def fingerprints(page, url):
    server = Server(page, project)
    current = dict(runs[-1], sources_fingerprint="original")
    responses["/api/project/open"].update(runs=[current])
    endpoint = "**/api/project/fingerprint"
    requests = []
    disk = "original"

    def fingerprint(route):
        assert route.request.method == "POST"
        requests.append(route.request.post_data_json)
        route.fulfill(json=dict(sources_fingerprint=disk))

    page.route(endpoint, fingerprint)
    page.goto(url + "?mode=http")
    with page.expect_response(endpoint):
        page.locator(".recents button").click()
    assert requests == [dict(project=project)]
    badge = page.locator(".navigator .progress").get_by_text("Outdated", exact=False)
    expect(badge).to_have_count(0)
    click(page, "Sources")
    show(page, sources[0])
    type_in(page, "// draft")
    page.wait_for_timeout(850)
    assert len(requests) == 1
    disk = "edited"
    with page.expect_response(endpoint):
        page.keyboard.press("Control+s")
    expect(badge).to_be_visible()
    disk = "original"
    with page.expect_response(endpoint):
        page.evaluate("window.dispatchEvent(new Event('focus'))")
    expect(badge).to_have_count(0)
    click(page, "Flow Config")
    page.locator("#design-top").fill("new_top")
    disk = "changed-settings"
    with page.expect_response(endpoint):
        page.evaluate("window.dispatchEvent(new Event('focus'))")
    assert requests[-1]["project"]["top_module"] == "new_top"
    with page.expect_response(endpoint):
        page.keyboard.press("Control+s")
    expect(badge).to_be_visible()
    click(page, "Run to GDSII")
    started(page, server)
    with page.expect_response(endpoint):
        server.send(event="run_finished", record=dict(current, run_id="live", sources_fingerprint=disk))
    expect(badge).to_have_count(0)
    # No comparison is possible for a pre-v0.8.4 run.
    server.send(event="run_started", run_id="legacy", graph=responses["/api/flow/plan"])
    server.send(event="run_finished", record=dict(current, run_id="legacy", sources_fingerprint=None))
    count = len(requests)
    page.wait_for_timeout(250)
    page.evaluate("window.dispatchEvent(new Event('focus'))")
    page.wait_for_timeout(350)
    assert len(requests) == count
    expect(badge).to_have_count(0)
    print("Fingerprints refreshed on open, file and project saves, focus and run completion. Drafts and legacy runs skipped.")


def examples(page, url):
    page.goto(url + "?mode=mock")
    page.locator(".file-button").click()
    expect(page.locator("#file-menu")).to_contain_text("Open Example Project…")
    click(page, "Project Manager")
    click(page, "Open Example Project…")
    dialog = page.locator("dialog")
    dialog.get_by_label("Destination directory").fill("examples/study")
    click(dialog, "Open Example Project")
    expect(page.locator(".onboarding")).to_be_visible()
    expect(page.locator(".dashboard .metric")).to_have_count(0)
    page.locator(".file-button").click()
    click(page, "Clean Build")
    dialog.get_by_label("Keep run history").uncheck()
    click(dialog, "Clean Build")
    expect(dialog).to_contain_text("History removed")
    click(dialog, "Close")
    expect(page.get_by_role("button", name="Run LEC")).to_be_disabled()
    fit(page, 1366, 768)
    page.get_by_label("Target", exact=True).select_option("ssh_remote")
    dialog.get_by_label("Host").fill("example.org")
    click(dialog, "Test SSH Connection")
    expect(dialog.get_by_role("status")).to_be_visible()
    click(dialog, "Cancel")
    click(page, "Edit execution target")
    dialog.get_by_label("Mounts").fill("broken")
    click(dialog, "Apply target")
    expect(dialog.get_by_role("status")).to_contain_text("Invalid mount")
    click(dialog, "Cancel")
    click(page, "Sweep")
    page.get_by_label("clock_period_ns values").fill("8, 8.0, 10")
    expect(page.locator(".sweep")).to_contain_text("Duplicate values removed")
    expect(page.get_by_label("Parameter 1").locator("option").first).to_contain_text("Clock Period")
    click(page, "Auto-Tune")
    expect(page.locator(".tuner")).to_contain_text("Clock Period, Core Utilization")
    page.get_by_label("Lock Clock Period").check()
    expect(page.locator(".tuner")).to_contain_text("Default knobs · Core Utilization")
    print("Isolated examples, signoff prerequisites, SSH, Docker, sweep and clock lock passed")


def pickers(page, url):
    page.goto(url + "?mode=mock")
    expect(page.locator(".thumbnail canvas")).to_be_visible()
    page.evaluate("""async asset => {
      const proto = (await import(asset)).MockTransport.prototype;
      const schema = proto.getConfigSchema;
      proto.getConfigSchema = async function(id) {
        const s = await schema.call(this, id);
        s.sections[0].fields.push({key:'ADDITIONAL_LIBS',label:'Libraries',default_value:[],
          field_type:{ type:'file_list',extensions:['lib','lib.gz']}});
        return s;
      };
      window.picks = [];
      proto.pickImportPaths = async (dir, options) => {
        window.picks.push(options);
        return window.files;
      };
      proto.deepScanRtl = async () => ({ report: {top_ports:[{name:"sample_bus",direction:"output",width:8}]} });
    }""", mock_asset)
    page.locator(".file-button").click()
    click(page, "Project Manager")
    click(page, "Create New Project")
    form = page.locator(".create-project")
    form.get_by_label("Domain").select_option("mixed_signal")
    form.get_by_label("Backend").select_option("orfs")
    form.get_by_label("Project name").fill("Mixed")
    form.get_by_label("Project location").fill("designs/mixed")
    click(form, "Create & Open")
    click(page, "Flow Config")
    page.get_by_label("Advanced").check()
    def pick(title, paths):
        page.evaluate("paths => window.files = paths", paths)
        page.locator('.file-browse[title="' + title + '"]:visible').click()
        return page.evaluate("window.picks.at(-1)")
    assert pick("Custom SDC File", ["constraints/x.sdc"])["multiple"] is False
    expect(page.get_by_label("Custom SDC File")).to_have_value("constraints/x.sdc")
    assert pick("Libraries", ["macros/a.lib", "macros/b.lib.gz"])["multiple"]
    expect(page.get_by_label("Libraries")).to_have_value("macros/a.lib\nmacros/b.lib.gz")
    fit(page, 1366, 768)
    click(page, "Layout")
    pick("Layout", ["layouts/opamp_top.gds"])
    expect(page.get_by_label("Workspace artifact path")).to_have_value("layouts/opamp_top.gds")
    click(page, "Floorplan Editor")
    pick("LEF abstract", ["macros/sram.lef"])
    pick("GDS layout", ["macros/sram.gds"])
    pick("Liberty", ["macros/sram.lib.gz"])
    expect(page.get_by_label("LEF abstract")).to_have_value("macros/sram.lef")
    click(page, "Hard Macro Packager")
    pick("Layout file", ["layouts/opamp_top.gds"])
    expect(page.get_by_label("Layout file")).to_have_value("layouts/opamp_top.gds")
    page.keyboard.press("Escape")
    click(page, "Waveforms")
    pick("Waveform", ["signals/test.vcd"])
    expect(page.get_by_label("Waveform path")).to_have_value("signals/test.vcd")
    click(page, "Co-Simulation")
    pick("Analog Netlist", ["sources/ota.sp"])
    pick("Digital Sources", ["sources/logic.sv", "sources/top.v"])
    port = page.get_by_label("Port", exact=True)
    page.wait_for_function("document.querySelector('.cosim datalist option[value=sample_bus]')")
    port.fill("sample_bus")
    expect(page.locator(".cosim").get_by_label("Width")).to_have_value("8")
    expect(page.locator(".cosim").get_by_label("Direction")).to_have_value("digital_to_analog")
    fit(page, 1366, 768)
    click(page, "Split View")
    expect(page.locator(".tab-pair[data-side]")).to_have_count(2)
    fit(page, 1366, 768)
    child = popup(page, "Flow Config")
    expect(child.locator(".config")).to_be_visible()
    fit(child, 520, 768)
    child.close()
    print("Six picker areas, bridge autocomplete and desktop/split/detached overflow passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (snapshots, fingerprints, examples, pickers):
            page = browser.new_page(viewport={"width": 1366, "height": 768})
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            case(page, f"http://127.0.0.1:{server.server_port}/")
            assert not errors, errors
            page.context.close()
        browser.close()
        server.shutdown()
