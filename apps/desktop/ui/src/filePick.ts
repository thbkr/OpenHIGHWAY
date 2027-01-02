import { importVersion, type ImportedViews } from "./macroImport";
import { streamExtensions } from "./layoutFormats";
import type { ConfigField, WorkspaceEntry } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";
import { workspacePath } from "./transport/workspace";

type FileFilter = { name: string; extensions: string[] };
export type PickOptions = { title?: string; multiple?: boolean; filters?: FileFilter[] };
export type FileSlot = {
  title: string; extensions: string[]; multiple?: boolean; folder?: string;
  versionOnConflict?: boolean; onVersion?: (views: ImportedViews) => void;
};

export const fileSlots = {
  layout: { title: "Layout", extensions: [...streamExtensions, "def", "mag", "odb"], folder: "layouts" },
  lef: { title: "LEF abstract", extensions: ["lef"], folder: "macros" },
  gds: { title: "GDS layout", extensions: streamExtensions, folder: "macros" },
  lib: { title: "Liberty", extensions: ["lib", "lib.gz"], folder: "macros" },
  waveform: { title: "Waveform", extensions: ["vcd", "fst", "raw", "csv"], folder: "waveforms" },
  netlist: { title: "Analog Netlist", extensions: ["spice", "sp", "cir", "ckt", "net", "sch"], folder: "sources" },
  rtl: { title: "Digital Sources", extensions: ["v", "sv", "vh", "svh"], multiple: true, folder: "sources" },
  physical: { title: "Layout file", extensions: [...streamExtensions, "mag"], folder: "layouts" },
  schematic: { title: "Schematic", extensions: ["sch", "spice", "sp", "cir", "ckt"], folder: "sources" },
} satisfies Record<string, FileSlot>;

function extension(value: string) {
  return value.trim().replace(/^\*?\.+/, "").toLowerCase();
}

export function nativeFilters(filters: FileFilter[]) {
  const normalized = filters.map(({ name, extensions }) => ({
    name, extensions: [...new Set(extensions.flatMap(ext => extension(ext).split("."))
      .filter(ext => ext && ext !== "*"))],
  })).filter(filter => filter.extensions.length);
  return [...normalized, { name: "All Files", extensions: ["*"] }];
}

export function configSlot(field: ConfigField): FileSlot | undefined {
  const { field_type: type, label: title } = field;
  if (type.type === "file_list" || type.type === "file_path") {
    return { title, extensions: type.extensions, multiple: type.type === "file_list" };
  }
  // Older ORFS and LibreLane schemas describe these paths as plain text.
  if (type.type !== "string") return;
  switch (field.key) {
    case "custom_sdc_file": case "PNR_SDC_FILE": return { title, extensions: ["sdc"] };
    case "PDN_TCL": case "FOOTPRINT_TCL": return { title, extensions: ["tcl"] };
  }
}

export function configFolder(path: string) {
  if (/\.(sdc|xdc|pcf)$/i.test(path)) return "constraints";
  if (/\.(lef|gds|gds2|gdsii|oas|oasis|lib)(\.gz)?$/i.test(path)) return "macros";
  return "sources";
}

export function appendFiles(previous: string[], paths: string[]) {
  return [...new Set([...previous, ...paths])];
}

// The native workspace may be an ancestor of the .ohw file. Its tree API
// accepts absolute directories inside that root and returns relative paths.
async function localPath(client: OpenHighwayClient, path: string, listings: Map<string, WorkspaceEntry[]>) {
  const portable = path.replaceAll("\\", "/");
  if (!/^(?:\/|[a-z]:)/i.test(portable)) return workspacePath(path);
  const dir = path.slice(0, portable.lastIndexOf("/") + 1);
  let entries = listings.get(dir);
  if (!entries) {
    try { entries = await client.listWorkspaceTree(dir); }
    catch { entries = []; } // External directories are outside the workspace.
    listings.set(dir, entries);
  }
  const windows = /^(?:[a-z]:|\/\/)/i.test(portable);
  const file = entries.find(entry => !entry.is_dir && (windows
    ? portable.toLowerCase().endsWith("/" + entry.path.toLowerCase())
    : portable.endsWith("/" + entry.path)));
  return file && workspacePath(file.path);
}

export async function pickFiles(client: OpenHighwayClient, slot: FileSlot) {
  const paths: string[] = [], skipped: string[] = [];
  if (!client.pickImportPaths) return { paths, skipped };
  const { title, multiple = false } = slot;
  const extensions = slot.extensions.map(extension).filter(Boolean);
  if (extensions.includes("lib") && !extensions.includes("lib.gz")) extensions.push("lib.gz");
  const selected = await client.pickImportPaths(false, { title, multiple, filters: [{ name: title, extensions }] });
  if (!multiple && selected.length > 1) throw new Error("Choose one file.");
  const listings = new Map<string, WorkspaceEntry[]>();
  const batches: { folder: string; files: string[] }[] = [];
  for (const path of new Set(selected)) {
    if (extensions.length && !extensions.some(ext => ext === "*" || path.toLowerCase().endsWith("." + ext))) {
      throw new Error("Choose a " + title + " file (" + extensions.map(ext => "." + ext).join(", ") + ").");
    }
    const relative = await localPath(client, path, listings);
    const folder = relative ? "" : slot.folder ?? configFolder(path);
    if (batches.at(-1)?.folder !== folder) batches.push({ folder, files: [] });
    batches.at(-1)!.files.push(relative ?? path);
  }
  // Keep selection order, including mixed local and external RTL sources.
  for (const { folder, files } of batches) {
    if (!folder) paths.push(...files);
    else {
      let result = await client.importFilesToWorkspace({ source_paths: files, target_dir: folder });
      // Native imports never overwrite a different file. Keep the previous revision for undo.
      if (slot.versionOnConflict && files.length === 1 && !result.imported_paths.length &&
        result.skipped.some(message => /already exists/i.test(message))) {
        result = await importVersion(client, folder, files, slot.onVersion);
      }
      paths.push(...result.imported_paths.map(p => workspacePath(p)));
      skipped.push(...result.skipped);
    }
  }
  return { paths: [...new Set(paths)], skipped };
}
