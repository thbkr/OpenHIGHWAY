"""Run after npm run build with python -B tests/v121_browser.py."""
from playwright.sync_api import expect

from v033_browser import responses
from v035_browser import click
from v085_browser import Disk, load, main, start
from v120_browser import widths


def audits(page, url):
    Disk(page)
    cdc_note = "Advisory RTL pre-check. Inspect unexpanded macros with a synthesized netlist."
    sdc_note = "Advisory hazard pre-check. Verify timing closure in OpenSTA."
    responses["/api/rtl/cdc-audit/latest"] = dict(engine="rust_structural", incomplete=True,
        passed=False, coverage_note=cdc_note, clocks=[], matrix=[], resets=[], violations=[], duration_ms=2,
        warnings=["Unexpanded register macro FF."])
    target = "top/" + "long_instance_name/" * 15 + "q"
    codes = ["overbroad_false_path", "disabled_timing_arc", "self_exclusive_clock_group"]
    responses["/api/digital/sdc-audit/latest"] = dict(passed=False, coverage_note=sdc_note,
        defined_clocks=[], unconstrained_endpoints=0, summary="Dangerous constraints",
        issues=[dict(severity="error", code=code, title="Timing path masked", port_or_pin=target,
                     detail="Check " + target) for code in codes])
    load(page, url)
    cdc = page.get_by_role("region", name="CDC / RDC Audit")
    sdc = page.get_by_role("region", name="SDC Constraint Audit")
    expect(cdc.locator(".digital-badge")).to_have_text(["rust_structural", "Advisory", "Incomplete"])
    expect(cdc).to_contain_text("Violations · 0/0")
    expect(cdc.get_by_text(cdc_note, exact=True)).to_be_visible()
    expect(sdc.locator(".digital-row").filter(has_text="Dangerous constraints").locator(".digital-badge")).to_have_text(
        ["Fail", "Advisory"])
    expect(sdc.get_by_text(sdc_note, exact=True)).to_be_visible()
    issues = sdc.get_by_role("table", name="SDC issues")
    for code in codes:
        row = issues.locator("tbody tr").filter(has_text=code)
        expect(row.locator(".digital-badge.red")).to_have_text("error")
        expect(row).to_contain_text("Check " + target)
    widths(page, ".audit-panels,.audit,.audit .digital-row,.audit .digital-table,.audit table,.audit td")
    print("Incomplete CDC and dangerous SDC results show advisory scope and wrap at four widths")


def trust(page, url):
    start(page, url)
    click(page, "TRR Report")
    dialog = page.get_by_role("dialog")
    note = dialog.locator(".tapeout > small.muted")
    expect(note).to_contain_text("External signoff engines · OpenSTA, Magic/KLayout, Netgen, Yosys LEC")
    expect(note).to_contain_text("Built-in advisory pre-checks · CDC/RDC, SDC")
    widths(page, "dialog,.tapeout,.tapeout > small")
    print("The TRR modal distinguishes signoff engines from advisory pre-checks")


if __name__ == "__main__":
    main([audits, trust])
