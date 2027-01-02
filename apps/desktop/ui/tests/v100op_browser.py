"""Run after npm run build with python -B tests/v100op_browser.py."""
from playwright.sync_api import expect
from v035_browser import fit
from v085_browser import load, main
from v085ams_browser import Lab, chip, corner, record
from v0912_browser import widths


def scrolling_devices(page, url):
    Lab(page, chip(), [record("op", [corner("tt", 1.8)])])
    rows = [dict(instance=f"xm{i:02}", model="nshort_model" if i % 2 else "pshort_model",
                 device_type="nmos" if i % 2 else "pmos", region="saturation",
                 id_ua=-5.22e-12, vgs_v=-0.090729, vds_v=-0.066264, vth_v=0.017587,
                 vdsat_v=0.20842, headroom_v=-0.004630000000000009, gm_us=-4.44e-16,
                 gm_id=8.673379999999999e-12, ro_kohm=68415000000000, cgg_ff=8.6734e-12)
            for i in range(26)]
    page.route("**/api/analog/op-report*", lambda route: route.fulfill(json=dict(
        corner="tt", available_corners=["tt"], devices=rows)))
    load(page, url)
    wrap = page.locator(".ade-op .table-wrap")
    body = wrap.locator("tbody tr")
    expect(body).to_have_count(26)
    expect(body.first.locator("td:nth-child(n+4)")).to_have_text([
        "-5.2e-12", "-0.09073", "-0.06626", "0.01759", "0.2084",
        "-4.63e-3", "-4.4e-16", "8.67e-12", "6.84e13", "8.67e-12"])
    expect(body.first.locator('[data-label="Headroom"]')).to_have_attribute("title", "-0.00463")
    expect(body.first.locator('[data-label="gm/Id"]')).to_have_attribute("title", "8.67338e-12")
    page.evaluate("document.fonts.ready")
    heading = wrap.get_by_role("button", name="Headroom")
    for width in widths:
        fit(page, width, 900)
        expect(page.locator(".navigator")).to_be_visible()
        assert wrap.evaluate("e => e.scrollHeight > e.clientHeight && e.offsetWidth > e.clientWidth")
        if width not in (1280, 1440):
            continue
        models = body.locator('td[data-label="Model"]')
        assert models.evaluate_all("""cells => cells.every(e => {
          const br = e.querySelector("wbr");
          if (!br || !br.previousSibling.data.endsWith("_") || br.nextSibling.data !== "model") return false;
          const range = document.createRange();
          range.selectNodeContents(br.previousSibling);
          const separator = range.getBoundingClientRect().top;
          range.selectNodeContents(br.nextSibling);
          return range.getClientRects().length === 1 && range.getBoundingClientRect().top > separator;
        })"""), width
        for sorted_by_headroom in (False, True):
            if sorted_by_headroom:
                heading.click()
            cells = body.locator("td:nth-child(n+4)").or_(heading)
            expect(cells).to_have_count(261)
            bad = cells.evaluate_all("""cells => cells.filter(e => {
              const range = document.createRange();
              range.selectNodeContents(e);
              const box = (e.closest("th") || e).getBoundingClientRect();
              const text = range.getBoundingClientRect();
              const lines = new Set(Array.from(range.getClientRects(), r => Math.round(r.top)));
              return lines.size !== 1 || text.left < box.left ||
                text.right > box.right || e.scrollWidth > e.clientWidth;
            }).map(e => [e.textContent, e.clientWidth, e.scrollWidth])""")
            assert not bad, (width, bad[:5])
        wrap.get_by_role("button", name="Instance").click()
    print("Flow Navigator and scrollbar visible, 260 numeric cells and Headroom fit on one line")


if __name__ == "__main__":
    main([scrolling_devices], show_scrollbars=True)
