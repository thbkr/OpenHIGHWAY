import type { AnalogOpReport, DeviceOpEntry, SchematicProbeTarget, WaveformArtifact, WaveformInfo } from "./contracts/protocol";

export function circuitMismatch(report: AnalogOpReport, path: string) {
  const normalize = (s: string) => s.trim().replaceAll("\\", "/").replace(/^\.\//, "").toLowerCase();
  const stem = (s: string) => normalize(s).split("/").at(-1)!.replace(/\.(sch|spice|cir|sp|ckt|net)$/i, "");
  const source = report.source_path?.trim(), top = report.top_cell?.trim();
  if (!source && !top) return;
  if (source && normalize(source) === normalize(path)) return;
  if (top && stem(top) === stem(path)) return;
  if (source && stem(source) === stem(path) && !/\.sch$/i.test(source)) return;
  return "The latest operating point is from " + [source, top].filter(Boolean).join(" · ") +
    ". This schematic (" + path + ") has not been simulated in that run.";
}

export function probeDevice(devices: DeviceOpEntry[], target: SchematicProbeTarget) {
  const names = [target.spice_name, target.name].flatMap(name => name ? [name.toLowerCase()] : []);
  for (const name of names) {
    const exact = devices.find(d => d.instance.toLowerCase() === name);
    if (exact) return exact;
  }
  // A leaf instance may occur in more than one copy of a subcircuit.
  for (const name of names) {
    const matches = devices.filter(d => d.instance.toLowerCase().endsWith("." + name));
    if (matches.length === 1) return matches[0];
  }
  // ngspice reports the MOSFET inside a PDK subcircuit, e.g. m.xm1.msky130_fd_pr__nfet_01v8.
  for (const name of names) {
    const matches = devices.filter(d => d.instance.toLowerCase().includes("." + name + "."));
    if (matches.length === 1) return matches[0];
  }
}

export function voltageId(info: WaveformInfo, net: string) {
  const name = net.toLowerCase();
  return info.signals.find(s => s.name.toLowerCase() === "v(" + name + ")" ||
    (s.kind === "voltage" && s.name.toLowerCase() === name))?.id;
}

export function waveformCorner(path: string) {
  return /(?:^|[\\/])sim_([^\\/]+)[\\/][^\\/]+$/i.exec(path)?.[1];
}

export async function findVoltage(net: string, files: WaveformArtifact[], currentId: string | undefined,
  describe: (path: string) => Promise<WaveformInfo>, cancelled: () => boolean, preferred?: string) {
  const candidates = files.filter(f => f.path !== currentId && (f.format === "spice_raw" || f.format === "csv"));
  const matches = (path: string) => waveformCorner(path)?.toLowerCase() === preferred?.toLowerCase();
  if (preferred) candidates.sort((a, b) => Number(matches(b.path)) - Number(matches(a.path)));
  for (const file of candidates) {
    if (cancelled()) return;
    try {
      const info = await describe(file.path);
      const id = voltageId(info, net);
      if (id) return { info, id, path: file.path };
    } catch { /* An older run's waveform can have been removed. */ }
  }
}
