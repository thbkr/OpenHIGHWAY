"""Run after npm run build with python -B tests/v110_browser.py."""
from base64 import b64decode

from playwright.sync_api import expect
from v035_browser import click, fit
from v070_browser import dist, probe
from v085_browser import main, project, start


stack_probe = """async path => {
  const { MockTransport } = await import(path);
  window.requests = []; window.picks = []; window.exports3d = []; window.scans = [];
  window.busy = 0; window.maxBusy = 0;
  const proto = MockTransport.prototype;
  for (const [method, calls] of Object.entries({pickLayout3d: picks, analyzeViaPillars: scans, exportLayout3dPng: exports3d})) {
    const run = proto[method];
    proto[method] = function(...args) { calls.push(args[0]); return run.apply(this, args); };
  }
  const render = proto.renderLayout3dFrame;
  proto.renderLayout3dFrame = async function(req) {
    requests.push(req);
    maxBusy = Math.max(maxBusy, ++busy);
    try {
      if (window.stall) await new Promise(resolve => window.resume = resolve);
      if (window.badFrame) return new Uint8ClampedArray(3);
      return await render.call(this, req);
    } finally { busy--; }
  };
}"""


def open_layout(page, url):
    page.goto(url.replace("mode=http", "mode=mock"))
    expect(page.locator(".thumbnail canvas")).to_be_visible()
    path = "/assets/" + next((dist / "assets").glob("mockClient-*.js")).name
    page.evaluate(probe, path)
    page.evaluate(stack_probe, path)
    click(page, "Layout")
    page.wait_for_function("draws > 0")
    return page.get_by_role("group", name="Layout view", exact=True)


def widths(page, sizes):
    for width in sizes:
        fit(page, width)
        assert page.evaluate("document.documentElement.scrollWidth === innerWidth")
        assert page.evaluate("""() => [...document.querySelectorAll(
          '.stack-view,.stack-tools,.stack-inspector,.stack-row,.stack-list,.stack-stage,.layout-modes,.marker-actions'
        )].every(e => e.scrollWidth <= e.clientWidth)""")
        expect(page.get_by_role("button", name="Split", exact=True)).to_have_count(int(width >= 1040))


def gestures(page, url):
    modes = open_layout(page, url)
    page.evaluate("framesSent = []")
    click(modes, "View in 3D")
    stage = page.locator(".stack-view")
    panel = page.locator(".stack-inspector")
    canvas = stage.locator("canvas")
    page.wait_for_function("requests.length && !busy")
    assert not page.evaluate("requests.at(-1).roi_bounds_um")
    expect(panel).to_contain_text("SKY130")
    expect(panel).to_contain_text("6.65 µm")
    canvas.click()
    expect(panel.locator(".picked-element")).to_contain_text("Hit")
    assert page.evaluate("picks.length === 1 && picks[0].project_id")
    page.wait_for_function("requests.at(-1).overlay_boxes.some(o => o.kind === 'inspect_hit')")
    click(panel, "Clear")
    for i, name in enumerate(["Iso", "Top", "X-Cut", "Y-Cut", "Low"], 1):
        canvas.press(str(i))
        expect(stage.locator(".stack-tools").get_by_role("button", name=name, exact=True)).to_have_attribute("aria-pressed", "true")
    for chip, angle in [("+Z", 89), ("+X", 2), ("+Y", 2), ("Iso", 35.264)]:
        click(stage.locator(".axis-gizmo"), chip)
        page.wait_for_function("angle => requests.at(-1).camera.pitch_deg === angle", arg=angle)
    canvas.press("p")
    click(stage, "Ortho")
    canvas.press("x")
    page.wait_for_function("requests.at(-1).dim_non_vias")
    click(stage, "X-Ray Vias")
    page.wait_for_function("!requests.at(-1).dim_non_vias && !busy")
    bounds = canvas.bounding_box()
    x, y = bounds["x"] + bounds["width"]/2, bounds["y"] + bounds["height"]/2
    page.evaluate("requests = []; window.stall = true")
    page.mouse.move(x, y)
    page.mouse.down()
    page.mouse.move(x+70, y+20, steps=8)
    page.wait_for_function("window.resume !== undefined")
    page.wait_for_timeout(180)
    assert page.evaluate("requests.length === 1 && requests[0].interactive")
    page.mouse.up()
    page.wait_for_timeout(200)
    page.evaluate("stall = false; resume()")
    page.wait_for_function("requests.length > 1 && !requests.at(-1).interactive && !busy")
    assert page.evaluate("""requests.length === 2 && maxBusy === 1 && picks.length === 1 &&
      requests[0].width_px === Math.round(requests[1].width_px * .55) &&
      requests[1].camera.yaw_deg !== 45""")
    page.mouse.down(button="right")
    page.mouse.move(x, y, steps=3)
    page.mouse.up(button="right")
    page.wait_for_function("requests.at(-1).camera.target_um[0] !== 100")
    before = page.evaluate("requests.at(-1).camera.distance_um")
    page.mouse.wheel(0, -90)
    page.wait_for_function("d => requests.at(-1).camera.distance_um < d && !requests.at(-1).interactive", arg=before)
    canvas.press("f")
    for label in ["Z-Scale", "Explode", "X min", "Y min", "Z min"]:
        page.get_by_role("slider", name=label, exact=True).press("ArrowRight")
    page.wait_for_function("""() => {
      const r = requests.at(-1);
      return !r.interactive && r.z_scale === 7 && r.explode_factor === .01 &&
        r.clip.x_min_frac === .01 && r.clip.y_min_frac === .01 && r.clip.z_min_frac === .01;
    }""")
    click(panel, "Reset Slice")
    click(panel, "Vias Only")
    page.wait_for_function("requests.at(-1).visible_layers.length && requests.at(-1).visible_layers.every(l => l[1] === 44)")
    click(panel, "All")
    click(stage, "Substrate")
    page.wait_for_function("!busy && !requests.at(-1).show_substrate")
    before = canvas.evaluate("c => c.toDataURL()")
    panel.get_by_label("3D Floor Heatmap").select_option(label="IR Drop")
    page.wait_for_function("requests.at(-1).heatmap?.kind === 'ir_drop' && !busy")
    assert before != canvas.evaluate("c => c.toDataURL()")
    click(panel, "Scan Via Pillars")
    expect(panel).to_contain_text("Single-cut risks")
    panel.get_by_label("Highlight Pillars").check()
    panel.get_by_label("Single-cut only").check()
    expect(panel.locator(".stack-list button").filter(has_text="vp-")).to_have_count(2)
    panel.locator("button").filter(has_text="vp-1").click()
    page.wait_for_function("""requests.at(-1).roi_bounds_um?.join() === '92,92,108,108' &&
      requests.at(-1).overlay_boxes.some(o => o.kind === 'via_pillar')""")
    click(stage, "Export PNG")
    expect(stage.get_by_role("status").filter(has_text="Simulated PNG")).to_be_visible()
    assert page.evaluate("exports3d.length === 1 && !exports3d[0].interactive")
    page.wait_for_function("!requests.at(-1).interactive && !busy")
    click(panel, "Scan Via Pillars")
    assert page.evaluate("scans.at(-1).roi_bounds_um.join() === '92,92,108,108'")
    page.evaluate("window.badFrame = true")
    click(stage, "Full Die")
    expect(stage.get_by_role("alert")).to_contain_text("RGBA8")
    page.evaluate("badFrame = false")
    click(stage, "Persp")
    expect(stage.get_by_role("alert")).to_have_count(0)
    assert page.evaluate("framesSent.length") == 0
    for width in (900, 1280, 1440, 1600):
        widths(page, (width,))
        page.evaluate("framesSent = []")
        click(modes, "2D")
        expect(page.get_by_label("Binary RGBA8 layout").locator("visible=true")).to_be_visible()
        click(modes, "3D")
        expect(panel).to_contain_text("SKY130")
        page.wait_for_timeout(150)
        assert page.evaluate("framesSent.length") == 0, width
    print("3D pick, camera, coalescing, slice, heatmap, pillar drill-down, PNG and error recovery passed")


def split(page, url):
    modes = open_layout(page, url)
    click(page, "Zoom in")
    page.wait_for_function("framesSent.at(-1).world_bounds_um[1] > 0")
    click(modes, "Split")
    page.wait_for_function("requests.at(-1)?.roi_bounds_um && !busy")
    click(page, "Zoom in")
    click(modes, "Sync 2D → 3D")
    page.wait_for_function("""() => {
      const b = framesSent.at(-1).world_bounds_um;
      return requests.at(-1).roi_bounds_um.every((n,i) => Math.abs(n-b[i]) < .001);
    }""")
    click(page.locator(".viewport"), "Fit")
    page.wait_for_timeout(250)
    page.evaluate("framesSent = []")
    page.locator(".stack-inspector button").filter(has_text="M2 spacing").click()
    page.wait_for_function("requests.at(-1).roi_bounds_um?.join() === '25.5,37.5,55.5,67.5'")
    assert page.locator(".signoff-overlay").evaluate("""c => {
      const data = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
      return data.some((n,i) => i%4===0 && n===69 && data[i+1]===239 && data[i+2]===255);
    }""")
    assert page.evaluate("framesSent.length === 0")
    panel = page.locator(".stack-inspector")
    panel.get_by_label("DRC", exact=True).uncheck()
    page.wait_for_function("requests.at(-1).overlay_boxes.every(o => o.kind !== 'drc_violation')")
    panel.get_by_label("Timing", exact=True).check()
    page.wait_for_function("requests.at(-1).overlay_boxes.some(o => o.kind === 'timing_path')")
    panel.get_by_label("Show 3D Markers").uncheck()
    page.wait_for_function("requests.at(-1).overlay_boxes.length === 0")
    click(modes, "2D")
    click(page, "3D · M2 spacing")
    expect(page.locator(".layout")).to_have_attribute("data-mode", "Split")
    page.wait_for_function("requests.at(-1).overlay_boxes.some(o => o.id === 'drc-1' && o.layer_hint === 'met2')")
    widths(page, (1280, 1440, 1600, 900))
    expect(page.locator(".layout")).to_have_attribute("data-mode", "3D")
    click(modes, "2D")
    click(page, "3D · Via enclosure")
    expect(page.locator(".layout")).to_have_attribute("data-mode", "3D")
    page.wait_for_function("requests.at(-1).roi_bounds_um?.join() === '136,62.5,166,92.5'")
    print("Split sync, cyan ROI, zero extra 2D frames, marker jumps and four widths passed")


def analog(page, url):
    page.goto(url.replace("mode=http", "mode=mock"))
    page.get_by_label("Project", exact=True).select_option("demo-opamp_top")
    click(page, "Layout")
    click(page, "demo_soc")
    click(page, "3D")
    expect(page.locator(".stack-inspector")).to_contain_text("SKY130")
    expect(page.locator(".stack-view canvas")).to_be_visible()
    widths(page, (900, 1280, 1440, 1600))
    print("Analog 3D layout passed")


def mixed_http(page, url):
    start(page, url, dict(project, domain="mixed_signal"))
    document_id = "3_place.def"
    stack = dict(document_id=document_id, stack_source="generic_inferred", total_height_um=1, layers=[])
    page.route("**/api/viz/stack?*", lambda route: route.fulfill(json=stack))
    rendered = []

    def render(route):
        req = route.request.post_data_json
        rendered.append(req)
        pixels = bytes([34, 62, 91, 255]) * (req["width_px"] * req["height_px"])
        route.fulfill(body=pixels, content_type="application/octet-stream")

    page.route("**/api/viz/frame", render)
    page.route("**/api/viz/render3d", render)
    click(page, "Layout")
    page.get_by_label("Stage checkpoint").select_option(document_id)
    click(page, "3D")
    expect(page.locator(".stack-inspector")).to_contain_text("Generic")
    page.wait_for_function("""() => document.querySelector('.stack-stage canvas')
      ?.getContext('2d').getImageData(0,0,1,1).data[0] === 34""")
    png = b64decode(page.locator(".stack-stage canvas").evaluate("c => c.toDataURL().split(',')[1]"))
    page.route("**/api/viz/render3d/png", lambda route: route.fulfill(body=png, content_type="image/png"))
    with page.expect_download() as download, page.expect_request("**/api/viz/render3d/png") as request:
        click(page, "Export PNG")
    assert request.value.post_data_json == rendered[-1]
    assert download.value.suggested_filename == "mychip-3d.png"
    assert download.value.path().read_bytes() == png
    print("Mixed-signal HTTP binary frame and PNG download passed")


if __name__ == "__main__":
    main([gestures, split, analog, mixed_http])
