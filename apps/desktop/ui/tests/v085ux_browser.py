"""Reports, logs, waveforms, sources and reruns in a time zone that is not UTC.

Run after npm run build: python -B tests/v085ux_browser.py.
"""
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect
from v033_browser import bodies, calls, responses, runs, sources
from v035_browser import click, fit, popup
from v070_browser import dist, probe
from v084_browser import dialog, show, started, type_in
from v085_browser import Disk, answer, main, sizes, start

context = dict(timezone_id="America/Los_Angeles", permissions=["clipboard-read", "clipboard-write"], accept_downloads=True)
rtl, other = sources[2], sources[1]
stub_report = dict(backend_id="orfs", critical_paths=[], hierarchy_area=[], sta_corners=[])


def record(i, **extra):
    digital = dict(runs[0]["metrics"]["digital"], total_power_mw=0.061 * i, wns_ns=0.1)
    return dict(runs[0], run_id=f"r{i}", label=f"Run {i}", started_at=f"2026-06-01T0{i}:30:00Z",
                metrics=dict(extra={}, analog_corners=[], digital=digital), **extra)


def reports(page, url):
    history = [record(1), record(2, report_snapshot_path="runs/r2/report.json"), record(3, target_node_id="synth")]
    asked = []

    def report(route):
        run = parse_qs(urlsplit(route.request.url).query).get("run_id", [None])[0]
        asked.append(run)
        power = dict(internal_mw=0.5, switching_mw=0.2, leakage_mw=0.00085, total_mw=1.24 if run else 0.061)
        corners = [dict(corner_name="archived" if run else "latest", passed=True, total_power_mw=0.00085)]
        route.fulfill(json=dict(stub_report, power=power, sta_corners=corners))

    server = start(page, url, history=history)
    page.context.route("**/api/project/mychip/report*", report)
    rows = page.locator(".comparison tbody tr")
    expect(rows).to_have_count(3)
    # Newest first. Powers below 1 mW keep their digits.
    expect(rows.nth(0)).to_contain_text("183 µW")
    expect(rows.nth(2)).to_contain_text("61 µW")

    # Arrow keys move between rows, Enter and Space open the run.
    rows.nth(0).focus()
    page.keyboard.press("ArrowDown")
    expect(rows.nth(1)).to_be_focused()
    assert rows.nth(1).evaluate("e => getComputedStyle(e).outlineStyle") == "solid"
    page.keyboard.press("Enter")
    expect(rows.nth(1)).to_have_attribute("aria-current", "true")
    click(page, "Design Report")
    panel, notice = page.locator(".workspace:visible"), page.locator(".pdk-notice.amber")
    expect(panel).to_contain_text("Run #2 · Archived report")
    expect(panel.locator(".power-report h3")).to_contain_text("1.24 mW")
    expect(notice).to_have_count(0)
    assert asked[-1] == "r2", asked

    click(page, "Run overview")
    rows.nth(1).focus()
    page.keyboard.press("ArrowDown")
    page.keyboard.press("ArrowDown")
    expect(rows.nth(2)).to_be_focused()
    page.keyboard.press("Space")
    expect(rows.nth(2)).to_have_attribute("aria-current", "true")
    click(page, "Design Report")
    expect(notice).to_contain_text("Showing latest project report — no archived report for Run #1")
    expect(panel.locator(".power-report h3")).to_contain_text("61 µW")
    assert asked[-1] is None, asked
    for width, height in sizes:
        fit(page, width, height)
    click(page, "Run overview")
    click(page, "PVT corners")
    expect(notice).to_be_visible()
    expect(page.locator(".comparison")).to_contain_text("latest")
    expect(page.locator(".comparison")).to_contain_text("850 nW")
    print("Historical reports, the fallback notice, keyboard rows and SI powers passed")


def partial_runs(page, url):
    responses["/api/project/mychip/checkpoints"].append(dict(node_id="finish", label="Final", gds_path="6_final.gds"))
    responses["/api/digital/tapeout-export"] = dict(zip_path="outputs/chip.zip", size_bytes=10, archive_sha256="a" * 64,
                                                    ready_for_tapeout=True, checklist=[], files=[], warnings=[])
    server = start(page, url, history=[record(1)])
    export, footer = page.get_by_role("button", name="Export Tapeout ZIP", exact=True), page.locator("footer")

    def pack(accept, count):
        export.first.click()
        box = dialog(page, "Tapeout package")
        text = box.inner_text()
        message = answer(page, accept, lambda: click(box, "Export Tapeout ZIP"), count)
        page.keyboard.press("Escape")
        return text, message

    # A complete, current run exports without a question.
    assert "stopped at" not in pack(True, 0)[0]
    assert len(bodies("digital/tapeout-export")) == 1

    # Runs up to one stage also start from the CLI.
    server.send(event="run_started", run_id="r2", graph=responses["/api/flow/plan"])
    expect(footer).to_contain_text("Running")
    server.send(event="run_finished", record=record(2, target_node_id="synth"))
    expect(footer).to_contain_text("Stage finished (synth)")
    expect(footer).not_to_contain_text("Flow finished")
    expect(page).to_have_title("Stage finished (synth) · MyChip — OpenHIGHWAY")
    text, message = pack(False, 1)
    assert "stopped at synth" in text and "stopped at synth" in message, (text, message)
    assert len(bodies("digital/tapeout-export")) == 1
    pack(True, 1)
    assert len(bodies("digital/tapeout-export")) == 2
    print("Partial runs are named by their stage and need a confirmation before tapeout")


def logs(page, url):
    server = start(page, url)
    click(page, "Run to GDSII")
    started(page, server)
    server.send(event="log_batch", run_id="live", lines=[
        dict(timestamp="2026-06-01T07:08:09.123Z", seq=1, severity="info", text="reading", node_id="synth"),
        dict(timestamp="2026-06-01T07:08:10Z", seq=2, severity="warning", text="slow corner", node_id="synth")])
    view = page.locator(".logs")
    expect(view).to_contain_text("slow corner")
    expect(view.locator("time")).to_have_text(["00:08:09", "00:08:10"])
    first, second = "2026-06-01 00:08:09 INFO [synth] reading\n", "2026-06-01 00:08:10 WARN [synth] slow corner\n"
    click(page, "Copy logs")
    expect(page.locator(".dock-head [role=status]")).to_have_text("Copied 2 lines")
    assert page.evaluate("navigator.clipboard.readText()") == first + second
    page.locator(".dock-head button").filter(has_text="Warnings").click()
    with page.expect_download() as saved:
        click(page, "Save log (.txt)")
    assert saved.value.suggested_filename == "live-warnings-log.txt", saved.value.suggested_filename
    assert Path(saved.value.path()).read_text() == second
    for width, height in sizes:
        fit(page, width, height)
    for width in (900, 640):
        fit(page, width)
    print("Local log times, Copy logs and Save log passed")


def waves(page, url):
    def signal(scope, name, width=1, kind="wire"):
        return dict(id=scope + "." + name, scope=scope, name=name, bit_width=width, domain="digital", kind=kind)

    signals = [signal("tb", "clk", kind="reg"), signal("tb", "rst_n", kind="reg"), signal("tb", "count[3:0]", 4),
               signal("tb.dut", "clk"), signal("tb.dut", "rst_n"), signal("tb.dut", "count", 4, "reg"), signal("tb.dut", "led_out"),
               signal("tb.dut", "state", 2, "reg"), signal("tb.dut.u_alu", "carry"), signal("tb.dut.u_alu", "sum", 4)]
    info = dict(document_id="outputs/test.vcd", format="vcd", signals=signals, x_bounds=[0, 100], x_unit="ns", x_axis_label="Time", x_is_log=False)
    responses["/api/waveform/info"] = info
    responses["/api/waveform/query"] = dict(document_id=info["document_id"], series=[], x_range=[0, 100])
    server = start(page, url)

    def traces():
        return page.locator(".trace-row .signal-name").evaluate_all("els => els.map(e => e.title)")

    def open_file():
        page.get_by_label("Waveform path").fill(info["document_id"])
        click(page.locator(".waveforms"), "Open")
        expect(page.locator(".trace-row").first).to_be_visible()

    click(page, "Waveforms")
    open_file()
    first = traces()
    leaves = [name.split(".")[-1].split("[")[0] for name in first]
    assert len(leaves) == len(set(leaves)), first
    assert {"tb.dut.count", "tb.dut.led_out"} <= set(first), first

    # A search covers modules other than the one that is selected.
    find, found = page.get_by_label("Find signals"), page.locator(".signal-list label")
    find.fill("u_alu.carry")
    expect(found).to_have_count(1)
    expect(found.first).to_contain_text("tb.dut.u_alu.carry")
    found.first.locator("input").check()
    find.fill("nothing like this")
    expect(page.locator(".signal-list")).to_contain_text("No matching signals in any module")
    find.fill("")
    page.get_by_label("Remove tb.dut.state").click(force=True)
    chosen = traces()
    assert "tb.dut.u_alu.carry" in chosen and "tb.dut.state" not in chosen, chosen
    for width, height in sizes:
        fit(page, width, height)

    def again():
        page.reload()
        expect(page.locator("footer")).to_contain_text("Ready")
        click(page, "Waveforms")

    again()
    expect(page.locator(".trace-row").first).to_be_visible()
    page.wait_for_timeout(150)
    assert traces() == chosen, (traces(), chosen)

    # A file that is gone is forgotten without an error.
    page.context.route("**/api/waveform/info*", lambda route: route.fulfill(status=404, json=dict(error="File not found")))
    again()
    expect(page.locator(".waveforms")).to_contain_text("Select a waveform")
    expect(page.locator(".waveforms [role=alert]")).to_have_count(0)
    assert page.evaluate("sessionStorage.getItem('openhighway.waveform.mychip')") is None
    print("Waveform session, search in all modules and default signals passed")


def files(page, url):
    server = start(page, url)
    click(page, "Sources")
    show(page, rtl)
    original, line = server.files[rtl], page.locator(".cm-line").first
    opened = page.locator(".editor .strip code").first

    def leave(choice):
        page.locator(f'.file-tree button[title="{other}"]').click()
        ask = dialog(page, "Unsaved file")
        expect(ask).to_contain_text(rtl)
        click(ask, choice)
        expect(page.locator("dialog[open]")).to_have_count(0)

    type_in(page, "// kept\n")
    leave("Cancel")
    expect(opened).to_have_text(rtl)
    expect(line).to_have_text("// kept")
    leave("Discard")
    expect(opened).to_have_text(other)
    assert server.files[rtl] == original
    show(page, rtl)
    type_in(page, "// saved\n")
    leave("Save & Switch")
    expect(opened).to_have_text(other)
    assert server.files[rtl] == "// saved\n" + original
    show(page, rtl)
    expect(line).to_have_text("// saved")

    # A conflict while saving keeps the file open.
    type_in(page, "// mine\n")
    server.files[rtl] = "// pulled\n"
    page.locator(f'.file-tree button[title="{other}"]').click()
    click(dialog(page, "Unsaved file"), "Save & Switch")
    click(dialog(page, "File changed on disk"), "Cancel")
    expect(opened).to_have_text(rtl)
    expect(line).to_have_text("// mine")
    page.locator(f'.file-tree button[title="{other}"]').click()
    click(dialog(page, "Unsaved file"), "Discard")
    show(page, rtl)

    # Coming back to the window follows a clean file and asks about a dirty one.
    focus = "window.dispatchEvent(new Event('focus'))"
    banner = page.locator(".error.notice")
    server.files[rtl] = "// vim\n"
    page.evaluate(focus)
    expect(line).to_have_text("// vim")
    expect(page.get_by_text("Reloaded external change")).to_be_visible()
    type_in(page, "// draft\n")
    server.files[rtl] = "// vim again\n"
    page.evaluate(focus)
    expect(banner).to_contain_text("File changed on disk")
    for width, height in sizes:
        fit(page, width, height)
    click(banner, "Keep mine")
    expect(banner).to_have_count(0)
    page.evaluate(focus)
    page.wait_for_timeout(120)
    expect(banner).to_have_count(0)
    expect(line).to_have_text("// draft")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved file")).to_have_count(0)
    assert server.files[rtl].startswith("// draft\n")

    # Returning to the tab checks as well, without a focus event of the window.
    type_in(page, "// more\n")
    click(page, "Flow Config")
    server.files[rtl] = "// from git\n"
    click(page, "Sources")
    click(banner, "Reload")
    expect(line).to_have_text("// from git")
    expect(page.get_by_label("Unsaved file")).to_have_count(0)
    print("Save & Switch, Discard, Cancel and external edits passed")


def rerun(page, url):
    missing = "OpenROAD-flow-scripts was not found. Set ORFS Location."
    responses["/api/diagnostics/analyze"] = dict(diagnostics=[
        dict(id="util", rule_id="utilization", severity="error", node_id="place", title="Too dense", summary="Lower it", quick_fixes=[
            dict(id="lower", label="Lower", description="", action=dict(kind="set_config", key="clock_period_ns", value=12, rerun_from_node="place"))]),
        dict(id="orfs", rule_id="missing_tool", severity="error", title="ORFS is missing", summary=missing, quick_fixes=[])])
    page.set_default_timeout(6000)
    server = Disk(page)
    responses["/api/schema/orfs"]["sections"].append(dict(id="tools", title="Tool Setup", fields=[
        dict(key="flow_home", label="ORFS Location", advanced=True, default_value="", field_type=dict(type="string"))]))
    page.goto(url)
    page.locator(".recents button").click()
    expect(page.locator("footer")).to_contain_text("Ready")
    dock = page.locator(".dock-head button").filter(has_text="Diagnostics")

    def attempt(i, target, *buttons):
        """Start a run with these buttons, check what it asks for and let it fail."""
        calls.clear()
        responses["/api/flow/run"] = dict(run_id=f"r{i}")
        for button in buttons:
            click(page, button)
        started(page, server, f"r{i}")
        expect(page.locator("dialog[open]")).to_have_count(0)
        sent = bodies("flow/run")[0]
        assert sent.get("target_node_id") == target, sent
        server.send(event="run_finished", record=dict(record(i, target_node_id=target), succeeded=False))
        expect(page.locator("footer")).to_contain_text("Run failed")
        dock.click()
        return sent["project"]

    # The full flow failed in place, so the fix runs the full flow again.
    attempt(3, None, "Run to GDSII")
    assert attempt(4, None, "Apply & run to GDSII", "Save & Run")["config"]["clock_period_ns"] == 12
    server.send(event="run_started", run_id="r5", graph=responses["/api/flow/plan"])
    server.send(event="run_finished", record=dict(record(5, target_node_id="synth"), succeeded=False))
    attempt(6, "synth", "Apply & run to synth")

    page.locator(".fix-list").get_by_role("button", name="Open ORFS Location setting").click()
    field = page.get_by_label("ORFS Location", exact=True)
    expect(field).to_be_focused()

    # Run in Docker saves the switch, checks again and then runs without another question.
    docker = dict(kind="docker", image="openroad/orfs", mounts=[])
    failed = dict(ready=False, issues=[dict(code="env.missing_tool_or_shell", severity="error", title="ORFS is missing", detail=missing,
        quick_fix=dict(id="docker", label="Run in Docker", description="", action=dict(kind="switch_target", target=docker)))])
    page.context.route("**/api/project/preflight", lambda route: route.fulfill(json=dict(ready=True, issues=[])
        if route.request.post_data_json["project"]["target"]["kind"] == "docker" else failed))
    click(page, "Run to GDSII")
    ask = dialog(page, "Preflight")
    expect(ask.get_by_role("button", name="Open ORFS Location setting")).to_be_visible()
    for width, height in sizes:
        fit(page, width, height)
    assert attempt(7, None, "Run in Docker")["target"] == docker
    assert server.disk()["target"] == docker
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    print("Fixes run the requested target again, and Run in Docker needs one click")


def nudge(page, url):
    page.goto(url.replace("mode=http", "mode=mock"))
    click(page, "Layout")
    click(page, "Floorplan Editor")
    page.get_by_label("LEF abstract").fill("macros/sram.lef")
    page.get_by_label("GDS layout").fill("macros/sram.gds")
    click(page, "+ Add Macro")
    click(page, "+ Place Instance")
    page.locator("[data-instance]").click()
    x, back = page.get_by_label("X (µm)", exact=True), page.locator(".undo-controls").get_by_title("Undo (Ctrl+Z)")
    begin = float(x.input_value())
    # Playwright sends repeated key events while a key stays down.
    for _ in range(12):
        page.keyboard.down("ArrowRight")
    page.keyboard.up("ArrowRight")
    expect(x).to_have_value(f"{begin + 12:g}")
    # A held key rotates once only.
    for _ in range(3):
        page.keyboard.down("r")
    page.keyboard.up("r")
    expect(page.locator(".fp-legend")).to_contain_text("· E")
    back.click()
    back.click()
    expect(x).to_have_value(f"{begin:g}")
    print("Holding an arrow key keeps moving the macro, and one Undo takes it back")


clipped = """() => [...document.querySelectorAll('header .picker select')].filter(s => s.ariaLabel !== 'Project').flatMap(s => {
  const style = getComputedStyle(s), text = document.createElement('span');
  text.style.cssText = `position:absolute;white-space:nowrap;font:${style.font}`;
  document.body.append(text);
  const room = s.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
  const options = s.ariaLabel === 'PDK' ? [s.selectedOptions[0]] : [...s.options];
  const long = options.filter(o => { text.textContent = o.text; return text.getBoundingClientRect().width > room + 0.5; });
  text.remove();
  return long.map(o => [s.ariaLabel, o.text]);
})"""


def visuals(page, url):
    page.goto(url.replace("mode=http", "mode=mock"))
    expect(page.locator(".thumbnail canvas")).to_be_visible()
    for target in ("local", "ssh_remote"):
        if target == "ssh_remote":
            page.get_by_label("Target", exact=True).select_option(target)
            box = page.locator("dialog[open]")
            for field in box.locator("input:enabled[required]").all():
                if not field.input_value():
                    field.fill("lab")
            click(box, "Apply target")
        for width, height in ((1280, 800), *sizes, (1600, 900), (1920, 1080)):
            fit(page, width, height)
            assert not page.evaluate(clipped), (target, width, page.evaluate(clipped))
    page.get_by_label("Target", exact=True).select_option("local")

    # Thirty layers, as in a real PDK.
    asset = "/assets/" + next((dist / "assets").glob("mockClient-*.js")).name
    page.evaluate(probe, asset)
    page.evaluate("""async path => {
      const { MockTransport } = await import(path);
      const describe = MockTransport.prototype.describeLayout;
      MockTransport.prototype.describeLayout = async function(id) {
        const info = await describe.call(this, id);
        return { ...info, layers: Array.from({ length: 30 }, (_, i) => info.layers[i] ??
          { ...info.layers[0], gds_layer: 100 + i, name: "met" + i + ".drawing" }) };
      };
    }""", asset)
    click(page, "Layout")
    page.wait_for_function("draws > 0")
    rows = page.locator(".layer-list > *")
    expect(rows).to_have_count(30)
    expect(page.get_by_label("Timing Paths", exact=False).first).not_to_be_checked()
    for (width, height), least in zip(sizes, (4, 6)):
        fit(page, width, height)
        shown = page.evaluate("""() => {
          const list = document.querySelector('.layer-list').getBoundingClientRect();
          return [...document.querySelectorAll('.layer-list > *')].filter(e => {
            const row = e.getBoundingClientRect();
            return row.top >= list.top - 1 && row.bottom <= Math.min(list.bottom, innerHeight) + 1;
          }).length;
        }""")
        assert shown >= least, (width, shown)
        rows.last.scroll_into_view_if_needed()
        expect(rows.last).to_be_in_viewport()

    # Overlay choices, the ruler and Inspect draw on their own canvas.
    page.wait_for_timeout(400)
    frames = page.evaluate("framesSent.length")
    paths = page.get_by_label("Timing Paths", exact=False).first
    paths.check()
    paths.uncheck()
    canvas = page.get_by_label("Binary RGBA8 layout").locator("visible=true")
    for tool in ("Ruler", "Inspect"):
        click(page, tool)
        canvas.click(position=dict(x=60, y=70))
        canvas.click(position=dict(x=160, y=130))
    page.get_by_label("Heatmap", exact=False).first.select_option(index=1)
    page.wait_for_timeout(300)
    assert page.evaluate("framesSent.length") == frames, "an overlay rendered the layout again"

    # Every tab, both halves of the split view and every detached window fit.
    tabs = ["Sources", "Flow Config", "PPA & Timing", "Layout", "Waveforms", "Sweep"]
    for name in tabs:
        click(page, name)
        for width, height in sizes:
            fit(page, width, height)
    click(page, "Split View")
    for name in tabs[:-1]:
        page.get_by_label("Right tab").select_option(name)
        for width, height in sizes:
            fit(page, width, height)
    click(page, "Split View")
    for name in tabs[:-1]:
        child = popup(page, name)
        for width, height in ((640, 720), *sizes):
            fit(child, width, height)
        child.close()
    print("Pickers, layers, overlays and 0px overflow in desktop, split and detached views passed")


cases = (reports, partial_runs, logs, waves, files, rerun, nudge, visuals)

if __name__ == "__main__":
    main(cases, **context)
