"""Tab keep-alive, undo, confirmations and dialog focus with the mock transport.

Run after npm run build: python tests/v084safety_browser.py.
"""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread

from playwright.sync_api import expect, sync_playwright
from v035_browser import click, fit
from v040_browser import check_editor
from v070_browser import dist, probe, widths

tabs = ["Sources", "Flow Config", "PPA & Timing", "Layout", "Waveforms", "Sweep"]


def answer(page, accept, action):
    """Run an action that must ask exactly one question."""
    asked = []

    def reply(d):
        asked.append(d.message)
        d.accept() if accept else d.dismiss()

    page.on("dialog", reply)
    with page.expect_event("dialog"):
        action()
    page.wait_for_timeout(60)
    page.remove_listener("dialog", reply)
    assert len(asked) == 1, asked
    return asked[0]


def keep_alive(page):
    expect(page.locator(".thumbnail canvas")).to_be_visible()
    page.evaluate(probe, "/assets/" + next((dist / "assets").glob("mockClient-*.js")).name)
    click(page, "Layout")
    canvas = page.get_by_label("Binary RGBA8 layout").locator("visible=true")
    viewport = page.locator(".layout-tab .viewport")
    page.wait_for_function("draws > 0")
    page.wait_for_timeout(250)
    assert page.evaluate("framesSent.length") == 1
    click(page, "Zoom in")
    click(page, "Ruler")
    canvas.click(position=dict(x=60, y=70))
    canvas.click(position=dict(x=160, y=130))
    readout = page.locator(".ruler-readout").inner_text()
    expect(viewport).to_contain_text("150%")
    page.wait_for_timeout(300)
    frames, size = page.evaluate("framesSent.length"), canvas.bounding_box()

    click(page, "Flow Config")
    advanced = page.get_by_label("Advanced", exact=True)
    advanced.check()
    pane = page.locator(".config > div:visible").first
    pane.evaluate("el => el.scrollTop = 140")
    scrolled = pane.evaluate("el => el.scrollTop")
    click(page, "Sweep")
    page.get_by_label("Sweep name").fill("Kept sweep")
    for name in tabs * 2:
        click(page, name)
        expect(page.locator(".workspace:visible")).to_have_count(1)
        # Shortcuts of the hidden layout and floorplan must not fire.
        if name in ("PPA & Timing", "Sweep"):
            page.keyboard.press("f")
            page.keyboard.press("Escape")
    click(page, "Sweep")
    expect(page.get_by_label("Sweep name")).to_have_value("Kept sweep")
    click(page, "Flow Config")
    expect(advanced).to_be_checked()
    assert scrolled > 0 and pane.evaluate("el => el.scrollTop") == scrolled
    click(page, "Layout")
    expect(viewport).to_contain_text("150%")
    expect(page.locator(".ruler-readout")).to_have_text(readout, use_inner_text=True)
    page.wait_for_timeout(400)
    assert canvas.bounding_box() == size
    assert page.evaluate("framesSent.length") == frames, "revealing the layout rendered again"

    # A window resized meanwhile needs exactly one frame at the new size.
    click(page, "Flow Config")
    page.set_viewport_size(dict(width=1300, height=840))
    page.wait_for_timeout(300)
    assert page.evaluate("framesSent.length") == frames
    click(page, "Layout")
    page.wait_for_timeout(400)
    assert page.evaluate("framesSent.length") == frames + 1
    box, host = canvas.bounding_box(), viewport.bounding_box()
    assert abs(box["width"] - host["width"]) <= 4, (box, host)
    expect(viewport).to_contain_text("150%")

    for name in tabs:
        click(page, name)
        widths(page)
    click(page, "Split View")
    for name in ("Sources", "Layout"):
        page.get_by_label("Right tab").select_option(name)
        expect(page.locator(".workspace:visible")).to_have_count(2)
        widths(page)
    print("Every tab kept its state, and revealing Layout sent 0 render requests")


def undo(page):
    click(page, "Layout")
    click(page, "Floorplan Editor")
    page.get_by_label("LEF abstract").fill("macros/sram.lef")
    page.get_by_label("GDS layout").fill("macros/sram.gds")
    click(page, "+ Add Macro")
    click(page, "+ Place Instance")
    placed = page.locator("[data-instance]")
    expect(placed).to_have_count(1)
    controls = page.locator(".undo-controls")
    back, forward = controls.get_by_title("Undo (Ctrl+Z)"), controls.get_by_title("Redo (Ctrl+Shift+Z or Ctrl+Y)")
    expect(forward).to_be_disabled()

    x = page.get_by_label("X (µm)", exact=True)
    start = x.input_value()
    x.fill("60")
    page.locator('[data-instance="0"]').focus()
    page.keyboard.press("Control+z")
    expect(x).to_have_value(start)
    page.keyboard.press("Control+Shift+z")
    expect(x).to_have_value("60")
    page.keyboard.press("Control+z")
    page.keyboard.press("Control+y")
    expect(x).to_have_value("60")

    placed.click()
    expect(page.locator(".fp-canvas")).to_be_focused()
    page.keyboard.press("ArrowRight")
    expect(x).to_have_value("61")
    page.keyboard.press("Shift+ArrowLeft")
    expect(x).to_have_value("51")
    click(page, "Remove instance")
    expect(placed).to_have_count(0)
    notice = controls.get_by_role("status")
    expect(notice).to_contain_text("Removed")
    for width in (900, 1280, 1600):
        check_editor(page, width)
    notice.get_by_label("Undo · Removed", exact=False).click()
    expect(placed).to_have_count(1)
    expect(notice).to_have_count(0)
    forward.click()
    expect(placed).to_have_count(0)
    # The button is still focused and disabled now. The page keeps the shortcut.
    page.keyboard.press("Control+z")
    expect(placed).to_have_count(1)
    # History survives a tab switch, but a hidden editor ignores the shortcut.
    click(page, "PPA & Timing")
    page.keyboard.press("Control+z")
    click(page, "Layout")
    expect(placed).to_have_count(1)
    expect(back).to_be_enabled()

    click(page, "I/O Padring")
    ring = page.locator(".padring")
    expect(ring).to_contain_text("Enable Full-Chip Padring above")
    ring.get_by_label("Enable Full-Chip Padring").check()
    click(ring, "Add Pad")
    click(ring, "Add Pad")
    pads = ring.locator(".ring-list .ade-card")
    expect(pads).to_have_count(2)
    name = pads.first.get_by_label("Instance").input_value()
    pads.first.get_by_label("Remove pad").click()
    expect(pads).to_have_count(1)
    expect(ring.get_by_role("status").filter(has_text="Removed pad " + name)).to_be_visible()
    ring.get_by_label("Undo · Removed pad " + name).click()
    expect(pads).to_have_count(2)
    expect(pads.first.get_by_label("Instance")).to_have_value(name)
    widths(page)
    print("Floorplan and padring undo, redo, shortcuts and instant undo notices passed")


def confirm(page):
    click(page, "Flow Config")
    field = page.locator("#project-name")
    page.get_by_label("Advanced", exact=True).check()
    reset = page.get_by_role("button", name="Reset defaults")
    utilization = page.locator(".config input[type=number]:visible").first
    utilization.fill("33")
    page.wait_for_timeout(200)
    before = page.locator(".preview").inner_text()
    message = answer(page, False, reset.click)
    assert "defaults" in message, message
    expect(utilization).to_have_value("33")
    assert page.locator(".preview").inner_text() == before
    answer(page, True, reset.click)
    expect(utilization).not_to_have_value("33")

    # The dialog opens on its first field and gives the focus back on close.
    page.get_by_label("Target", exact=True).select_option("ssh_remote")
    settings = page.locator(".target-settings")
    expect(settings.get_by_label("Host")).to_be_focused()
    user = settings.get_by_label("User", exact=True)
    expect(user).to_have_attribute("placeholder", "Optional — uses ~/.ssh/config")
    settings.get_by_label("Host").fill("lab.example.org")
    user.fill("")
    settings.locator("button.primary").click()
    expect(settings).to_have_count(0)
    expect(page.get_by_label("Target", exact=True)).to_have_value("ssh_remote")

    field.focus()
    page.keyboard.press("Control+Shift+s")
    save = page.get_by_role("dialog")
    expect(save.get_by_role("textbox").first).to_be_focused()
    page.keyboard.press("Escape")
    expect(save).to_have_count(0)
    expect(field).to_be_focused()

    page.locator(".file-button").click()
    click(page, "Create New Project")
    form = page.get_by_role("dialog")
    expect(form.get_by_label("Project name")).to_be_focused()
    page.keyboard.press("Escape")
    expect(form).to_have_count(0)
    page.locator(".file-button").click()
    click(page, "Create New Project")
    form.get_by_label("Project name").fill("Draft")
    for close in (lambda: page.keyboard.press("Escape"), lambda: click(form, "Close")):
        assert "Discard" in answer(page, False, close)
        expect(form.get_by_label("Project name")).to_have_value("Draft")
    form.get_by_label("Execution target").select_option("ssh_remote")
    expect(form.get_by_label("User", exact=True)).to_have_attribute("placeholder", "Optional — uses ~/.ssh/config")
    assert form.get_by_label("User", exact=True).get_attribute("required") is None
    fit(page, 900)
    answer(page, True, lambda: page.keyboard.press("Escape"))
    expect(form).to_have_count(0)
    print("Reset, discard confirmations, dialog focus and optional SSH user passed")


def imports(page):
    page.get_by_label("Project", exact=True).select_option(index=0)
    click(page, "Sources")
    order = page.locator(".compile-order li")
    expect(order.first).to_be_visible()
    count = order.count()
    first = order.first.inner_text()
    click(page, "Import Files…")
    modal = page.get_by_role("dialog")
    modal.get_by_role("textbox").fill("apps/desktop/ui/examples/rtl/counter.v")
    modal.locator("button.primary").click()
    add = modal.get_by_role("button", name="Add imported files to project")
    expect(add).to_have_class("primary")
    add.click()
    expect(modal.get_by_role("status")).to_contain_text("Existing sources kept")
    click(modal, "Done")
    expect(order).to_have_count(count + 1)
    assert order.first.inner_text() == first

    click(page, "Auto-Detect RTL")
    expect(modal.locator(".scan-choices")).to_contain_text("Keeps " + str(count + 1))
    merge, replace = (modal.get_by_role("button", name=n) for n in ("Merge into existing sources", "Replace all sources"))
    expect(merge).to_have_class("primary")
    expect(replace).to_have_class("danger")
    for width in (900, 1440):
        widths(page, (width,))
    merge.click()
    expect(modal).to_have_count(0)
    merged = order.count()
    assert merged >= count + 1 and order.first.inner_text() == first
    click(page, "Auto-Detect RTL")
    expect(merge).to_be_disabled()
    assert "Replace all" in answer(page, False, replace.click)
    expect(order).to_have_count(merged)
    answer(page, True, replace.click)
    expect(modal).to_have_count(0)
    print("Imported files are added, merged by default and replaced only after a confirmation")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (keep_alive, undo, confirm, imports):
            page = browser.new_page(viewport={"width": 1440, "height": 900})
            page.set_default_timeout(6000)
            errors = []
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.goto(f"http://127.0.0.1:{server.server_port}/?mode=mock")
            case(page)
            assert not errors, errors
            page.close()
        browser.close()
