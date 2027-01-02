"""Run against the production bundle with python -B tests/v090_browser.py."""
import json

from playwright.sync_api import expect
from v033_browser import bodies, project, responses, runs
from v035_browser import click, fit
from v084_browser import dialog
from v085_browser import Disk, load, main
from v085ams_browser import Lab, chip


def widths(page):
    for width in (900, 1366):
        fit(page, width)
        assert not page.locator("dialog[open],.macro-dialog,.macro-file,.digital-row,.fp-card").evaluate_all(
            "els => els.filter(e => e.clientWidth && e.scrollWidth > e.clientWidth).map(e => e.className)")


def macro(name, kind):
    return dict(name=name, kind=kind, lef_path=name + ".lef", gds_path=name + ".gds")


def floorplan():
    responses["/api/floorplan/validate"] = dict(issues=[])
    responses["/api/floorplan/inspect-lef"] = dict(macro_name="core", width_um=62, height_um=40, pins=[])


def package(page, url):
    ref = macro("core", "digital")
    macros = [macro("dac", "analog"), macro("ram", "memory")]
    design = dict(project, macros=macros)
    server = Disk(page, design)
    path = "blocks/cpu/cpu.ohw"
    server.files[path] = server.ohw(design)
    page.context.route("**/api/project/open", lambda r: r.fulfill(json=dict(project=design, path=path, runs=runs)))
    responses["/api/project/mychip/checkpoints"].append(dict(node_id="finish", label="Finish", gds_path="final.gds"))
    floorplan()
    result = dict(macro_name="core", lef_path="core.lef", gds_path="core.gds", lib_paths=["core_tt.lib", "core_ss.lib"],
                  blackbox_verilog_path="core.bb.v", macro_reference=ref, width_um=62, height_um=40, pin_count=12, duration_ms=10)
    responses["/api/digital/package-macro"] = result
    load(page, url)
    click(page, "Package Digital Macro")
    box = dialog(page, "Package Digital Macro")
    box.get_by_label("Macro name").fill("core")
    expect(box.get_by_label("Output folder")).to_have_value("blocks/cpu/macros/core")
    box.get_by_label("Output folder").fill("out/core")
    expect(box.get_by_label("Generate Liberty")).to_be_checked()
    expect(box.get_by_label("Include blackbox stub")).to_be_checked()
    click(box, "Package Digital Macro")
    expect(box).to_contain_text("62 × 40 µm")
    expect(box).to_contain_text("12 pins")
    expect(box.locator(".macro-file")).to_have_count(5)
    for file in ("core.lef", "core.gds", "core_tt.lib", "core_ss.lib", "core.bb.v"):
        expect(box).to_contain_text(file)
    sent = bodies("digital/package-macro")[0]
    assert sent["macro_name"] == "core" and sent["run_id"] == "r2" and sent["output_dir"] == "out/core"
    assert sent["generate_liberty"] and sent["include_blackbox_stub"]
    click(box, "Copy summary")
    expect(box).to_contain_text("Summary copied")
    assert json.loads(page.evaluate("navigator.clipboard.readText()")) == result
    widths(page)
    click(box, "Attach to Project Macros")
    click(page, "Layout")
    click(page, "Floorplan Editor")
    expect(page.locator(".fp-card .digital-badge")).to_have_text(["Analog", "Memory", "Digital"])
    widths(page)
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk(path)["macros"] == macros + [ref]
    assert server.disk(path)["source_files"][-1] == "core.bb.v"
    print("Digital package views, summary, attachment and macro badges passed")


def handoff(page, url):
    server = Disk(page)
    ref = macro(project["top_module"], "digital")
    responses["/api/project/mychip/checkpoints"].append(dict(node_id="finish", label="Finish", gds_path="final.gds"))
    responses["/api/digital/package-macro"] = dict(macro_name=ref["name"], lef_path=ref["lef_path"], gds_path=ref["gds_path"],
        blackbox_verilog_path="", macro_reference=ref, width_um=60, height_um=30, pin_count=8, duration_ms=10)
    floorplan()
    load(page, url)
    click(page, "Package Digital Macro")
    box = dialog(page, "Package Digital Macro")
    box.get_by_label("Generate Liberty").uncheck()
    box.get_by_label("Include blackbox stub").uncheck()
    click(box, "Package Digital Macro")
    expect(box.locator(".macro-file")).to_have_count(2)
    sent = bodies("digital/package-macro")[0]
    assert not sent["generate_liberty"] and not sent["include_blackbox_stub"]
    expect(box.get_by_role("button", name="Attach to Project Macros")).to_have_count(0)
    page.keyboard.press("Escape")
    page.locator(".file-button").click()
    click(page, "Project Manager")
    parent = dict(project, id="mychip-parent", top_module="host")
    server.files["host.ohw"] = server.ohw(parent)
    page.context.route("**/api/project/open", lambda r: r.fulfill(json=dict(project=parent, path="host.ohw", runs=[])))
    page.locator(".recents button").click()
    click(page, "Layout")
    click(page, "Floorplan Editor")
    click(page, "+ Attach " + ref["name"])
    expect(page.locator(".fp-card .digital-badge")).to_have_text("Digital")
    page.keyboard.press("Control+s")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    assert server.disk("host.ohw")["macros"] == [ref]
    assert server.disk("host.ohw")["source_files"] == project["source_files"]
    print("A top-level project attached the package without adding a missing stub")


def lec(page, url):
    Disk(page, dict(project, macros=[macro("cpu", "digital"), macro("dac", "analog")]))
    result = dict(passed=True, engine="eqy", target_stage="post_synth", netlist_path="chip.v",
                  checked_points=31, unproven_points=0, duration_ms=25, detail="Proven")
    responses["/api/digital/lec"] = dict(result, blackboxed_macros=["cpu", "dac"], svf_guidance_used=True)
    load(page, url)
    expect(page.get_by_role("button", name="Package Digital Macro")).to_be_disabled()
    card = page.locator(".lec")
    toggles = [card.get_by_label(text) for text in ("Hierarchical blackbox sub-macros", "Use SVF synthesis guidance")]
    for toggle in toggles:
        expect(toggle).to_be_checked()
    click(card, "Run LEC")
    expect(card).to_contain_text("SVF guided")
    expect(card.locator("code.blue")).to_have_text(["cpu", "dac"])
    widths(page)
    for toggle in toggles:
        toggle.uncheck()
    responses["/api/digital/lec"] = result
    click(card, "Run LEC")
    expect(card).not_to_contain_text("SVF guided")
    expect(card).not_to_contain_text("Blackboxed")
    assert [(b["hierarchical_blackbox"], b["use_svf_guidance"]) for b in bodies("digital/lec")] == [(True, True), (False, False)]
    print("Hierarchical LEC toggles, result chips and legacy results passed")


def resume(page, url):
    Disk(page)
    for stage in ("cts", "route", "finish"):
        responses["/api/flow/plan"]["nodes"].append(dict(id=stage, group="Design", label=stage.upper(), status="pending"))
    responses["/api/project/mychip/checkpoints"].extend([
        dict(node_id="cts", label="Clock tree", def_path="4_cts.def"),
        dict(node_id="route", label="Route", gds_path="layout.gds")])
    load(page, url)
    expect(page.get_by_label("Hierarchical blackbox sub-macros")).not_to_be_checked()
    expect(page.locator(".resume-stage")).to_have_count(4)
    expect(page.get_by_role("button", name="Resume from Finish")).to_have_count(0)
    click(page, "Resume from Route")
    box = dialog(page, "Incremental ECO & Resume")
    expect(box).to_contain_text("4_cts.def")
    box.get_by_label("Starting stage").select_option("cts")
    expect(box).to_contain_text("3_place.odb")
    assert box.locator('[name=target_node_id] option').evaluate_all("a => a.map(o => o.value)") == ["", "cts", "route", "finish"]
    box.get_by_label("Target stage").select_option("route")
    box.get_by_label("Updated SDC").fill("../outside.sdc")
    click(box, "Resume flow")
    expect(box.get_by_role("alert")).to_contain_text("workspace-relative")
    assert not bodies("flow/run")
    box.get_by_label("Updated SDC").fill("constraints/updated.sdc")
    box.get_by_label("Inline ECO Tcl").fill("repair_timing -hold\nreport_checks")
    widths(page)
    click(box, "Resume flow")
    expect(page.locator("footer")).to_contain_text("Running")
    assert len(bodies("project/preflight")) == 1
    assert len(bodies("flow/run")) == 1
    body = bodies("flow/run")[0]
    assert body.pop("project")["id"] == project["id"]
    assert body == dict(target_node_id="route", from_node_id="cts", eco_sdc_path="constraints/updated.sdc",
                        eco_tcl="repair_timing -hold\nreport_checks")
    print("Only resumable stages offered and ECO payload survived preflight")


def panel_fix(panel, field=None):
    return dict(id=field or panel, label="Go to " + (field or panel), description="Review settings",
                action=dict(kind="open_panel", panel=panel, field=field))


def navigation(page, url):
    Disk(page, project, [dict(runs[0], succeeded=False, target_node_id="synth")])
    floorplan()
    fixes = [panel_fix(name) for name in ("macro_packager", "config", "sources", "signoff", "floorplan")]
    responses["/api/diagnostics/analyze"] = dict(diagnostics=[dict(id="pins", rule_id="macro.pin_direction", severity="error",
        title="Pin directions", summary="Check the macro pins", quick_fixes=fixes)])
    load(page, url)
    banner = page.locator(".run-banner")
    click(banner, "Go to macro_packager")
    dialog(page, "Hard Macro Packager")
    page.keyboard.press("Escape")
    expect(banner).not_to_contain_text("Applied")
    click(banner, "Open Diagnostics (1)")
    for panel, title in (("config", "Flow Config"), ("sources", "Sources"), ("signoff", "PPA & Timing"), ("floorplan", "Layout")):
        click(page.locator(".fix-list"), "Go to " + panel)
        expect(page.locator("nav").get_by_role("button", name=title, exact=True)).to_have_attribute("aria-pressed", "true")
    expect(page.locator(".floorplan")).to_be_visible()
    assert not bodies("flow/run") and not bodies("project/save")
    print("Failure banner and Diagnostics opened the packager, tabs and Floorplan Editor")


def analog(page, url):
    analyses = [dict(kind="dc", source="Vbad", start=0, stop=1, step=.1),
                dict(kind="noise", input_source="Vbad", output_node="vout", sweep_type="dec", points=10, start_hz=1, stop_hz=1e6)]
    Lab(page, chip("mixed_signal", analog_setup=dict(analyses=analyses)))
    load(page, url)
    for field in ("dc_source", "noise_input_source", None):
        fix = panel_fix("analog_setup", field) if field else panel_fix("cosim")
        responses["/api/project/preflight"] = dict(ready=False, issues=[
            dict(code="spice.unknown_source", severity="error", title="Unknown source", detail="Check source", quick_fix=fix)])
        click(page, "Run PVT")
        click(dialog(page, "Preflight"), fix["label"])
        expect(page.locator("dialog[open]")).to_have_count(0)
        if field:
            expect(page.locator(f'[data-config-key="{field}"] input')).to_be_focused()
    expect(page.locator('.waveforms[data-cosim="true"]')).to_be_visible()
    assert not bodies("flow/run")
    print("Preflight focused both Analog Setup sources and opened Co-Simulation without launching a run")


if __name__ == "__main__":
    main([package, handoff, lec, resume, navigation, analog], permissions=["clipboard-read", "clipboard-write"])
