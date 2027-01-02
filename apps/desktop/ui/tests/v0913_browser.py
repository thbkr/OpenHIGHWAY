"""Run after npm run build with python -B tests/v0913_browser.py."""
import sys

from playwright.sync_api import expect
from v033_browser import responses, sources
from v035_browser import click, fit
from v084_browser import show
from v085_browser import Disk, load, main
from v085ams_browser import Lab, chip, corner, record
from v090_browser import floorplan
from v0912_browser import technical, widths


def devices(page, url):
    Lab(page, chip(), [record("op", [corner("tt", 1.8)])])
    rows = []
    page.route("**/api/analog/op-report*", lambda route: route.fulfill(json=dict(
        corner="tt", available_corners=["tt"], devices=rows)))

    def device(name, kind="n", voltage="01v8"):
        model = f"sky130_fd_pr__{kind}fet_{voltage}"
        return dict(instance=f"m.xdut.{name}.m{model}", model=model, device_type=kind + "mos",
                    region="saturation", vdsat_v=0.20842, headroom_v=0.10751)

    rows.extend([device("xbg.xms3", "n", "g5v0d10v5"), device("xreg.xmt", "p", "g5v0d10v5")])
    load(page, url)
    table = page.locator(".ade-op table")
    labels = table.locator(".device-instance")
    leaf = [f"xm_out_{i:02}" for i in range(1, 27)]
    ldo = [f"{block}.xm{i}" for block in ("xbg", "xreg") for i in range(1, 5)]
    mirrors = ["xcurrent_mirror_left.xm1", "xcurrent_mirror_right.xm1"]
    repeated = [f"xldo_{block}.xbg.xm{i}" for block in ("aux", "main") for i in (1, 2)]
    for prefix, expected in [("", ["xms3", "xmt"]), ("xafe.", ["xota1.xm1", "xota2.xm1"]),
                             ("xcore.", ldo), ("xbias.", mirrors), ("xcore.", repeated),
                             ("xbias_generator_core.xcurrent_mirror_left.", leaf)]:
        if prefix:
            rows[:] = [device(prefix + name) for name in expected]
            click(page.locator(".ade-op"), "Refresh")
        expect(labels).to_have_text(expected)
        page.evaluate("document.fonts.ready")
        for width in (*widths, 1080):
            fit(page, width, 900)
            wrapped = labels.evaluate_all("""els => els.map(e => {
              const range = document.createRange();
              const style = getComputedStyle(e);
              if (style.textOverflow === "ellipsis" || e.scrollWidth > e.clientWidth ||
                  e.scrollHeight > e.clientHeight || !e.clientWidth) return [];
              const lines = new Map();
              for (const node of e.childNodes) {
                if (node.nodeType !== Node.TEXT_NODE) continue;
                range.selectNodeContents(node);
                const rects = range.getClientRects();
                if (rects.length !== 1) return [];
                const y = Math.round(rects[0].top);
                lines.set(y, (lines.get(y) || "") + node.data);
              }
              return [...lines.values()];
            })""")
            for name, parts in zip(expected, wrapped, strict=True):
                assert "".join(parts) == name, (width, name, parts)
                assert all(part.endswith((".", "_")) for part in parts[:-1]), (width, name, parts)
            lines = list(map(len, wrapped))
            if expected == repeated and width in (1080, 1440, 1600):
                # Some LDO suffixes fit on one line in the wider cells.
                assert all(n in (1, 2) for n in lines), (width, expected, lines)
            else:
                count = 2 if expected in (mirrors, repeated) else 1
                assert lines == [count] * len(expected), (width, expected, lines)
            if width == 1080:
                assert table.locator("thead tr").evaluate("e => getComputedStyle(e).display") == "grid"
                sizes = table.locator("th").evaluate_all("cells => cells.map(c => c.clientWidth)")
                assert min(sizes) >= 84 and max(sizes) - min(sizes) <= 1, sizes
            assert labels.evaluate_all("els => els.map(e => e.title)") == [d["instance"] for d in rows]
            assert table.locator('td[data-label="Vdsat"]').first.text_content() == "0.2084"
            assert table.locator('td[data-label="Headroom"]').first.text_content() == "0.1075"
            selector = 'td[data-label="Vdsat"], td[data-label="Headroom"]'
            if width in (1080, 1440):
                selector += ", th button"
            bad = table.locator(selector).evaluate_all("""
                cells => cells.filter(e => {
                  const text = document.createRange();
                  text.selectNodeContents(e);
                  const lines = new Set(Array.from(text.getClientRects(), rect => Math.round(rect.top)));
                  return lines.size !== 1 || e.scrollWidth > e.clientWidth;
                }).map(e => [e.textContent, e.clientWidth, e.scrollWidth])""")
            assert not bad, (width, bad)
    page.get_by_label("Search devices").fill(rows[4]["instance"])
    expect(labels).to_have_text(leaf[4])
    print("Distinct OP labels, single-line values and headers, full-width card headings and zero overflow")


def numbers(page, url):
    Lab(page, chip(), [record("op", [corner("tt", 1.8)])])
    mos = dict(model="nfet", device_type="nmos", region="saturation")
    rows = [dict(mos, instance="xm1", id_ua=8.6734e-12, ro_kohm=68415000000000, vds_v=0.000037029),
            dict(mos, instance="xm2", id_ua=0.0080835, ro_kohm=49397000000, headroom_v=-0.004625)]
    page.route("**/api/analog/op-report*", lambda route: route.fulfill(json=dict(
        corner="tt", available_corners=["tt"], devices=rows)))
    load(page, url)
    cells = page.locator(".ade-op td[title]")
    expect(cells).to_have_text(["8.67e-12", "3.70e-5", "6.84e13", "8.08e-3", "-4.63e-3", "4.94e10"])
    assert cells.evaluate_all("els => els.map(e => e.title)") == [
        "8.6734e-12", "0.000037029", "68415000000000", "0.0080835", "-0.004625", "49397000000"]
    page.evaluate("document.fonts.ready")
    for width in (*widths, 1080):
        fit(page, width, 900)
        bad = cells.evaluate_all("""els => els.filter(e => {
          const range = document.createRange();
          range.selectNodeContents(e);
          return range.getClientRects().length !== 1 || e.scrollWidth > e.clientWidth;
        }).map(e => e.textContent)""")
        assert not bad, (width, bad)
    print("Extreme OP values fit on one line with full precision in tooltips")


def files(page, url):
    disk = Disk(page)
    path = "sources/design.f"
    order = [sources[2], sources[0]]
    disk.files[path] = "\n".join(order)
    responses["/api/files/tree"].append(dict(name="design.f", path=path, is_dir=False))
    responses["/api/rtl/import-filelist"] = dict(source_files=order, defines=[], include_dirs=[], warnings=[])
    load(page, url)
    page.locator(".file-button").click()
    click(page, "Clean Build")
    dialog = page.get_by_role("dialog")
    codes = dialog.locator("p code")
    expect(codes).to_have_count(2)
    assert codes.evaluate_all("""els => els.every(e =>
        getComputedStyle(e).display === 'inline' && getComputedStyle(e).marginTop === '0px')""")
    click(dialog, "Cancel")
    click(page, "Sources")
    show(page, path)
    selection = page.locator(".tree-selection")
    expect(selection.get_by_text("Add to Design Sources")).to_have_count(0)
    with page.expect_request("**/api/rtl/import-filelist") as request:
        click(selection, "Import .f Filelist")
    assert request.value.post_data_json == dict(path=path)
    expect(dialog.get_by_placeholder("rtl/design.f")).to_have_value(path)
    paths = page.locator(".compile-order .source-path")
    expect(paths).to_have_count(len(sources))
    click(dialog, "Apply Filelist")
    expect(paths).to_have_count(len(order))
    assert paths.evaluate_all("buttons => buttons.map(b => b.title)") == order
    page.get_by_title("New File", exact=True).click()
    field = dialog.get_by_label("Workspace path")
    field.fill("sources/new.sv")
    expect(dialog.get_by_label("Add to Design Sources")).to_be_checked()
    field.fill("sources/new.F")
    expect(dialog.get_by_label("Add to Design Sources")).to_have_count(0)
    expect(dialog).to_contain_text("Import .f Filelist")
    click(dialog, "Create")
    expect(dialog).to_have_count(0)
    assert "sources/new.F" in disk.files
    assert paths.evaluate_all("buttons => buttons.map(b => b.title)") == order
    for width in widths:
        fit(page, width, 900)
    print("Clean Build inline paths and filelist preview, apply and creation passed")


def history(page, url):
    floorplan()
    Disk(page)
    load(page, url)
    for button in ("Layout", "Floorplan Editor", "I/O Padring"):
        click(page, button)
    page.get_by_label("Enable Full-Chip Padring").check()
    click(page, "Add Pad")
    click(page, "Add Pad")
    margin = page.get_by_label("Pad Ring Margin")
    margin.fill("350")
    margin.select_text()
    margin.press_sequentially("360")
    page.get_by_label("Remove pad").last.click()
    cells = page.get_by_label("Cell Override")
    expect(cells).to_have_count(1)
    cells.first.click()
    # Reproduce WebKit's focus jump if native history is attempted here.
    margin.evaluate("""field => {
      window.originalExec = document.execCommand;
      document.execCommand = () => { field.focus(); return true; };
    }""")
    page.keyboard.press("Meta+z")
    expect(cells).to_have_count(2)
    expect(cells.first).to_be_focused()
    expect(margin).to_have_value("360")
    page.evaluate("() => { document.execCommand = window.originalExec; }")
    notice = page.locator(".padring .undo-controls [role=status]")
    for shortcut in ("Control+z", "Meta+z"):
        page.get_by_label("Remove pad").last.click()
        expect(notice).to_contain_text("Removed pad")
        technical(page, "Cell Override").click()
        cells.first.evaluate("""field => {
          const notice = document.querySelector('.padring .undo-controls [role=status]');
          field.typing = [];
          field.oninput = () => field.typing.push([field.value, notice.isConnected]);
        }""")
        page.keyboard.type("abc")
        expect(notice).to_be_visible()
        assert cells.first.evaluate("field => field.typing") == [["a", True], ["ab", True], ["abc", True]]
        page.keyboard.press(shortcut)
        expect(cells.first).to_have_value("")
        expect(cells).to_have_count(1)
        page.keyboard.press(shortcut)
        expect(cells).to_have_count(2)
        expect(notice).to_have_count(0)
        expect(cells.first).to_be_focused()
        expect(margin).to_have_value("360")
    cells.first.press_sequentially("pad")
    page.keyboard.press("Meta+z")
    expect(cells.first).to_have_value("")
    expect(cells).to_have_count(2)
    page.keyboard.press("Meta+Shift+z")
    expect(cells.first).to_have_value("pad")

    # Start two native edits and cross the one-second Floorplan typing boundary.
    page.get_by_label("Remove pad").last.click()
    cells.first.click()
    cells.first.press("End")
    page.keyboard.insert_text("1")
    page.wait_for_timeout(1100)
    cells.first.press("Home")
    page.keyboard.insert_text("x")
    expect(cells.first).to_have_value("xpad1")
    for value in ("pad1", "pad"):
        page.keyboard.press("Meta+z")
        expect(cells.first).to_have_value(value)
        expect(cells).to_have_count(1)
    page.keyboard.press("Meta+z")
    expect(cells).to_have_count(2)
    expect(margin).to_have_value("360")
    print("Ctrl+Z and Cmd+Z clear Cell Override then restore the pad, including after separate edits and redo")

    instances = page.locator(".padring").get_by_label("Instance", exact=True)
    removed = instances.last.input_value()
    page.get_by_label("Remove pad").last.click()
    cells.first.select_text()
    page.keyboard.type("abc")
    expect(cells.first).to_have_value("abc")
    notice.get_by_role("button", name="Undo · Removed pad " + removed, exact=True).click()
    expect(cells).to_have_count(2)
    expect(instances.last).to_have_value(removed)
    expect(cells.first).to_have_value("pad")
    expect(notice).to_have_count(0)
    expect(margin).to_have_value("360")
    print("Notice Undo restores the named pad in one click after typing")

    page.get_by_label("Remove pad").last.click()
    cells.first.select_text()
    page.keyboard.type("abc")
    toolbar = page.locator(".padring .undo-controls").get_by_role("button", name="Undo", exact=True)
    toolbar.click()
    expect(cells.first).to_have_value("pad")
    expect(cells).to_have_count(1)
    toolbar.click()
    expect(instances.last).to_have_value(removed)
    print("Toolbar Undo still steps back through the field and the removal separately")


if __name__ == "__main__":
    main([case for case in (devices, numbers, files, history) if len(sys.argv) == 1 or case.__name__ in sys.argv])
