import { after, test } from "node:test";
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createServer } from "vite";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

const vite = await createServer({ configFile: false, optimizeDeps: { noDiscovery: true }, esbuild: { jsx: "automatic" },
  server: { middlewareMode: true, hmr: false, watch: null } });
after(() => vite.close());
const load = path => vite.ssrLoadModule("/src/" + path);
const { createClient } = await load("transport/client.ts");
const { projects: [project] } = await load("demo.ts");
const { applyBounds, detectedPower, editorPlan, insetCore, layoutSources, parseRect, seedPower } = await load("floorplan.ts");
const { Modal } = await load("Modal.tsx");

const macro = { name: "ram_pdn", lef_path: "macros/ram_pdn.lef", gds_path: "macros/ram_pdn.gds" };
const instance = { instance_name: "u_bank", macro_name: macro.name, orientation: "N", x_um: 100, y_um: 120 };
const chip = { ...project, macros: [macro], floorplan: { macro_placements: [instance], io_pin_groups: [], snap_grid_um: 2 } };

test("modal close icons have a fixed 16px stroke icon and toolbar hiding only targets direct buttons", async () => {
  for (const title of ["Deep Scan (slang)", "Environment Doctor", "Create New Project", "Configure Simulation"]) {
    const html = renderToStaticMarkup(createElement("div", { className: "strip source-tools" },
      createElement(Modal, { title, close() {} })));
    assert.match(html, /<button type="button" class="push modal-close" aria-label="Close"><svg [^>]*width="16" height="16"/);
    assert.match(html, /stroke="currentColor".*lucide-x.*<path/);
  }
  for (const file of ["style.css", "docking.css"]) {
    const css = await readFile(new URL("../src/" + file, import.meta.url), "utf8");
    assert.doesNotMatch(css, /\.source-tools\s+\.lucide\s*\{\s*display:\s*none/);
    if (file === "style.css") assert.match(css, /\.modal-close > svg\.lucide\s*\{\s*display: block; width: 16px; height: 16px;/);
  }
});

test("config bounds seed ORFS and LibreLane editors without changing existing plans", async () => {
  const client = await createClient();
  const die = [10, 5, 399.9, 394.9], core = [20, 15, 380, 380];
  for (const [backend_id, config] of [
    ["orfs", { die_area: " 10  5\t399.9 394.9 ", core_area: core.join(" ") }],
    ["librelane", { DIE_AREA: die, CORE_AREA: "[20, 15, 380, 380]" }],
  ]) {
    const input = { ...chip, backend_id, config };
    assert.deepEqual(editorPlan(input).die_area_um, die);
    assert.deepEqual(editorPlan(input).core_area_um, core);
    assert.equal(input.floorplan.die_area_um, undefined);
    const explicit = { ...chip.floorplan, die_area_um: [0, 0, 200, 300], core_area_um: [10, 10, 190, 290] };
    assert.deepEqual(editorPlan({ ...input, floorplan: explicit }), explicit);
    const { files } = await client.previewConfig(input);
    if (backend_id === "orfs") assert.match(files["config.mk"], /DIE_AREA = 10 5 399.9 394.9/);
    else assert.deepEqual(JSON.parse(files["config.json"]).CORE_AREA, core);
  }
  for (const invalid of [[null, 0, 12, 12], "1 2 3", "0,,5,6", "10 10 1 2", "0 0 NaN 100"])
    assert.equal(parseRect(invalid), undefined);
});

test("import prefers final project layouts, retains a nonzero origin and updates explicit settings", async () => {
  const docs = ["5_route.def", "1_synth.odb", "6_final.gds", "2_floorplan.def", "6_final.def", "6_final.def"];
  assert.deepEqual(layoutSources(docs, ["macro.gds", "demo_soc"]), ["6_final.def", "6_final.gds", "5_route.def", "2_floorplan.def"]);
  assert.deepEqual(layoutSources([], ["chip/2_floorplan.def", "chip/5_route.def", "ram.gds"]), ["chip/5_route.def", "chip/2_floorplan.def"]);
  const die = [10, 20, 399.9, 409.9];
  assert.deepEqual(insetCore(die), [29.495, 39.495, 380.405, 390.405]);
  assert.deepEqual(insetCore([5, 10, 405, 210]), [15, 20, 395, 200]);
  const next = applyBounds({ ...chip, config: { die_area: "0 0 50 60", core_area: "5 5 45 55", clock_port: "clk" } },
    die, insetCore(die));
  assert.deepEqual(next.floorplan, { ...chip.floorplan, die_area_um: die, core_area_um: insetCore(die) });
  assert.deepEqual(next.config, { die_area: die.join(" "), core_area: insetCore(die).join(" "), clock_port: "clk" });
  const client = await createClient();
  await client.saveProject("bounds.ohw", next);
  assert.deepEqual((await client.openProject("bounds.ohw")).project.floorplan, next.floorplan);
});

test("LEF supply declarations take priority over canonical names, and refresh preserves manual edits and opt-outs", async () => {
  const client = await createClient();
  const lef_path = "rails.lef";
  await client.writeWorkspaceFile(lef_path, `MACRO rails
    SIZE 20 BY 50 ;
    PIN VDD END VDD
    PIN railA USE POWER ; END railA
    PIN railB USE POWER ; END railB
    PIN VSS USE SIGNAL ; END VSS
    PIN low USE GROUND ; END low
    END rails`);
  const info = await client.inspectMacroLef({ lef_path });
  assert.deepEqual(info.power_pins, ["railA", "railB"]);
  assert.deepEqual(info.ground_pins, ["low"]);
  assert.deepEqual(detectedPower(info), { vdd_pin: "railA", gnd_pin: "low", connect_pdn: true });
  assert.equal(detectedPower({ power_pins: ["VDD"] }), undefined);
  await client.writeWorkspaceFile(lef_path, "MACRO rails SIZE 20 BY 50 ; PIN vddce END vddce PIN VsSe END VsSe END rails");
  const fallback = await client.inspectMacroLef({ lef_path });
  assert.deepEqual(detectedPower(fallback), { vdd_pin: "vddce", gnd_pin: "VsSe", connect_pdn: true });
  const edited = { ...macro, lef_path, power: { vdd_pin: "custom", gnd_pin: "gnd", connect_pdn: false } };
  const seeded = seedPower([edited, { ...macro, lef_path, power: null }], new Map([[lef_path, info]]));
  assert.equal(seeded[0], edited);
  assert.deepEqual(seeded[1].power, detectedPower(info));
});

test("PDN edits persist and update ORFS Tcl and LibreLane connections, including overrides and disabled mappings", async () => {
  const client = await createClient();
  const info = await client.inspectMacroLef({ lef_path: macro.lef_path });
  const power = detectedPower(info);
  assert.deepEqual(power, { vdd_pin: "vccd1", gnd_pin: "vssd1", connect_pdn: true });
  const design = { ...chip, macros: [{ ...macro, power: { ...power, vdd_pin: "VCCA" } }] };
  await client.saveProject("pdn.ohw", design);
  const saved = (await client.openProject("pdn.ohw")).project;
  assert.deepEqual(saved.macros, design.macros);
  const { files } = await client.previewConfig(saved);
  assert.match(files["config.mk"], /export PDN_TCL = pdn_macros.tcl/);
  assert.ok(files["pdn_macros.tcl"].includes("-net VPWR -inst_pattern {^u_bank$} -pin_pattern {^VCCA$} -power"));
  assert.ok(files["pdn_macros.tcl"].includes("-pin_pattern {^vssd1$} -ground"));
  const libre = { ...saved, backend_id: "librelane", pdk: "gf180mcuD" };
  const connections = async input => JSON.parse((await client.previewConfig(input)).files["config.json"]).PDN_MACRO_CONNECTIONS;
  assert.deepEqual(await connections(libre), ["u_bank VDD VSS VCCA vssd1"]);
  assert.deepEqual(await connections({ ...libre, pdk: "sky130A" }), ["u_bank VPWR VGND VCCA vssd1"]);
  const off = [{ ...macro, power: { ...power, connect_pdn: false } }];
  assert.equal(await connections({ ...libre, macros: off }), undefined);
  assert.equal((await client.previewConfig({ ...saved, macros: off })).files["pdn_macros.tcl"], undefined);
  const custom = { extra_mk_vars: { PDN_TCL: "user.tcl" } };
  const manual = (await client.previewConfig({ ...saved, config: custom })).files;
  assert.equal(manual["pdn_macros.tcl"], undefined);
  assert.match(manual["config.mk"], /PDN_TCL = user.tcl/);
  const overrides = { extra_json: { PDN_MACRO_CONNECTIONS: ["user"] } };
  assert.deepEqual(await connections({ ...libre, config: overrides }), ["user"]);
  await assert.rejects(client.previewConfig({ ...saved, macros: [{ ...macro, power: { ...power, vdd_pin: "VDD;exit" } }] }));
  const warning = await client.validateFloorplan({ project: chip });
  assert.equal(warning.valid, true);
  assert.equal(warning.issues[0].code, "macro_missing_power_pins");
  assert.equal(warning.issues[0].severity, "warning");
  for (const input of [saved, { ...chip, config: custom }, { ...libre, macros: [macro], config: overrides }])
    assert.deepEqual((await client.validateFloorplan({ project: input })).issues, []);
});
