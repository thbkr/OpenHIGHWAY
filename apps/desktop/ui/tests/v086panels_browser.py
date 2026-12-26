"""Detached panels of two main windows that show the same project, against a stubbed HTTP server.

Run after npm run build: python -B tests/v086panels_browser.py.
"""
from playwright.sync_api import expect
from v035_browser import click, popup
from v085_browser import load, main, rename, start

# Every project name that a page has rendered, however briefly. A new popup runs this only for its first blank document.
names = """
  window.shown = [];
  new MutationObserver(() => {
    const name = document.querySelector("#project-name")?.value;
    if (name && !shown.includes(name)) shown.push(name);
  }).observe(document, { subtree: true, childList: true, attributes: true });"""


def two(page, url):
    """Two main windows with different unsaved settings."""
    page.context.add_init_script(names)
    server = start(page, url)
    other = page.context.new_page()
    other.set_default_timeout(6000)
    load(other, url)
    rename(page, "First")
    rename(other, "Second")
    return server, other


def name(page):
    return page.locator("#project-name")


def shown(child, own):
    """Check the panel, then reload it and return every name it shows from the start."""
    expect(name(child)).to_have_value(own)
    child.reload()
    expect(name(child)).to_have_value(own)
    child.wait_for_timeout(60)
    return child.evaluate("shown")


def owners(page, url):
    server, other = two(page, url)
    # Both windows answer, and either can be first.
    for _ in range(4):
        for window, own, foreign in ((page, "First", "Second"), (other, "Second", "First")):
            child = popup(window, "Flow Config")
            seen = shown(child, own)
            assert own in seen and foreign not in seen, seen
            child.close()

    ours, theirs = popup(page, "Flow Config"), popup(other, "Flow Config")
    name(ours).fill("First edited")
    expect(name(page)).to_have_value("First edited")
    name(theirs).fill("Second edited")
    expect(name(other)).to_have_value("Second edited")
    expect(name(page)).to_have_value("First edited")
    expect(name(ours)).to_have_value("First edited")

    ours.reload()
    expect(name(ours)).to_have_value("First edited")
    ours.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk()["name"] == "First edited"
    expect(name(other)).to_have_value("Second edited")
    expect(name(theirs)).to_have_value("Second edited")
    print("Each panel shows, edits and saves the settings of the window that opened it")


def reopened(page, url):
    _, other = two(page, url)
    child = popup(page, "Flow Config")
    expect(name(child)).to_have_value("First")

    # The opener has a new ID after a reload.
    page.reload()
    expect(page.locator("footer")).to_contain_text("Ready")
    rename(page, "First again")
    child.reload()
    expect(name(child)).to_have_value("First again")
    name(child).fill("From panel")
    expect(name(page)).to_have_value("From panel")
    expect(name(other)).to_have_value("Second")

    # Without its opener, a panel still finds another window of the project.
    page.close()
    child.reload()
    expect(name(child)).to_have_value("Second")
    name(child).fill("Adopted")
    expect(name(other)).to_have_value("Adopted")
    print("Panels find their window again after it reloads, and another one once it is closed")


def unreadable(page, url):
    """The panel cannot open the project file, so it asks for the project of its main window."""
    _, other = two(page, url)

    def fail(route):
        if "detached=" in route.request.frame.url:
            return route.fulfill(status=500, json=dict(error="No such file"))
        route.fallback()

    page.context.route("**/api/project/open", fail)
    for _ in range(4):
        for window, own in ((page, "First"), (other, "Second")):
            child = popup(window, "Flow Config")
            seen = shown(child, own)
            assert seen == [own], seen
            child.close()
    print("Panels that cannot read the project file start with the settings of their own window")


cases = owners, reopened, unreadable
if __name__ == "__main__":
    main(cases)
