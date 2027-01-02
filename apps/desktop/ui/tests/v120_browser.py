"""Run after npm run build with python -B tests/v120_browser.py."""
import json

from playwright.sync_api import expect
from v033_browser import project, runs, sources
from v035_browser import click, fit, popup
from v070_browser import dist, probe
from v085_browser import main, start

sizes = (900, 1280, 1440, 1600)
views = ("Summary", "Critical Path Schematic", "Module Schematic")
# The colors of a located cell in the 2D overlay.
located = """c => {
  const data = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
  return data.some((n, i) => i % 4 === 0 && n === 255 && data[i+1] === 244 && data[i+2] === 107);
}"""
spy = """async path => {
  const { MockTransport } = await import(path);
  window.solids = []; window.asked = [];
  const proto = MockTransport.prototype;
  for (const [method, calls] of Object.entries({ renderLayout3dFrame: "solids", getPathSchematics: "asked", getModuleSchematic: "asked" })) {
    const run = proto[method];
    proto[method] = function(...args) { window[calls].push(args[0]); return run.apply(this, args); };
  }
}"""


def widths(page, selectors, sizes=sizes, height=820):
    for width in sizes:
        fit(page, width, height)
        assert page.evaluate("document.documentElement.scrollWidth === innerWidth"), width
        overflow = page.evaluate("""selectors => [...document.querySelectorAll(selectors)]
          .filter(e => e.clientWidth && e.scrollWidth > e.clientWidth)
          .map(e => [e.className || e.tagName, e.scrollWidth - e.clientWidth])""", selectors)
        assert not overflow, (width, overflow)


schematic = ".netlist-pane,.netlist-tabs,.schematic,.schematic-list,.schematic-list button,.schematic-canvas,.schematic-tools," \
    ".schematic-form,.schematic-inspector,.schematic-probes,.schematic-inspector dd"
run_diff = ".run-diff,.run-diff > *,.run-diff section,.run-diff .digital-table,.run-diff .table-wrap,.diff-head,.noise-band,.diff-title," \
    ".diff-filters,.diff-corners,.diff-corner,.diff-config,.comparison .panel-title"


def mock(page, url):
    page.goto(url.replace("mode=http", "mode=mock"))
    expect(page.locator(".thumbnail canvas")).to_be_visible()
    path = "/assets/" + next((dist / "assets").glob("mockClient-*.js")).name
    page.evaluate(probe, path)
    page.evaluate(spy, path)


def tab(page, name):
    return page.get_by_role("group", name="Netlist view", exact=True).get_by_role("button", name=name, exact=True)


def sheet(page):
    """Where the drawing stands in its pane."""
    return page.locator(".schematic-canvas svg > g").get_attribute("transform")


def critical_path(page, url):
    mock(page, url)
    click(page, "Design Report")
    table = page.get_by_role("table", name="Critical Timing Paths")
    rows = table.locator("tbody tr")
    assert table.get_by_role("button", name="Schematic of").count() == rows.count()
    widths(page, ".report,.digital-table,.schematic-link")
    fit(page, 1440, 900)
    # Any row opens its own path, not only the first one.
    row = rows.nth(1)
    slack = row.locator("td").nth(4).inner_text().split()[0]
    row.get_by_role("button", name="Schematic of").click()
    view = page.get_by_role("region", name="Critical Path Schematic")
    picked = view.get_by_role("group", name="Timing paths").locator("button[aria-pressed=true]")
    expect(picked).to_have_count(1)
    expect(picked).to_contain_text("#2")
    assert f"{abs(float(slack.replace('−', '-'))):.2f}" in picked.inner_text()
    expect(tab(page, views[1])).to_have_attribute("aria-pressed", "true")
    assert page.evaluate("asked.length === 1 && asked[0].max_paths === 15 && !asked[0].run_id")

    view.get_by_role("group", name="Timing paths").locator("button").first.click()
    stages = view.locator(".stage-node")
    expect(stages.first).to_have_attribute("aria-label", "Stage 1 · u_decode/rd_q")
    kinds = stages.locator("[data-symbol]").evaluate_all("nodes => nodes.map(n => n.dataset.symbol)")
    assert kinds[:4] == ["dff", "nand", "aoi_oai", "buf"] and kinds[-1] == "dff", kinds
    bottleneck = view.locator(".stage-node.bottleneck")
    expect(bottleneck).to_have_count(1)
    expect(bottleneck).to_have_class("stage-node bottleneck red")
    expect(bottleneck).to_contain_text("Bottleneck")
    for stage in stages.all():
        arrival, percent, delay = (stage.locator(name).text_content() for name in (".arrival", ".percent", ".delay"))
        assert " ns" in arrival and "%" in percent and (delay[0] == "+" or delay == "Endpoint"), (arrival, percent, delay)
    nets = view.locator(".path-net")
    expect(nets).to_have_count(stages.count() - 1)
    for net in nets.all():
        text = net.text_content()
        assert all(part in text for part in (" ns", "FO ", " µm")), text
        assert net.locator(".net-name").text_content()

    # Pan, zoom and fit move the sheet without another request.
    canvas = view.get_by_role("group", name="Critical path schematic")
    fitted = sheet(page)
    click(view, "Zoom in")
    assert sheet(page) != fitted
    click(view, "Fit")
    assert sheet(page) == fitted
    box = canvas.bounding_box()
    page.mouse.move(box["x"] + box["width"] / 2, box["y"] + box["height"] / 2)
    page.mouse.wheel(0, -240)
    page.wait_for_function("old => document.querySelector('.schematic-canvas svg > g').getAttribute('transform') !== old", arg=fitted)
    zoomed = sheet(page)
    page.mouse.down()
    page.mouse.move(box["x"] + box["width"] / 2 + 70, box["y"] + box["height"] / 2 + 30, steps=4)
    page.mouse.up()
    assert sheet(page) != zoomed and sheet(page).split("scale")[1] == zoomed.split("scale")[1]
    expect(view.locator(".stage-node[aria-pressed=true]")).to_have_count(0)
    canvas.press("0")
    assert sheet(page) == fitted
    view.get_by_label("Wrap rows").uncheck()
    assert len(set(stages.evaluate_all("nodes => nodes.map(n => n.getAttribute('transform').split(' ')[1])"))) == 1
    view.get_by_label("Wrap rows").check()
    assert page.evaluate("asked.length") == 1

    # The keyboard reaches a gate like a button.
    stages.nth(2).focus()
    page.keyboard.press("Enter")
    inspector = view.get_by_role("complementary", name="Stage Inspector")
    expect(inspector).to_contain_text("Stage 3 of 14")
    assert page.evaluate("framesSent.length") == 0
    bottleneck.click()
    expect(bottleneck).to_have_attribute("aria-pressed", "true")
    for text in ("u_alu/fanout118", "sky130_fd_sc_hd__buf", "Cell delay", "Arrival", "Slew", "Load", "Fanout", "Net length", "Placement"):
        expect(inspector).to_contain_text(text)
    widths(page, schematic)
    fit(page, 1440, 900)
    for name in views:
        tab(page, name).click()
        expect(tab(page, name)).to_have_attribute("aria-pressed", "true")
    tab(page, views[0]).click()
    expect(page.locator(".netlist h2")).to_have_text("Synthesis Netlist Inspector")
    tab(page, views[1]).click()
    # The chosen stage stays.
    expect(inspector).to_contain_text("u_alu/fanout118")
    print("Critical path: exact row, symbols, delays, nets, pan, zoom, keyboard and four widths passed")


def cross_probes(page, url):
    mock(page, url)
    click(page, "Design Report")
    click(page, "Schematic of setup path #1")
    view = page.get_by_role("region", name="Critical Path Schematic")
    view.locator(".stage-node").nth(2).click()
    inspector = view.get_by_role("complementary", name="Stage Inspector")
    source, line = inspector.locator("dl div").filter(has=page.locator("dt", has_text="RTL")).locator("dd").inner_text().split(":")
    click(inspector, "Open RTL")
    expect(page.locator(".cm-lineNumbers .cm-activeLineGutter").locator("visible=true")).to_have_text(line)
    expect(page.locator(".sources").locator("visible=true")).to_contain_text(source)
    click(page, "Layout")
    view.locator(".stage-node.bottleneck").click()
    # This buffer was inserted by the flow, so no RTL line exists for it.
    expect(inspector.get_by_role("button", name="Open RTL", exact=True)).to_be_disabled()
    place = inspector.locator("dl div").filter(has=page.locator("dt", has_text="Placement")).locator("dd").inner_text()
    x, y = (float(n) for n in place.replace(" µm", "").split(", "))

    page.evaluate("framesSent = []; draws = 0")
    click(inspector, "Locate in 2D")
    viewport = page.locator(".viewport")
    expect(viewport).to_be_visible()
    page.wait_for_function("""([x, y]) => {
      const b = framesSent.at(-1)?.world_bounds_um;
      return b && Math.abs((b[0] + b[2]) / 2 - x - 2.5) < .2 && Math.abs((b[1] + b[3]) / 2 - y - 2) < .2;
    }""", arg=[x, y])
    # The cell stands out, with its surroundings in view.
    page.wait_for_function("(" + located + ")(document.querySelector('.signoff-overlay'))")
    left, _, right, _ = page.evaluate("framesSent.at(-1).world_bounds_um")
    assert 15 < right - left < 200
    page.wait_for_timeout(300)
    # The viewer opens right at the cell, so one frame is enough.
    assert page.evaluate("framesSent.length") == 1
    count = 1

    # Opening, panning and zooming the schematic never asks for a layout frame.
    click(page, "Netlist Inspector")
    expect(inspector).to_contain_text("u_alu/fanout118")
    click(view, "Zoom in")
    view.locator(".stage-node").first.click()
    view.get_by_role("group", name="Timing paths").locator("button").nth(1).click()
    assert page.evaluate("framesSent.length") == count
    view.get_by_role("group", name="Timing paths").locator("button").first.click()
    view.locator(".stage-node.bottleneck").click()

    # A narrow window has no room for 2D beside 3D.
    fit(page, 900)
    page.evaluate("framesSent = []; solids = []")
    click(inspector, "Inspect in 3D")
    expect(page.locator(".layout")).to_have_attribute("data-mode", "3D")
    page.wait_for_function("""([x, y]) => {
      const last = solids.at(-1), cell = last?.overlay_boxes.find(o => o.id === 'cell:u_alu/fanout118');
      return cell && cell.bounds_um[0] === x && cell.bounds_um[1] === y && last.roi_bounds_um &&
        last.roi_bounds_um[0] < x && last.roi_bounds_um[2] > x + 5 && last.roi_bounds_um[2] - last.roi_bounds_um[0] >= 25;
    }""", arg=[x, y])
    assert page.evaluate("framesSent.length") == 1
    fit(page, 1440, 900)
    click(page, "Netlist Inspector")
    page.evaluate("framesSent = []")
    click(inspector, "Inspect in 3D")
    expect(page.locator(".layout")).to_have_attribute("data-mode", "Split")
    page.wait_for_function("framesSent.length")
    page.wait_for_timeout(300)
    assert page.evaluate("framesSent.length") == 1
    # Back in 2D, the base layout is reprojected during a pan and a wheel zoom as before.
    page.get_by_role("group", name="Layout view", exact=True).get_by_role("button", name="2D", exact=True).click()
    canvas = page.get_by_label("Binary RGBA8 layout").locator("visible=true")
    expect(canvas).to_be_visible()
    page.wait_for_timeout(500)
    box = canvas.bounding_box()
    page.evaluate("framesSent = []; draws = 0; window.hold = true")
    page.mouse.move(box["x"] + 200, box["y"] + 200)
    page.mouse.down()
    page.mouse.move(box["x"] + 260, box["y"] + 230, steps=6)
    page.wait_for_function("draws > 1")
    assert page.evaluate("framesSent.length") <= 1
    page.mouse.up()
    page.mouse.wheel(0, -120)
    page.wait_for_timeout(200)
    # Without an answer, the last frame is moved. Requests do not queue up.
    assert page.evaluate("framesSent.length") <= 1
    page.evaluate("hold = false; window.release?.()")
    page.wait_for_function("framesSent.length > 1")
    page.wait_for_timeout(400)
    count = page.evaluate("framesSent.length")
    page.wait_for_timeout(400)
    assert page.evaluate("framesSent.length") == count
    print("Cross-probes: RTL line, 2D camera and highlight, 3D region and box, reprojection and no extra 2D frames passed")


def module(page, url):
    mock(page, url)
    click(page, "Layout")
    page.wait_for_function("draws > 0")
    page.wait_for_timeout(300)
    page.evaluate("framesSent = []")
    click(page, "Netlist Inspector")
    tab(page, views[2]).click()
    view = page.get_by_role("region", name="Module Schematic")
    picker = view.get_by_label("Module", exact=True)
    macros = view.locator(".stage-node").filter(has=page.locator("[data-symbol=macro]"))
    expect(macros.first).to_be_visible()
    # A submodule opens from its block.
    macros.filter(has_text="u_regs").click()
    inspector = view.get_by_role("complementary", name="Cell Inspector")
    click(inspector, "Open module")
    expect(picker).to_have_value("u_regs")
    gate = view.get_by_role("button", name="Cell value_q[3]", exact=True)
    expect(gate).to_be_visible()
    # Inputs stand on the left, registers after their logic, outputs on the right.
    at = {name: view.get_by_role("button", name=name, exact=True).bounding_box()["x"]
          for name in ("Port d[3]", "Cell value_q[3]", "Port q[3]")}
    assert at["Port d[3]"] < at["Cell value_q[3]"] < at["Port q[3]"], at
    clocks = view.get_by_label("Clock nets (1)")
    expect(view.locator(".module-net.clock")).to_have_count(0)
    clocks.check()
    expect(view.locator(".module-net.clock")).to_have_count(1)
    clocks.uncheck()
    fitted = sheet(page)
    click(view, "Zoom out")
    assert sheet(page) != fitted
    click(view, "Fit")
    gate.click()
    expect(view.locator(".module-net.linked").first).to_be_attached()
    expect(inspector).to_contain_text("sky130_fd_sc_hd__dfxtp")
    # The connections lead from gate to gate.
    inspector.locator(".connections button").first.click()
    expect(inspector.locator("strong")).not_to_have_text("value_q[3]")
    assert page.evaluate("framesSent.length") == 0
    widths(page, schematic)
    fit(page, 1440, 900)
    # The thumbnail of the overview follows the size of the window.
    page.evaluate("framesSent = []")
    view.get_by_label("Focus instance").fill("value_q[3]")
    everything = view.locator(".stage-node").count()
    click(view, "Focus")
    expect(view.locator(".schematic-tools")).to_contain_text("Around value_q[3]")
    assert 1 < view.locator(".stage-node").count() < everything
    expect(gate).to_have_attribute("aria-pressed", "true")
    assert page.evaluate("asked.at(-1).focus_instance") == "value_q[3]"
    view.get_by_label("Focus instance").fill("no_such_cell")
    click(view, "Focus")
    expect(view.get_by_role("status").filter(has_text="no_such_cell")).to_be_visible()
    click(view, "Whole module")
    expect(view.locator(".stage-node")).to_have_count(everything)
    assert page.evaluate("framesSent.length") == 0

    gate.click()
    click(inspector, "Locate in 2D")
    page.wait_for_function("framesSent.length")
    page.wait_for_function("(" + located + ")(document.querySelector('.signoff-overlay'))")
    click(page, "Netlist Inspector")
    click(inspector, "Inspect in 3D")
    page.wait_for_function("solids.at(-1)?.overlay_boxes.some(o => o.id === 'cell:value_q[3]')")
    click(page, "Netlist Inspector")
    click(inspector, "Open RTL")
    expect(page.locator(".cm-lineNumbers .cm-activeLineGutter").locator("visible=true")).not_to_have_text("1")
    print("Module schematic: layers, clock nets, focus, navigation, cross-probes and four widths passed")


def verdicts(table):
    return {row.locator("td").first.inner_text().split("\n")[0]: row.locator(".diff-pill").inner_text()
            for row in table.locator("tbody tr").all()}


def digital_diff(page, url):
    mock(page, url)
    page.evaluate("framesSent = []")
    click(page, "Run Diff")
    panel = page.get_by_role("region", name="Run Diff", exact=True)
    base, compare = panel.get_by_label("Baseline Run"), panel.get_by_label("Compare Run")
    # The latest run against the one before it.
    expect(compare).to_have_value("010")
    expect(base).to_have_value("009")
    expect(panel.locator(".diff-head .diff-pill")).to_have_text("Same sources")
    note = panel.get_by_role("note")
    for text in ("95% seed noise band (N=3, advisory)", "±0.548 ns", "Student-t prediction interval",
                 "Empirical advisory threshold from 3 seed-only runs", "5+ seed runs"):
        expect(note).to_contain_text(text)
    ppa = panel.get_by_role("table", name="PPA & Signoff")
    first = verdicts(ppa)
    assert {"Improved", "Regressed", "Within noise", "Unchanged"} <= set(first.values()), first
    wns = ppa.locator("tbody tr").first
    expect(wns).to_contain_text("WNS")
    expect(wns).to_contain_text("Within noise")
    hold = ppa.locator("tbody tr").filter(has_text="Hold WNS")
    expect(hold).to_contain_text("Regressed")
    change = wns.locator("td").nth(3).inner_text()
    click(panel, "Swap ⇄")
    expect(base).to_have_value("010")
    expect(compare).to_have_value("009")
    expect(wns).to_contain_text("Within noise")
    expect(hold).to_contain_text("Improved")
    assert wns.locator("td").nth(3).inner_text() == change.replace("+", "−")
    second = verdicts(ppa)
    assert [k for k, v in first.items() if v == "Within noise"] == [k for k, v in second.items() if v == "Within noise"]
    click(panel, "Swap ⇄")
    expect(wns).to_contain_text("Within noise")
    expect(hold).to_contain_text("Regressed")

    expect(panel.get_by_role("table", name="Timing by corner").locator("tbody tr").first).to_contain_text("→")
    paths = panel.get_by_role("table", name="Critical Path ΔSlack")
    filters = panel.get_by_role("group", name="Filter paths")
    total = paths.locator("tbody tr").count()
    shown = {"Regressions": ("Regressed", "New violation"), "New Violations": ("New violation",), "Fixed": ("Fixed",)}
    for name, allowed in shown.items():
        button = filters.get_by_role("button", name=name)
        count = int(button.locator("small").inner_text())
        button.click()
        expect(button).to_have_attribute("aria-pressed", "true")
        if count:
            expect(paths.locator("tbody tr")).to_have_count(count)
            assert set(paths.locator(".diff-pill").all_inner_texts()) <= set(allowed)
        else:
            expect(panel).to_contain_text(f"No {name.lower()} between these runs.")
    filters.get_by_role("button", name="All").click()
    expect(paths.locator("tbody tr")).to_have_count(total)
    assert page.evaluate("framesSent.length") == 0
    config = panel.get_by_role("table", name="Config & Floorplan Diff")
    expect(config).to_contain_text("extra_mk_vars.GRT_SEED")
    widths(page, run_diff)
    fit(page, 1440, 900)

    # Other settings: the changed values side by side.
    base.select_option("001")
    expect(panel.locator(".diff-head .diff-pill")).to_have_text("Sources or settings changed")
    clock = config.locator("tbody tr").filter(has_text="clock_period_ns")
    expect(clock.locator("td").nth(2)).not_to_have_text(clock.locator("td").nth(3).inner_text())
    counts = [int(filters.get_by_role("button", name=name).locator("small").inner_text()) for name in shown]
    assert sum(counts), counts
    # A run cannot be compared with itself.
    expect(base.locator("option[value='010']")).to_have_attribute("disabled", "")
    widths(page, run_diff)
    fit(page, 1440, 900)

    # Without an own choice, the selected run is compared with the one before it.
    click(page, "Run comparison")
    expect(panel).to_have_count(0)
    page.get_by_role("row").filter(has_text="8 ns · seed 2").click()
    click(page, "Run Diff")
    expect(compare).to_have_value("009")
    expect(base).to_have_value("008")
    print("Digital run diff: noise band, swap, corners, path filters, settings and four widths passed")


def analog_diff(page, url):
    mock(page, url)
    page.get_by_label("Project", exact=True).select_option("demo-opamp_top")
    click(page, "Run Diff")
    panel = page.get_by_role("region", name="Run Diff", exact=True)
    corner = panel.get_by_role("region", name="Corner ff_m40c")
    expect(corner.locator("h4 .diff-pill")).to_have_text("PASS → FAIL")
    expect(corner.get_by_role("table")).to_contain_text("Phase Margin")
    expect(corner.get_by_role("table")).to_contain_text("Regressed")
    expect(panel.get_by_role("region", name="Corner tt_25c").locator("h4 .diff-pill")).to_have_text("PASS")
    expect(panel).to_contain_text("1 with another result")
    expect(panel.get_by_role("table", name="PPA & Signoff")).to_have_count(0)
    expect(panel.get_by_role("note")).to_have_count(0)
    expect(panel.get_by_role("table", name="Config & Floorplan Diff")).to_contain_text("sim_view")
    click(panel, "Swap ⇄")
    expect(corner.locator("h4 .diff-pill")).to_have_text("FAIL → PASS")
    widths(page, run_diff)
    fit(page, 1440, 900)
    click(page, "Run Diff")
    expect(panel).to_have_count(0)
    print("Analog run diff: corner transitions, metrics, swap, toggle and four widths passed")


def stage(index, symbol, **fields):
    return dict(dict(index=index, instance_name=f"_{index:04}_", cell_type="sg13g2_" + symbol + "_1", symbol=symbol, cell_delay_ns=.3,
                     net_delay_ns=0, arrival_ns=.3 * (index + 1), delay_share_pct=33.3, is_bottleneck=index == 1), **fields)


def timing(rank, nodes, **fields):
    return dict(dict(path_id=f"setup-{rank}", rank=rank, path_type="setup", startpoint=f"a{rank}", endpoint=f"b{rank}", slack_ns=-.2 / rank,
                     data_path_delay_ns=.9, logic_levels=3, nodes=nodes, edges=[
                         dict(from_index=i, to_index=i + 1, net_name="net" + str(i) * 90, net_delay_ns=0) for i in range(len(nodes) - 1)]), **fields)


def live_paths(page, url):
    """Answers with only the required fields, those of an earlier run, and errors."""
    server = start(page, url, project, [dict(runs[0], report_snapshot_path="outputs/r1.json"), runs[1]])
    asked, answers = [], {}

    def reply(route):
        name = route.request.url.split("/api/")[1]
        asked.append((name, route.request.post_data_json))
        status, body = answers[name]
        route.fulfill(status=status, json=body)

    page.context.route("**/api/reports/*-schematic*", reply)
    critical = [dict(rank=i, path_type="setup", startpoint=f"a{i}", endpoint=f"b{i}", slack_ns=-.2 / i) for i in (1, 2, 3)]
    page.context.route("**/api/project/mychip/report*", lambda r: r.fulfill(json=dict(
        backend_id="orfs", critical_paths=critical, hierarchy_area=[], sta_corners=[])))
    page.context.route("**/api/project/mychip/netlist*", lambda r: r.fulfill(status=404, json=dict(error="not found: netlist")))
    answer = dict(project_id="mychip", warnings=["The source of these cells is not known."], paths=[
        timing(1, [stage(0, "dff", rtl_file=sources[2], rtl_line=1), stage(1, "nand"), stage(2, "dff")]), timing(2, [])])
    answers["reports/path-schematics"] = (200, answer)
    click(page, "Design Report")
    click(page, "Schematic of setup path #1")
    view = page.get_by_role("region", name="Critical Path Schematic")
    nodes = view.locator(".stage-node")
    expect(nodes).to_have_count(3)
    assert asked[0] == ("reports/path-schematics", dict(project_id="mychip", max_paths=15)), asked
    expect(view).to_contain_text("The source of these cells is not known.")
    expect(view.locator(".fanout")).to_have_count(0)
    assert "µm" not in view.locator(".path-net").first.text_content()
    nodes.nth(1).click()
    inspector = view.get_by_role("complementary", name="Stage Inspector")
    for name in ("Open RTL", "Locate in 2D", "Inspect in 3D"):
        expect(inspector.get_by_role("button", name=name, exact=True)).to_be_disabled()
    expect(inspector.get_by_role("button", name="Open report")).to_have_count(0)
    widths(page, schematic)
    fit(page, 1440, 900)
    # A path without stages, as in an earlier run, and one that the report does not have.
    view.get_by_role("group", name="Timing paths").locator("button").nth(1).click()
    expect(view).to_contain_text("The stages of this path are not available.")
    click(page, "PPA & Timing")
    click(page, "Schematic of setup path #3")
    expect(view.get_by_role("status").filter(has_text="a3 → b3")).to_contain_text("is not in this timing report")
    expect(nodes).to_have_count(3)
    # An earlier run asks for its own archive.
    click(page, "PPA & Timing")
    click(page, "Run overview")
    page.get_by_role("row").filter(has_text="Synthesis 1").click()
    click(page, "Layout")
    click(page, "Netlist Inspector")
    expect(view).to_be_visible()
    page.wait_for_timeout(200)
    assert asked[-1][1].get("run_id") == "r1", asked[-1]
    answers["reports/path-schematics"] = (404, dict(error="not found: run r1"))
    click(view, "Refresh")
    alert = page.get_by_role("alert").filter(has_text="not found")
    expect(alert).to_be_visible()
    answers["reports/path-schematics"] = (200, dict(answer, paths=[], warnings=["No timing report yet."]))
    click(alert, "Refresh")
    expect(page.locator(".layout-message")).to_contain_text("No timing report yet.")

    # The module view works without the netlist summary.
    answers["reports/module-schematic"] = (200, dict(project_id="mychip", module_name="frontend_core", nodes=[
        dict(id="port:a", instance_name="a", cell_type="input", symbol="port_in", ports=["a"]),
        dict(id="_1_", instance_name="_1_", cell_type="sg13g2_inv_1", symbol="inv", ports=["A", "Y"], rtl_file=sources[2], rtl_line=1)],
        edges=[dict(net_name="a", from_node="port:a", from_pin="a", to_node="_1_", to_pin="A")], total_cells=900, truncated=True))
    tab(page, views[2]).click()
    gates = page.get_by_role("region", name="Module Schematic")
    expect(gates.locator(".stage-node")).to_have_count(2)
    expect(gates).to_contain_text("1 of 900 cells")
    gates.get_by_role("button", name="Cell _1_").click()
    widths(page, schematic)
    fit(page, 1440, 900)
    server.files[sources[2]] = "module decoder;\nendmodule\n"
    click(gates, "Open RTL")
    expect(page.locator(".cm-content").locator("visible=true")).to_contain_text("module decoder")
    click(page, "Layout")
    answers["reports/module-schematic"] = (200, dict(project_id="mychip", module_name="frontend_core", nodes=[], edges=[], total_cells=0,
                                                     truncated=False, warnings=["No synthesized netlist yet."]))
    click(gates, "Refresh")
    expect(gates).to_contain_text("No synthesized netlist yet.")
    answers["reports/module-schematic"] = (500, dict(error="The netlist cannot be read."))
    click(gates, "Refresh")
    expect(gates.get_by_role("alert")).to_contain_text("The netlist cannot be read.")
    print("HTTP schematics: missing details, unknown paths, earlier runs, limits and errors passed")


def metric(key, unit, base, compare, verdict, **fields):
    both = base is not None and compare is not None
    return dict(dict(key=key, label=key.upper(), unit=unit, base_value=base, compare_value=compare, verdict=verdict,
                     **(dict(delta=compare - base) if both else {})), **fields)


def live_diff(page, url):
    other = dict(runs[0], run_id="l1", label="Other backend", backend_id="librelane", pdk="ihp-sg13g2")
    start(page, url, project, [*runs, other])
    asked, answer = [], {}

    def reply(route):
        body = route.request.post_data_json
        asked.append(body)
        status, fields = answer["reply"]
        route.fulfill(status=status, json=fields if status != 200 else dict(
            dict(project_id="mychip", base_label="a", compare_label="b", base_backend_id="orfs", compare_backend_id="orfs",
                 base_pdk="sky130hd", compare_pdk="sky130hd", same_sources_fingerprint=False, config_diffs=[],
                 base_run_id=body["base_run_id"], compare_run_id=body["compare_run_id"]), **fields))

    page.context.route("**/api/runs/diff", reply)
    answer["reply"] = (200, dict(warnings=["Fewer than 3 runs of this backend and PDK."], digital_metrics=[
        metric("wns_ns", "ns", .1, .2, "improved"), metric("drc_violations", "", None, 4, "changed"), metric("lvs", "", 1, None, "changed")]))
    click(page, "Run Diff")
    panel = page.get_by_role("region", name="Run Diff", exact=True)
    expect(panel.get_by_label("Baseline Run")).to_have_value("r1")
    expect(panel.get_by_label("Compare Run")).to_have_value("r2")
    assert asked == [dict(project_id="mychip", base_run_id="r1", compare_run_id="r2")], asked
    expect(panel.locator(".diff-head .diff-pill")).to_have_text("Sources not recorded")
    expect(panel).to_contain_text("Fewer than 3 runs of this backend and PDK.")
    expect(panel.get_by_role("note")).to_have_count(0)
    assert verdicts(panel.get_by_role("table", name="PPA & Signoff")) == {
        "WNS_NS ns": "Improved", "DRC_VIOLATIONS": "Compare only", "LVS": "Baseline only"}
    expect(panel).to_contain_text("Both runs used the same recorded settings.")

    # Another backend and PDK, a partial noise band and values that only exist in custom specs.
    corner = dict(corner_name="tt_" + "long_" * 12, compare_passed=True, metrics=[
        metric("slew_rate", "", 2, 2.5, "improved"), metric("a_custom_spec_with_a_very_long_name_indeed", "", None, 3, "changed")])
    answer["reply"] = (200, dict(
        compare_backend_id="librelane", compare_pdk="ihp-sg13g2", analog_corners=[corner],
        seed_noise=dict(sample_count=4, run_ids=["r1", "r2", "gone", "l1"], area_band_um2=12.5),
        path_deltas=[dict(path_type="hold", startpoint="u_" + "very_long_" * 12, endpoint="b", compare_slack_ns=-.1, status="new_violation")],
        config_diffs=[dict(section="project", key="pdk", base_value="sky130hd", compare_value="ihp-sg13g2"),
                      dict(section="floorplan", key="macro_placements", compare_value=json.dumps(dict(ram=[1, 2] * 40)))]))
    panel.get_by_label("Compare Run").select_option("l1")
    expect(panel.get_by_role("status").filter(has_text="Backend orfs → librelane")).to_contain_text("PDK sky130hd → ihp-sg13g2")
    note = panel.get_by_role("note")
    expect(note).to_contain_text("Seed noise band (N=4, advisory)")
    expect(note).not_to_contain_text("95%")
    expect(note).to_contain_text("Area ±")
    expect(note).not_to_contain_text("WNS")
    expect(panel.get_by_role("region", name="Corner tt_")).to_contain_text("PASS · Compare only")
    expect(panel.get_by_role("table", name="Critical Path ΔSlack").get_by_role("button")).to_have_text("New violation")
    expect(panel.get_by_role("table", name="Config & Floorplan Diff")).to_contain_text("Not set")
    widths(page, run_diff)
    fit(page, 1440, 900)
    answer["reply"] = (404, dict(error="not found: run r1"))
    click(panel, "Refresh run diff")
    expect(panel.get_by_role("alert")).to_contain_text("not found")
    answer["reply"] = (200, {})
    click(panel, "Swap ⇄")
    expect(panel).to_contain_text("Neither run has metrics to compare.")
    assert asked[-1] == dict(project_id="mychip", base_run_id="l1", compare_run_id="r1")
    print("HTTP run diff: missing values, other backend, partial band, long names and errors passed")


def few_runs(page, url):
    """A single run has nothing to be compared with."""
    start(page, url, project, runs[:1])
    expect(page.get_by_role("button", name="Run comparison", exact=True)).to_be_visible()
    expect(page.get_by_role("button", name="Run Diff", exact=True)).to_have_count(0)
    print("Run diff stays hidden with a single run")


def detached(page, url):
    mock(page, url)
    child = popup(page, "PPA & Timing")
    click(child, "Design Report")
    click(child, "Schematic of hold path #2")
    view = page.get_by_role("region", name="Critical Path Schematic")
    picked = view.get_by_role("group", name="Timing paths").locator("button[aria-pressed=true]")
    expect(picked).to_contain_text("hold")
    expect(picked).to_contain_text("#2")
    child.close()
    click(page, "Layout")
    child = popup(page, "Layout")
    click(child, "Netlist Inspector")
    tab(child, views[1]).click()
    child.locator(".stage-node.bottleneck").first.click()
    click(child, "Locate in 2D")
    expect(child.locator(".viewport")).to_be_visible()
    child.wait_for_function("(" + located + ")(document.querySelector('.signoff-overlay'))")
    print("Schematics from and in a detached window passed")


if __name__ == "__main__":
    main([critical_path, cross_probes, module, digital_diff, analog_diff, live_paths, live_diff, few_runs, detached])
