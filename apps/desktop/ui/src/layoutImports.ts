import { physicalLayout as layout } from "./layoutFormats";
import { useEffect, useState } from "react";
import type { DesignDomain, WorkspaceEntry } from "./contracts/protocol";
import { fileName } from "./projectFile";
import type { OpenHighwayClient } from "./transport/client";

const knownFile = /\.(s?vh?|spice|sp|cir|sch|sym|sdc|xdc|pcf|lef|lib)$/i;

export type LayoutImports = {
  /** Paths of the layouts that come along. */
  layouts: string[];
  /** Folders outside of the workspace, whose content only the backend sees. */
  unread: string[];
};

/** Where a new project keeps its layouts. */
export const layoutFolder = (domain: DesignDomain) => domain === "analog" ? "sources/analog/" : "macros/";

export async function findLayouts(paths: string[], list: (dir: string) => Promise<WorkspaceEntry[]>): Promise<LayoutImports> {
  const found = new Set(paths.filter(path => layout.test(path)));
  const unread: string[] = [];
  await Promise.all(paths.filter(path => !layout.test(path) && !knownFile.test(path)).map(async dir => {
    try {
      for (const { path, is_dir } of await list(dir)) if (!is_dir && layout.test(path)) found.add(path);
    } catch { if (/^(\/|[a-z]:)/i.test(dir)) unread.push(dir); }
  }));
  return { layouts: [...found].sort(), unread };
}

/** The layouts among the files and folders that a project is created from. */
export function useLayoutImports(client: OpenHighwayClient, paths: string) {
  const [result, set] = useState<LayoutImports>();
  useEffect(() => {
    set(undefined);
    const list = [...new Set(paths.split(/\r?\n/).map(p => p.trim().replace(/[\\/]+$/, "")).filter(Boolean))];
    if (!list.length) return;
    let active = true;
    const timer = setTimeout(() => {
      void findLayouts(list, dir => client.listWorkspaceTree(dir)).then(found => { if (active) set(found); });
    }, 250);
    return () => { active = false; clearTimeout(timer); };
  }, [client, paths]);
  return result;
}

export function layoutSummary({ layouts }: LayoutImports, domain: DesignDomain, copy: boolean) {
  const folder = layoutFolder(domain);
  return {
    files: layouts.map(path => ({ path, name: fileName(path), folder })),
    notes: [
      !copy && "Files that are already in the workspace stay where they are.",
      domain !== "analog" && "LEF and Liberty files of the same macro come along.",
      domain !== "digital" && (layouts.length === 1 ? "It becomes the layout for DRC, LVS and PEX."
        : "Choose the layout for DRC, LVS and PEX after creating the project."),
    ].filter(note => note !== false),
  };
}
