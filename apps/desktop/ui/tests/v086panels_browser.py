"""Detached panels of two main windows that show the same project, against a stubbed HTTP server.

Run after npm run build: python -B tests/v086panels_browser.py.
"""
from playwright.sync_api import expect
from v035_browser import click, popup
from v084_browser import dialog, show, type_in
from v085_browser import load, main, rename, rtl, start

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


def refresh(page):
    page.reload()
    expect(page.locator("footer")).to_contain_text("Ready")
    click(page, "Flow Config")


def owner(page):
    return page.evaluate("openHighwayOwner")


def reloaded(page, url):
    """A main window is reloaded while its panels stay open."""
    server, other = two(page, url)
    ours, theirs = popup(page, "Flow Config"), popup(other, "Flow Config")
    ids = owner(page), owner(other)
    assert ids[0] != ids[1]
    for turn in ("one", "two"):
        # The panel has seen many states of the old page. The first ones of the new page still count.
        for step in range(5):
            name(ours).fill(f"First {turn} {step}")
            expect(name(page)).to_have_value(f"First {turn} {step}")
        refresh(page)
        expect(name(page)).to_have_value("MyChip")
        expect(name(ours)).to_have_value("MyChip")
        rename(page, "From main " + turn)
        expect(name(ours)).to_have_value("From main " + turn)
        name(ours).fill("From panel " + turn)
        expect(name(page)).to_have_value("From panel " + turn)
        assert (owner(page), owner(other)) == ids
    expect(name(other)).to_have_value("Second")
    expect(name(theirs)).to_have_value("Second")
    refresh(other)
    rename(other, "Second again")
    expect(name(theirs)).to_have_value("Second again")
    expect(name(ours)).to_have_value("From panel two")
    ours.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk()["name"] == "From panel two"

    # An edit that the main window missed while it loaded reaches it afterwards.
    page.add_init_script("""
      const send = window.fetch, ready = new Promise(resolve => { window.release = resolve; });
      window.fetch = (...request) => ready.then(() => send(...request));""")
    page.reload()
    name(ours).fill("While loading")
    page.wait_for_timeout(100)
    expect(page.locator("footer")).to_have_count(0)
    page.evaluate("release()")
    expect(page.locator("footer")).to_contain_text("Ready")
    click(page, "Flow Config")
    expect(name(page)).to_have_value("While loading")
    rename(page, "Loaded")
    expect(name(ours)).to_have_value("Loaded")
    print("Open panels follow their window again after it reloads, and send it the edit it missed")


def drafts(page, url):
    """The reloaded window still knows that a panel has an unsaved file."""
    server = start(page, url)
    click(page, "Sources")
    show(page, rtl)
    child = popup(page, "Sources")
    show(child, rtl)
    type_in(child, "// draft\n")
    refresh(page)
    click(page, "PPA & Timing")
    click(page, "Run to GDSII")
    ask = dialog(page, "Unsaved changes")
    expect(ask).to_contain_text("open in another window")
    click(ask, "Cancel")
    assert not server.files[rtl].startswith("// draft")
    print("A reloaded window asks about the unsaved files in its panels")


def duplicated(page, url):
    """window.open copies the session storage, as duplicating a tab does."""
    _, other = two(page, url)
    child = popup(page, "Flow Config")
    with page.expect_popup() as opened:
        page.evaluate("open(location.href)")
    copy = opened.value
    expect(copy.locator("footer")).to_contain_text("Ready")
    ids = [owner(window) for window in (page, other, copy)]
    assert len(set(ids)) == 3, ids
    rename(copy, "Copy")
    for window in (copy, page):
        refresh(window)
    assert [owner(window) for window in (page, other, copy)] == ids
    rename(page, "Original")
    rename(copy, "Copy")
    expect(name(child)).to_have_value("Original")
    name(child).fill("From panel")
    expect(name(page)).to_have_value("From panel")
    expect(name(copy)).to_have_value("Copy")
    print("A duplicated window gets its own ID, and both keep theirs when they reload")


def closed(page, url):
    _, other = two(page, url)
    child = popup(page, "Flow Config")
    expect(name(child)).to_have_value("First")
    page.close()
    child.reload()
    expect(name(child)).to_have_value("Second")
    name(child).fill("Adopted")
    expect(name(other)).to_have_value("Adopted")
    print("Once its window is closed, a reloaded panel finds another one of the project")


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


cases = owners, reloaded, drafts, duplicated, closed, unreadable
if __name__ == "__main__":
    main(cases)
