import type { ProjectManifest } from "./contracts/protocol";

/**
 * Nominal supply (V) of the devices that most circuits of a PDK are made of. The backend has the same values in
 * `usual_supply_v` (crates/openhighway-workspace/src/pdk.rs) and compares them for the Outdated badge, so change both.
 */
export function nominalSupply(pdk: string) {
  const name = pdk.trim().toLowerCase();
  if (name.startsWith("gf180")) return 3.3;
  if (/^(ihp-|sg13)/.test(name)) return 1.2;
  if (name.startsWith("asap7")) return .7;
  if (/^(nangate45|freepdk45)/.test(name)) return 1.1;
  return 1.8;
}

/** A supply that a setting has, or undefined where the backend takes that of the PDK. */
export function givenSupply(value: unknown) {
  const volts = typeof value === "number" ? value : typeof value === "string" && value.trim() ? Number(value) : NaN;
  return volts >= .1 && volts <= 100 ? volts : undefined;
}

/** The supply (V) of the circuits of a project, whichever backend is active: that of its SPICE settings or its PDK. */
export function analogSupply(project: ProjectManifest) {
  const saved = project.backend_id === "spice" ? undefined : project.backend_configs?.spice;
  const settings = saved && Object.hasOwn(saved, "vdd_v") ? saved : project.config;
  return givenSupply(settings.vdd_v) ?? nominalSupply(project.pdk);
}
