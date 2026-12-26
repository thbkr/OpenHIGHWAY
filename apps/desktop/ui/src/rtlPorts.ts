import { useEffect, useState } from "react";
import { cosimSetup } from "./cosimResult";
import { scanProjectTop } from "./rtlTools";
import type { MixedSignalBridgePin, ProjectManifest, RtlPortInfo } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

export type RtlPorts = { ports: RtlPortInfo[]; loading: boolean };

const none: RtlPorts = { ports: [], loading: false };

/**
 * The ports of the digital top. The scan starts with the project rather than with the Co-Simulation page,
 * so that the ports are there when the first bridge is typed. Entering the page (`viewed`) scans again if none were found.
 */
export function useRtlPorts(client: OpenHighwayClient, project: ProjectManifest, { enabled, viewed, revision }: {
  enabled: boolean; viewed: boolean; revision: unknown;
}): RtlPorts {
  const setup = cosimSetup(project);
  const top = setup.digital_top?.trim() || project.top_module;
  const paths = setup.digital_sources.join("\n");
  const [scan, set] = useState(none);
  const [retries, retry] = useState(0);
  const wanted = enabled && !!paths && !!top;
  useEffect(() => {
    if (!wanted) return set(none);
    set({ ports: [], loading: true });
    let current = true;
    const finish = (ports: RtlPortInfo[]) => { if (current) set({ ports, loading: false }); };
    // Typing a name or a path scans once, at the end.
    const timer = setTimeout(() => {
      void scanProjectTop(client, { ...project, top_module: top, source_files: paths.split("\n") })
        .then(report => finish(report.top_ports ?? []), () => finish([])); // Manual entry remains available.
    }, 250);
    return () => { current = false; clearTimeout(timer); };
  }, [wanted, client, paths, top, project.id, revision, retries]);
  useEffect(() => {
    if (viewed && !scan.loading && !scan.ports.length) retry(n => n + 1);
  }, [viewed]);
  return scan;
}

/** The bridge fields that a port determines. */
export function portFields(port: RtlPortInfo): Partial<MixedSignalBridgePin> {
  return {
    bit_width: port.width || 1,
    ...(port.direction === "input" ? { direction: "analog_to_digital" }
      : port.direction === "output" ? { direction: "digital_to_analog" } : {}),
  };
}

/**
 * Completes the bridges that were named before the scan ended and still have the defaults of a new row.
 * `before` is the previous scan: a row whose port has not changed since was left this way on purpose.
 */
export function matchPorts(bridges: MixedSignalBridgePin[], ports: RtlPortInfo[], before: RtlPortInfo[] = []) {
  const matched: string[] = [];
  const pins = bridges.map(pin => {
    const name = pin.name.trim();
    const port = ports.find(p => p.name === name);
    if (!port || pin.direction !== "analog_to_digital" || (pin.bit_width ?? 1) !== 1) return pin;
    const old = before.find(p => p.name === name);
    if (old && old.direction === port.direction && old.width === port.width) return pin;
    const next = { ...pin, ...portFields(port) };
    if (next.direction === pin.direction && next.bit_width === (pin.bit_width ?? 1)) return pin;
    matched.push(name);
    return next;
  });
  return { pins, matched };
}
