"""Run against the production bundle with python -B tests/v060_browser.py."""
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from shutil import which
from threading import Thread

from playwright.sync_api import sync_playwright, expect
from v033_browser import bodies, helper, project, responses, serve, stamp, tb
from v035_browser import click, fit, popup


def widths(page, sizes=(900, 1280, 1600)):
    for width in sizes:
        fit(page, width)
        overflow = page.evaluate("""() => [...document.querySelectorAll(
          '.digital-summary,.digital-row,.digital-table,dialog,.tapeout,.lec,.report,.regression,.tb-list,.coverage-bars'
        )].filter(el => el.clientWidth && el.scrollWidth > el.clientWidth)
          .map(el => [el.className, el.scrollWidth - el.clientWidth])""")
        assert not overflow, (width, overflow)
        clipped = page.evaluate("""() => [...document.querySelectorAll('.regression .panel,.lec')]
          .filter(el => el.clientHeight && el.scrollHeight > el.clientHeight)
          .map(el => [el.className, el.scrollHeight - el.clientHeight])""")
        assert not clipped, (width, clipped)


def digital(page, url):
    page.goto(url + "?mode=mock")
    card = page.locator(".lec")
    click(card, "Run LEC")
    expect(card.get_by_role("status")).to_contain_text("golden RTL")
    expect(page.locator(".logs")).to_contain_text("golden RTL")
    click(card, "Cancel")
    expect(card.get_by_role("status")).to_have_text("Cancelled")
    expect(card.get_by_role("alert")).to_have_count(0)
    child = popup(page, "PPA & Timing")
    child.get_by_label("LEC stage").select_option("post_pnr")
    click(child, "Run LEC")
    expect(card).to_contain_text("yosys_equiv")
    expect(card).to_contain_text("1 unproven")
    expect(child.get_by_role("table", name="LEC mismatches")).to_contain_text("mem_valid")
    widths(child, (560, 1280))
    child.close()
    click(card, "Open LEC Report")
    expect(page.locator(".cm-content")).to_contain_text("Reset value differs")
    click(page, "PPA & Timing")
    page.get_by_label("LEC stage").select_option("post_synth")
    click(card, "Run LEC")
    expect(card).to_contain_text("eqy")
    expect(card).to_contain_text("0 unproven")
    click(page, "Split View")
    widths(page)
    click(page, "Design Report")
    report = page.locator(".report")
    expect(report.get_by_role("table", name="Multi-Corner STA").locator("tbody tr")).to_have_count(3)
    ir = report.get_by_role("table", name="Static IR Drop (PSM)")
    expect(ir.locator("tr").filter(has_text="5%").locator(".green")).to_have_text("Pass")
    expect(ir.locator("tr").filter(has_text="6%").locator(".red")).to_have_text("Fail")
    expect(report.get_by_role("table", name="Critical Timing Paths").locator("tbody tr").first).to_contain_text("max_ss_100C")
    widths(page)
    click(page, "Split View")
    widths(page)
    click(page, "Run overview")
    click(page, "Export Tapeout ZIP")
    modal = page.get_by_role("dialog")
    modal.get_by_label("Include Frozen Sources").uncheck()
    modal.get_by_label("Output path").fill("outputs/chip.zip")
    click(modal, "Export Tapeout ZIP")
    expect(modal).to_contain_text("Signoff Issues Found")
    expect(modal).to_contain_text("outputs/chip.zip")
    expect(modal.get_by_role("table", name="Signoff Checklist").locator("tbody tr")).to_have_count(7)
    files = modal.get_by_role("table", name="Archived files")
    expect(files).not_to_contain_text("sources/")
    expect(files).to_contain_text("reports/lec.rpt")
    assert len(files.locator("code").first.get_attribute("title")) == 64
    click(modal, "Reveal ZIP in File Manager")
    expect(modal).to_contain_text("Mock reveal complete")
    widths(page)
    click(modal, "Close")
    print("LEC progress, cancel, both engines, report, STA/IR and tapeout passed")

    click(page, "Waveforms")
    click(page, "Regression & Coverage")
    panel = page.locator(".regression")
    expect(panel.locator(".tb-list input:checked")).to_have_count(2)
    panel.get_by_label("Parallel Jobs").fill("1")
    panel.get_by_label("Collect Coverage").check()
    click(panel, "Run Regression")
    expect(panel).to_contain_text("0 / 2 completed")
    click(panel, "Cancel")
    expect(panel).to_contain_text("Cancelled")
    # Observe every transition, including snapshots shorter than the assertion polling interval.
    panel.evaluate("""panel => {
      window.progressUpdates = [];
      const observer = new MutationObserver(() => {
        const text = panel.querySelector('[role=status]')?.textContent;
        if (text) window.progressUpdates.push(text);
        if (text === '2 / 2 completed') observer.disconnect();
      });
      observer.observe(panel, {childList: true, characterData: true, subtree: true});
    }""")
    click(panel, "Run Regression")
    expect(panel).to_contain_text("2 / 2 completed")
    assert "1 / 2 completed" in page.evaluate("progressUpdates")
    expect(panel.get_by_role("progressbar")).to_have_count(2)
    history = panel.get_by_label("Regression history")
    assert history.locator("option").evaluate_all("options => options.length === 2 && options.every(o => o.text.includes(o.value))")
    history.select_option(index=1)
    expect(panel).to_contain_text("Cancelled")
    history.select_option(index=0)
    click(page, "Split View")
    widths(page)
    click(page, "Split View")
    widths(page)
    panel.get_by_role("button", name="Open Waveform").first.click()
    expect(page.get_by_label("Waveform path")).to_have_value(page.get_by_label("Waveform", exact=True).input_value())
    assert "/tb_0.vcd" in page.get_by_label("Waveform path").input_value()
    expect(page.locator(".wave-grid")).to_be_visible()
    click(page, "Regression & Coverage")
    expect(panel.get_by_label("Collect Coverage")).to_be_checked()
    expect(panel.get_by_label("Parallel Jobs")).to_have_value("1")
    panel.locator(".uncovered button").first.click()
    expect(page.locator(".editor .strip")).to_contain_text("picorv32.v")
    expect(page.locator(".cm-activeLine")).to_contain_text("mem_addr <= mem_addr")
    click(page, "Waveforms")
    child = popup(page, "Waveforms")
    expect(child.locator(".wave-grid")).to_be_visible()
    expect(child.locator(".waveforms [role=alert]")).to_have_count(0)
    click(child, "Regression & Coverage")
    child.get_by_label("Collect Coverage").check()
    click(child, "Run Regression")
    expect(child.locator(".regression")).to_contain_text("Code Coverage")
    widths(child, (560, 1280))
    child.close()
    page.get_by_label("Project", exact=True).select_option("demo-counter")
    click(page, "Export Tapeout ZIP")
    click(modal, "Export Tapeout ZIP")
    expect(modal).to_contain_text("Ready for Tapeout")
    print("Regression, history, waveform, CodeMirror jump, ready banner and 0px overflow passed")


def http(page, url):
    sockets = []
    chip = dict(project, domain="mixed_signal")
    run = dict(reg_id="restored", project_id=chip["id"], started_at=stamp, collect_coverage=False,
               total_tests=1, completed_tests=0, passed_tests=0, failed_tests=0, cancelled=False, completed=False,
               results=[dict(index=0, testbench_file=tb, simulator_used="iverilog", status="running")])
    responses.update({
        "/api/project/open": dict(responses["/api/project/open"], project=chip),
        "/api/project/mychip/report": dict(project_id=chip["id"], backend_id="orfs", hierarchy_area=[],
            critical_paths=[dict(rank=1, path_type="setup", startpoint="clk", endpoint="data", slack_ns=0)]),
        "/api/rtl/regression": [run],
        "/api/rtl/regression/start": dict(run, reg_id="started"),
    })
    page.route("**/api/**", serve)
    page.route_web_socket("**/api/events", lambda ws: sockets.append(ws))
    page.goto(url + "?mode=http")
    page.locator(".recents button").click()
    expect(page.locator(".lec")).to_contain_text("Run LEC")
    click(page, "Design Report")
    expect(page.locator(".report")).to_contain_text("No timing corners reported")
    expect(page.locator(".report")).to_contain_text("No power grid report")
    expect(page.get_by_role("columnheader", name="Corner")).to_have_count(0)
    click(page, "Waveforms")
    click(page, "Regression & Coverage")
    panel = page.locator(".regression")
    expect(panel).to_contain_text("0 / 1 completed")
    expect(panel.locator(".tb-list input:checked")).to_have_count(1)
    finished = dict(run, completed=True, completed_tests=1, failed_tests=1,
                    results=[dict(run["results"][0], status="failed", duration_ms=14, error="Reset assertion failed")])
    sockets[-1].send(json.dumps(dict(event="regression_updated", run=dict(finished, project_id="unrelated", reg_id="foreign"))))
    sockets[-1].send(json.dumps(dict(event="regression_updated", run=finished)))
    expect(panel).to_contain_text("Reset assertion failed")
    expect(panel).to_contain_text("14 ms")
    expect(panel.get_by_label("Regression history").locator("option")).to_have_count(1)
    page.get_by_label("Parallel Jobs").fill("17")
    expect(panel.get_by_role("button", name="Run Regression")).to_be_disabled()
    page.get_by_label("Parallel Jobs").fill("3")
    click(panel, "Run Regression")
    expect(panel).to_contain_text("0 / 1 completed")
    req = bodies("rtl/regression/start")[-1]
    assert req["max_parallel"] == 3 and not req["collect_coverage"]
    assert req["tests"][0]["testbench_file"] == tb and req["tests"][0]["extra_sources"] == [helper]
    assert "demo" not in page.locator("body").inner_text().lower()
    print("HTTP mixed-signal, absent artifacts, persisted regression and streamed outcomes passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=Path(__file__).resolve().parents[1] / "dist")
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (digital, http):
            page = browser.new_page()
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda error: errors.append(str(error)))
            case(page, f"http://127.0.0.1:{server.server_port}")
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
