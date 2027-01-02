"""Run after npm run build with python -B tests/v0912_browser.py."""
import sys

from playwright.sync_api import expect
from v033_browser import frame_probe, runs, sources
from v035_browser import click, fit, popup
from v084_browser import started
from v085_browser import Disk, load, main
from v085ams_browser import Lab, chip, corner, record
from v090_browser import floorplan
from v0911_browser import displayed

widths = (900, 1280, 1440, 1600)


def technical(page, name):
    field = page.get_by_label(name, exact=True)
    expect(field).to_have_attribute("autocapitalize", "off")
    expect(field).to_have_attribute("autocorrect", "off")
    expect(field).to_have_attribute("spellcheck", "false")
    return field


def devices(page, url):
    devices = []
    for group, prefix in [("xbg", "xms"), ("xreg", "xmt")]:
        for i in range(13):
            kind = "n" if group == "xbg" else "p"
            model = f"sky130_fd_pr__{kind}fet_g5v0d10v5"
            instance = f"m.xdut.{group}.{prefix}{i or ''}.m{model}"
            devices.append(dict(instance=instance, model=model, device_type=kind + "mos", region="saturation"))
    Lab(page, chip(), [record("op", [corner("tt", 1.8)])])
    page.route("**/api/analog/op-report*", lambda r: r.fulfill(json=dict(
        corner="tt", available_corners=["tt"], devices=devices)))
    load(page, url)
    search = technical(page, "Search devices")
    labels = page.locator(".ade-op .device-instance")
    expect(labels).to_have_count(26)
    for width in widths:
        fit(page, width, 900)
        assert len(set(labels.all_text_contents())) == 26
        assert labels.evaluate_all("""cells => cells.every(e => {
          const range = document.createRange();
          range.selectNodeContents(e);
          return e.textContent === e.title.split('.').at(-2) &&
            e.parentElement.nextElementSibling.textContent === e.title.split('.').pop().slice(1) &&
            e.clientWidth >= e.scrollWidth && range.getClientRects().length === 1;
        })""")
    search.fill(devices[3]["instance"])
    expect(labels).to_have_text("xms3")
    expect(labels).to_have_attribute("title", devices[3]["instance"])
    print("All 26 LDO devices are distinct, single-line and searchable by their complete name")


def status(page, url):
    server = Disk(page, history=[])
    load(page, url)
    click(page, "Run to GDSII")
    started(page, server)
    metrics = dict(runs[0]["metrics"], digital=dict(wns_ns=1),
                   extra=dict(whs_ns=-0.125, max_slew_violations=2, max_cap_violations=1))
    server.send(event="run_finished", record=dict(runs[0], run_id="live", metrics=metrics))
    summary = page.locator("footer .job-summary")
    expect(summary).to_contain_text("1 Capacitance violation")
    expect(summary).to_have_attribute("title", summary.text_content())
    for width in widths:
        fit(page, width, 900)
        if width >= 1280:
            assert summary.evaluate("""e => {
              const text = document.createRange();
              text.selectNodeContents(e);
              return e.getBoundingClientRect().right - text.getBoundingClientRect().right >= 1;
            }""")
        # Constrain the same flex item to the space left by a longer path or additional jobs.
        summary.locator("..").evaluate("e => e.style.maxWidth = '390px'")
        assert summary.evaluate("e => e.scrollWidth > e.clientWidth && getComputedStyle(e).textOverflow === 'ellipsis'")
        rendered = summary.screenshot()
        summary.evaluate("e => e.style.textOverflow = 'clip'")
        assert summary.screenshot() != rendered, "Chromium painted a clipped glyph instead of an ellipsis"
        summary.evaluate("e => e.style.removeProperty('text-overflow')")
        summary.locator("..").evaluate("e => e.style.removeProperty('max-width')")
    print("Footer fits the last glyph and paints an ellipsis when constrained at all four widths")


def searches(page, url):
    page.goto(url.replace("mode=http", "mode=mock"))
    technical(page, "Filter runs")
    click(page, "Run CDC Audit")
    technical(page, "Filter violations")
    click(page, "Waveforms")
    technical(page, "Find signals")
    print("Run, violation and signal filters disable automatic text corrections")


def files(page, url):
    server = Disk(page)
    original = "first\nsecond\r\nthird\n"
    server.files[sources[0]] = original
    load(page, url)
    page.locator(".file-button").click()
    click(page, "Clean Build")
    dialog = page.get_by_role("dialog")
    for text in (".openhighway-work/mychip/", "macros/*/views-<uuid>", "Sources and active macro files are preserved"):
        expect(dialog).to_contain_text(text)
    click(dialog, "Cancel")
    click(page, "Sources")
    technical(page, "Filter files")
    page.locator(".cm-content").focus()
    for key in ("Control+Home", "ArrowDown", "Shift+ArrowDown", "Backspace"):
        page.keyboard.press(key)
    for key, content in [(None, "first\nthird\n"), ("Control+z", original), ("Control+Shift+z", "first\nthird\n")]:
        if key:
            page.keyboard.press(key)
        expect(page.get_by_label("Unsaved file")).to_be_visible()
        page.keyboard.press("Control+s")
        expect(page.get_by_label("Unsaved file")).to_have_count(0)
        assert server.files[sources[0]] == content, server.files[sources[0]]
    print("Clean Build explains macro cleanup and CodeMirror preserves mixed endings across saves")


def detached(page, url):
    floorplan()
    Disk(page)
    load(page, url)
    page.context.route("**/api/flow/plan", lambda r: r.fulfill(status=400, json=dict(error="Invalid padring plan")))
    child = popup(page, "Layout")
    expect(child.locator(".flow-feedback")).to_contain_text("Invalid padring plan")
    expect(child.locator(".panel-bar")).to_contain_text("Connected")
    expect(child.locator(".disconnected")).to_have_count(0)
    print("Detached layout reports the invalid plan while its event stream remains connected")


def editors(page, url):
    page.context.add_init_script(frame_probe)
    floorplan()
    Disk(page, history=[dict(runs[-1], layout_snapshot_path="final.gds")])
    load(page, url)
    click(page, "Layout")
    displayed(page, "final.gds")
    child = popup(page, "Layout")
    displayed(child, "final.gds")
    # A previously pinned local file must not mask the next peer selection.
    path = page.get_by_label("Workspace artifact path")
    path.fill("manual.def")
    path.press("Enter")
    displayed(page, "manual.def")
    click(page, "Floorplan Editor")
    click(page, "Bounds")
    page.evaluate("framesSent = []")
    child.get_by_label("Stage checkpoint").select_option("3_place.def")
    displayed(child, "3_place.def")
    expect(page.get_by_label("Die area", exact=True)).to_be_visible()
    assert page.evaluate("framesSent.length") == 0
    click(page, "GDS/DEF Viewer")
    displayed(page, "3_place.def")
    assert page.evaluate("framesSent.map(f => f.document_id)") == ["3_place.def"]
    click(page, "Floorplan Editor")
    click(page, "I/O Padring")
    page.get_by_label("Enable Full-Chip Padring").check()
    click(page, "Add Pad")
    signal = page.get_by_label("Signal", exact=True)
    page.evaluate("framesSent = []")
    click(child, "Run result")
    expect(child.get_by_label("Workspace artifact path")).to_have_value("final.gds")
    signal.click()
    signal.press("Control+z")
    expect(signal).to_have_count(0)
    page.keyboard.press("Control+Shift+z")
    expect(signal).to_be_visible()
    signal.press_sequentially("clock")
    signal.press("Control+z")
    expect(signal).to_have_value("")
    signal.press("Control+Shift+z")
    expect(signal).to_have_value("clock")
    assert page.evaluate("framesSent.length") == 0
    click(page, "GDS/DEF Viewer")
    displayed(page, "final.gds")
    assert page.evaluate("framesSent.map(f => f.document_id)") == ["final.gds"]
    print("Peer selection preserves Bounds, Padring and undo history with no extra viewer frames")


if __name__ == "__main__":
    cases = [devices, status, searches, files, detached, editors]
    main([case for case in cases if len(sys.argv) == 1 or case.__name__ in sys.argv])
