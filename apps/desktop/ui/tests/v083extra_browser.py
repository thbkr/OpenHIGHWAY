"""Run against the production bundle with python -B tests/v083extra_browser.py."""
import json
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from shutil import which
from threading import Thread
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright
from v033_browser import bodies, project, responses, runs, serve, stamp
from v035_browser import click, fit, popup
from v070_browser import dist
from v082_browser import create_mixed


def manager(page):
    page.locator(".file-button").click()
    click(page, "Project Manager")
    expect(page.locator(".manager")).to_be_visible()


def exercise(page, url, console_errors):
    chip = dict(project, backend_id="librelane", pdk="sky130A")
    metrics = dict(runs[1]["metrics"], digital=dict(total_power_mw=15.4))
    history = [dict(runs[1], metrics=metrics, backend_id="librelane", pdk="sky130A")]
    proof = dict(engine="eqy", passed=True, checked_points=62, unproven_points=0, detail="Saved proof",
                 target_stage="post_synth", duration_ms=130, netlist_path="gate.v", report_path="proof.rpt")
    saved = {"post_synth": proof}
    reads = []
    responses.update({
        "/api/backends": responses["/api/backends"] + [dict(id="librelane", supported_domains=["digital"],
                                                          supported_pdks=["sky130A"])],
        "/api/schema/librelane": dict(backend_id="librelane", sections=[]),
        "/api/flow/plan": dict(responses["/api/flow/plan"], backend_id="librelane"),
        "/api/project/open": dict(responses["/api/project/open"], project=chip, runs=history),
        "/api/project/mychip/report": dict(backend_id="librelane", critical_paths=[], hierarchy_area=[],
            power=dict(total_mw=12.8), sta_corners=[dict(corner_name="nom_tt", total_power_mw=12.8, passed=True),
                                                    dict(corner_name="max_ff", total_power_mw=15.4, passed=True)]),
    })

    def files(route):
        path = parse_qs(urlsplit(route.request.url).query)["path"][0]
        if path.endswith(".ohw"):
            # The version on disk, which later saves are compared with.
            return route.fulfill(json=dict(path=path, content=json.dumps(dict(format_version=1, project=chip))))
        reads.append(path)
        for stage, result in saved.items():
            if path == f".openhighway-work/mychip/lec/lec_{stage}.json":
                return route.fulfill(json=dict(path=path, content=json.dumps(dict(result=result))))
        route.fulfill(status=404, json=dict(error="not found"))

    sockets = []
    page.context.route("**/api/**", serve)
    page.context.route("**/api/files/read?*", files)
    page.context.route_web_socket("**/api/events", lambda ws: sockets.append(ws))
    page.goto(url + "?mode=http")
    click(page, "Environment Doctor")
    modal = page.get_by_role("dialog")
    expect(modal.locator(".doctor")).to_contain_text("Ready")
    with page.expect_response("**/api/doctor"):
        modal.get_by_label("Target").select_option("docker")
    for backend in ("spice", "librelane", "orfs"):
        with page.expect_response("**/api/doctor"):
            modal.get_by_label("Backend").select_option(backend)
        assert bodies("doctor")[-1] == dict(target=dict(kind="docker", image="", mounts=[]), backend_id=backend)
    with page.expect_response("**/api/doctor"):
        modal.get_by_label("Target").select_option("local")
    assert bodies("doctor")[-1]["target"] == dict(kind="local")
    click(modal, "Close")
    page.locator(".recents button").click()
    expect(page.locator(".lec")).to_contain_text("62 checked")
    assert reads == [f".openhighway-work/mychip/lec/lec_{stage}.json" for stage in ("post_pnr", "post_synth")]
    expect(page.locator(".metrics")).to_contain_text("Worst STA corner")
    click(page, "Design Report")
    expect(page.locator(".power-report")).to_contain_text("STA corner · nom_tt")
    click(page, "Run overview")
    click(page, "Doctor")
    expect(modal.get_by_label("Backend")).to_have_value("librelane")
    modal.get_by_label("Backend").select_option("spice")
    click(modal, "Close")
    expect(page.get_by_label("Backend", exact=True)).to_have_value("librelane")
    expect(page.get_by_label("Unsaved project")).to_have_count(0)
    page.locator(".file-button").click()
    click(page, "Clean Build")
    expect(modal.get_by_label("Keep run history")).to_be_checked()
    expect(modal).to_contain_text("saved Auto-Tune trial directories")
    click(modal, "Cancel")
    saved["post_pnr"] = dict(proof, engine="yosys_equiv", target_stage="post_pnr", checked_points=81)
    page.reload()
    expect(page.locator(".lec")).to_contain_text("81 checked")
    expect(page.locator(".logs")).to_contain_text("Restored r2")
    expect(page.locator(".session-note")).to_have_count(0)
    assert len(bodies("project/open")) == 2
    print("Doctor selection, power basis, Clean Build, F5, archived logs and both saved proof stages passed")

    active = dict(tune_id="tune", project_id=chip["id"], backend_id="librelane", pdk="sky130A",
                  objective="min_area", started_at=stamp, max_trials=10, completed_trials=2,
                  trials=[dict(index=3, overrides=dict(FP_CORE_UTIL=47), rationale="Explore", status="running")],
                  converged=False, cancelled=False, completed=False, knobs=[])
    responses["/api/autotune"] = [active]
    saved.clear()
    reads.clear()
    page.reload()
    expect(page.locator("footer")).to_contain_text("Auto-Tuning · Trial 3 / 10")
    click(page, "Sweep")
    click(page, "Auto-Tune")
    expect(page.locator(".active-trial")).to_contain_text("FP_CORE_UTIL = 47")
    expect(page.locator(".running-trial")).to_contain_text("FP_CORE_UTIL = 47")
    for width in (900, 1280, 1600):
        fit(page, width)
    click(page, "Split View")
    fit(page, 900)
    click(page, "Split View")
    assert len(reads) == 2
    assert not console_errors, console_errors
    sockets[-1].send(json.dumps(dict(event="auto_tune_updated", run=dict(active, completed=True, trials=[]))))
    expect(page.locator("footer")).to_contain_text("Ready")
    expect(page.locator(".active-trial")).to_have_count(0)
    responses["/api/autotune"] = []
    manager(page)
    page.reload()
    expect(page.locator(".manager")).to_be_visible()
    assert len(bodies("project/open")) == 3
    responses["/api/project/open"]["runs"] = []
    page.locator(".recents button").click()
    expect(page.locator(".session-note")).to_contain_text("No live logs yet")
    expect(page.locator(".session-note button")).to_have_count(0)
    page.route("**/api/project/open", lambda r: r.abort())
    page.reload()
    expect(page.locator(".manager")).to_be_visible()
    assert page.evaluate("sessionStorage.getItem('openhighway.project.http')") is None
    expect(page.get_by_role("alert")).to_have_count(0)
    print("Active tuning, missing LEC files without console errors, Project Manager and failed reload passed")


def mock(page, url, console_errors):
    page.goto(url + "?mode=mock")
    expect(page.locator(".metrics")).to_contain_text("Latest reporting stage")
    child = popup(page, "PPA & Timing")
    click(child, "Design Report")
    expect(child.locator(".power-report")).to_contain_text("STA corner")
    for width in (520, 1120):
        fit(child, width)
    child.close()
    click(page.locator(".lec"), "Run LEC")
    expect(page.locator(".lec")).to_contain_text("128 checked")
    page.locator(".file-button").click()
    page.locator(".file-menu").get_by_role("button", name="Save As…").click()
    modal = page.get_by_role("dialog")
    modal.get_by_label("New project path").fill("proof.ohw")
    click(modal, "Save As")
    expect(page.locator("footer")).to_contain_text("proof.ohw")
    page.reload()
    expect(page.locator(".lec")).to_contain_text("Saved · Post-Synthesis")
    expect(page.locator(".lec")).to_contain_text("128 checked")
    create_mixed(page)
    expect(page.locator("footer")).to_contain_text("mixed.ohw")
    page.reload()
    expect(page.locator("footer")).to_contain_text("mixed.ohw")
    manager(page)
    page.reload()
    expect(page.locator(".manager")).to_be_visible()
    assert not console_errors, console_errors
    print("Detached report, mixed-signal mock reload and explicit return to Project Manager passed")


if __name__ == "__main__":
    handler = partial(SimpleHTTPRequestHandler, directory=dist)
    with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server, sync_playwright() as pw:
        Thread(target=server.serve_forever, daemon=True).start()
        browser = pw.chromium.launch(executable_path=which("chromium"))
        for case in (exercise, mock):
            page = browser.new_page(viewport={"width": 1440, "height": 900})
            page.set_default_timeout(6000)
            errors, console_errors = [], []
            page.on("pageerror", lambda e: errors.append(str(e)))
            page.on("console", lambda m: console_errors.append(m.text) if m.type == "error" else None)
            case(page, f"http://127.0.0.1:{server.server_port}/", console_errors)
            assert not errors, errors
            page.close()
        browser.close()
        server.shutdown()
