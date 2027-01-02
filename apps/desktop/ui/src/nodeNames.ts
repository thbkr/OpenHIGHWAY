import type { ProjectManifest } from "./contracts/protocol";

/** What the names of circuit nodes and sources usually say. SPICE ignores their case. */
const bare = (name: string) => name.trim().toLowerCase()
  // SPICE appends the stepped variable (possibly v(vdd) or i(ibias)) or a curve index.
  .replace(/\s+(?:\([^=\s]+=[^()]+\)|\[\d+\])$/, "")
  .replace(/^v\((.*)\)$/, "$1");

/** `vdd`, `avdd`, `vdd_core`, `vssa`, `gnd`, and sources that are called after them, like `Vvdd`. */
export const isSupply = (name: string) =>
  /^v?_?(?:[a-z]{0,2}v(?:dd|cc|ss|ee)|(?:pwr|gnd|bat|sup|supply|power|ground)(?![a-z]))|^v[pn]b$/.test(bare(name));

/** `in`, `vin`, `v_in`, `inp`, `in_n`, `vin1`. */
export const isInput = (name: string) => /^(?:(?:[abd]|vi)$|v?_?in(?:p|n|put|m)?(?:$|[\d_+-]))/.test(bare(name));

const outputs = ["out", "vout", "tb_out", "y", "q", "z", "vo"];

/** The output nodes that the project names, without `v(…)`. */
export function outputNodes({ analog_setup, config }: Pick<ProjectManifest, "analog_setup" | "config">) {
  const direct = analog_setup && "output_node" in analog_setup ? analog_setup.output_node : undefined;
  const names = [direct, ...["ac", "noise"].flatMap(kind => (analog_setup?.analyses ?? []).flatMap(a =>
    a.kind === kind && "output_node" in a ? [a.output_node] : [])), config.output_node];
  return [...new Set(names.filter((name): name is string => typeof name === "string").map(bare).filter(Boolean))];
}

/** A transient plot needs the input alongside the output. In a DC sweep the input is just a straight line. */
export function nodeRank(name: string, chosen: string[] = [], analysis?: "tran") {
  const node = bare(name);
  if (chosen.includes(node)) return 0;
  if (outputs.includes(node)) return 1;
  if (/[.#@]/.test(node)) return analysis === "tran" ? 7 : 4;
  if (isSupply(node)) return 6;
  if (isInput(node)) return 5;
  return /out/.test(node) ? 2 : 3;
}
