import type { ImportFilesRequest, ProjectManifest } from "./contracts/protocol";
import type { DigitalPackage } from "./PackageMacro";
import type { OpenHighwayClient } from "./transport/client";
import { parentDir, workspacePath } from "./transport/workspace";

const directory = (path: string) => parentDir(path.replaceAll("\\", "/"));
const basename = (path: string) => path.split(/[\\/]/).pop()!;
export const absolute = (path: string) => /^(\/|[a-z]:[\\/])/i.test(path.replaceAll("\\", "/"));

export function macroDirectory(projectPath: string, name: string) {
  const parent = directory(projectPath);
  return (parent && parent !== "." ? parent + "/" : "") + "macros/" + name;
}

export type ImportedViews = ImportFilesRequest & { paths: string[] };
type Importer = Pick<OpenHighwayClient, "importFilesToWorkspace">;

// Only a successful conflict retry owns a directory. A hand-entered or previously
// imported path must never become a deletion candidate.
export async function importVersion(client: Importer, folder: string, source_paths: string[],
  created?: (views: ImportedViews) => void) {
  const name = "views-" + crypto.randomUUID();
  const result = await client.importFilesToWorkspace({ source_paths, target_dir: folder + "/" + name });
  const paths = result.imported_paths.map(path => workspacePath(path));
  const target_dir = directory(paths[0] ?? "");
  if (!result.skipped.length && basename(target_dir) === name && paths.every(path => directory(path) === target_dir))
    created?.({ source_paths, target_dir, paths });
  return result;
}

// Check the restored manifest and saved projects, including sibling projects and
// the on-disk version of this project if it was saved after replacement.
export async function discardViews(client: Pick<OpenHighwayClient, "listWorkspaceTree" | "readWorkspaceFile" | "deleteWorkspaceEntry">,
  restored: ProjectManifest, views: ImportedViews[]) {
  try {
    const entries = await client.listWorkspaceTree();
    const manifests = [JSON.stringify(restored).toLowerCase()];
    for (const entry of entries) {
      if (!entry.is_dir && /\.ohw$/i.test(entry.path))
        manifests.push((await client.readWorkspaceFile(entry.path)).content.toLowerCase());
    }
    const deleted: ImportedViews[] = [];
    for (const view of views) {
      const { target_dir, paths } = view;
      if (!/(^|\/)macros\/[^/]+\/views-[0-9a-f-]{36}$/i.test(target_dir) ||
        manifests.some(text => text.includes(basename(target_dir))) ||
        entries.some(e => e.path.startsWith(target_dir + "/") && !paths.includes(e.path))) continue;
      const result = await client.deleteWorkspaceEntry(target_dir, true).catch(() => null);
      if (result?.deleted) deleted.push(view);
    }
    return deleted;
  } catch {
    // Keep the files if workspace references cannot be checked.
    return [];
  }
}

export async function recreateViews(client: Importer, deleted: ImportedViews[]) {
  for (const { source_paths, target_dir, paths } of deleted) {
    const result = await client.importFilesToWorkspace({ source_paths, target_dir });
    if (result.skipped.length || paths.some(path => !result.imported_paths.includes(path)))
      throw new Error("Could not restore " + target_dir);
  }
}

/** The packager writes all outputs together. A desktop workspace switch
 * can change the meaning of every relative path in the package. */
export async function importMacro(client: Importer, pack: DigitalPackage, projectPath: string,
  replace?: () => Promise<boolean>, created?: (views: ImportedViews) => void) {
  const { result, sourceDir } = pack;
  const { macro_reference: ref, blackbox_verilog_path: stub } = result;
  const files = [...new Set([ref.lef_path, ref.gds_path, ref.lib_path, ...(result.lib_paths ?? []), stub]
    .filter((path): path is string => !!path))];
  if (directory(pack.projectPath) === directory(projectPath) && !files.some(absolute)) return result;

  const source_paths = files.map(file => {
    if (absolute(file)) return file;
    return sourceDir ? sourceDir + "/" + basename(file) : workspacePath(file);
  });
  const target_dir = macroDirectory(projectPath, ref.name);
  let { imported_paths, skipped } = await client.importFilesToWorkspace({ source_paths, target_dir });
  if (replace && skipped?.length && skipped.every(message => /already exists/i.test(message))) {
    if (!await replace()) throw new Error("Macro replacement cancelled.");
    // Import the complete set together so undo still points at the old bytes.
    ({ imported_paths, skipped } = await importVersion(client, target_dir, source_paths, created));
  }
  if (skipped?.length) throw new Error("Could not import the entire macro. " + skipped.join(", "));
  const copied = new Map(imported_paths.map(path => [basename(path), workspacePath(path)]));
  if (copied.size !== files.length || files.some(path => !copied.has(basename(path))))
    throw new Error("Incomplete macro import. Check " + target_dir + ".");
  const local = (path: string) => copied.get(basename(path))!;
  return {
    macro_reference: { ...ref, lef_path: local(ref.lef_path), gds_path: local(ref.gds_path),
      lib_path: ref.lib_path ? local(ref.lib_path) : ref.lib_path },
    blackbox_verilog_path: stub ? local(stub) : "",
  };
}
