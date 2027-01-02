"""Run after npm run build with python -B tests/v083project_browser.py."""
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread

from playwright.sync_api import expect, sync_playwright
from v035_browser import click, fit, popup
from v070_browser import dist


def create(page, name, parent, slug, source):
    page.locator(".file-button").click()
    click(page, "Create New Project")
    form = page.locator(".create-project")
    form.get_by_label("Project name").fill(name)
    checkbox = form.get_by_label("Create project subdirectory")
    expect(checkbox).to_be_checked()
    form.get_by_label("Project location").fill(parent + "///")
    preview = form.locator(".folder-preview code")
    directory = parent + "/" + slug
    filename = directory + "/" + slug + ".ohw"
    expect(preview).to_have_text(filename)
    checkbox.uncheck()
    expect(form.get_by_label("Destination directory")).to_have_value(parent + "///")
    expect(preview).to_have_text(parent + "/" + slug + ".ohw")
    checkbox.check()
    for domain, folders in [
        ("analog", "sources/analog/ constraints/ logs/ outputs/"),
        ("mixed_signal", "sources/rtl/ sources/include/ sources/analog/ sim/ constraints/ macros/ logs/ outputs/"),
        ("digital", "sources/rtl/ sources/include/ sim/ constraints/ macros/ logs/ outputs/"),
    ]:
        form.get_by_label("Domain").select_option(domain)
        expect(form.locator(".folder-preview small")).to_have_text(folders)
    form.get_by_label("Initial files").fill("apps/desktop/ui/examples/rtl/" + source)
    expect(preview).to_have_text(filename)
    click(form, "Create & Open")
    expect(page.locator(".file-button")).to_have_attribute("title", filename)
    click(page, "Sources")
    check_tree(page, directory, source)
    return directory


def check_tree(page, directory, source):
    expect(page.locator(".workspace-root code")).to_have_text(directory)
    expect(page.locator(".workspace-root span")).to_have_text(directory.split("/")[-1])
    expect(page.locator(".file-tree [aria-pressed=true]")).to_contain_text(source)
    expect(page.locator(".tree-selection code")).to_contain_text(directory + "/sources/")
    expect(page.get_by_role("button", name="Show full workspace")).to_be_visible()


def widths(page, directory, sizes):
    header = page.locator(".workspace-root")
    expect(header.locator("code")).to_have_attribute("title", directory)
    for width in sizes:
        fit(page, width)
        assert header.evaluate("e => e.scrollWidth - e.clientWidth") == 0
        assert header.locator("code").evaluate("""e => e.scrollWidth > e.clientWidth &&
            getComputedStyle(e).textOverflow === 'ellipsis' && getComputedStyle(e).overflow === 'hidden'""")


def exercise(page, url):
    page.goto(url + "?mode=mock")
    parent = "designs/" + "a_long_workspace_directory_" * 5
    first = create(page, "My Chip", parent, "my_chip", "counter.v")
    selector = page.get_by_label("Project", exact=True)
    first_id = selector.input_value()
    widths(page, first, (900, 1280, 1600))
    click(page, "Split View")
    widths(page, first, (900, 1280, 1600))
    click(page, "Split View")
    child = popup(page, "Sources")
    widths(child, first, (520, 1120))
    child.close()
    click(page, "Show full workspace")
    page.locator('.file-tree button[title="apps"]').click()
    expect(page.locator(".tree-selection code")).to_have_text("apps")
    create(page, "Next Core", "designs", "next_core", "picorv32.v")
    expect(page.locator(".file-tree")).not_to_contain_text("counter.v")
    click(page, "Show full workspace")
    selector.select_option(first_id)
    click(page, "Sources")
    check_tree(page, first, "counter.v")
    expect(page.locator(".file-tree")).not_to_contain_text("picorv32.v")
    # Save As opens the copy under its own project ID and keeps the editor mounted.
    click(page, "Show full workspace")
    page.locator('.file-tree button[title="apps"]').click()
    expect(page.locator(".tree-selection code")).to_have_text("apps")
    page.locator(".file-button").click()
    page.locator(".file-menu").get_by_role("button", name="Save As…").click()
    dialog = page.get_by_role("dialog")
    copy = first + "/copy.ohw"
    dialog.get_by_label("New project path").fill(copy)
    click(dialog, "Save As")
    expect(page.locator(".file-button")).to_have_attribute("title", copy)
    expect(selector).not_to_have_value(first_id)
    check_tree(page, first, "counter.v")
    click(page, "Show full workspace")
    expect(page.locator('.file-tree button[title="apps"]')).to_have_attribute("aria-expanded", "false")
    print("Creation, previews and workspace reset passed with 0px desktop, split and detached overflow")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        page = browser.new_page(viewport=dict(width=1440, height=900))
        page.set_default_timeout(8000)
        errors = []
        page.context.on("weberror", lambda e: errors.append(str(e.error)))
        exercise(page, f"http://127.0.0.1:{server.server_port}/")
        assert not errors, errors
        browser.close()
        server.shutdown()
