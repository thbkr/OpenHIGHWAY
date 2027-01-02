"""Run after npm run build with python -B tests/v0810_browser.py."""
from playwright.sync_api import expect
from v035_browser import click
from v085_browser import load, main
from v085ams_browser import Lab, chip, netlist


def bare_amplifier(page, url):
    server = Lab(page, chip(top_module="opamp"))
    server.files[netlist] = """* Bare amplifier
.subckt opamp inp inn out vdd vss
Egain out vss inp inn 1e5
.ends opamp
"""
    load(page, url)
    click(page, "Flow Config")
    setup = page.locator(".ade-setup")
    run = page.get_by_role("button", name="Run PVT", exact=True)
    setup.get_by_role("checkbox", name="DC", exact=True).check()
    dc = setup.get_by_label("Source", exact=True)
    expect(dc).to_have_value("Vin")
    expect(run).to_be_enabled()

    setup.get_by_role("checkbox", name="Noise", exact=True).check()
    source = setup.get_by_label("Input source")
    output = setup.get_by_label("Output node")
    expect(source).to_have_value("Vin")
    expect(output).to_have_value("out")
    for field in (dc, source):
        assert field.evaluate("el => Array.from(el.list.options, o => o.value)") == ["Vin", "Vsupply"]
    assert output.evaluate("el => Array.from(el.list.options, o => o.value)") == ["out", "inp", "inn", "vdd"]
    expect(setup.locator("input:invalid")).to_have_count(0)
    expect(run).to_be_enabled()
    print("Bare opamp DC and Noise are ready to run with the generated ADE sources and nodes")


if __name__ == "__main__":
    main([bare_amplifier])
