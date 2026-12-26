import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, File, FileCode2, Folder, FolderOpen } from "lucide-react";
import type { WorkspaceEntry } from "./contracts/protocol";
import { projectDirectory } from "./projectFile";
import { parentDir, type WorkspaceClient } from "./transport/workspace";

export function WorkspaceHeader({ projectPath }: { projectPath: string }) {
  const directory = projectDirectory(projectPath);
  const basename = directory.split(/[\\/]/).at(-1) || directory;
  return <div className="workspace-root" title={directory || undefined}>
    <h3>Workspace{directory && <span>{directory === "." ? "Workspace root" : basename}</span>}</h3>
    {directory && <code title={directory}>{directory}</code>}
  </div>;
}

type TreeProps = {
  client: WorkspaceClient;
  dir: string;
  filter?: string;
  tree?: Map<string, WorkspaceEntry[]>;
  revision: number;
  projectRoot?: string;
  onRoot?: (entries: WorkspaceEntry[]) => void;
  expanded: Set<string>;
  selected?: string;
  select: (entry: WorkspaceEntry) => void;
  sources: string[];
  disabled: boolean;
};

export function WorkspaceTree(props: TreeProps) {
  const { client, dir, revision, expanded, selected, sources, select, disabled } = props;
  // The server returns descendants in one flat list. Only request a subdirectory
  // separately when it wasn't traversed (e.g. .openhighway-work or a symlink).
  const onRoot = props.onRoot;
  const inherited = props.tree?.has(dir) ? props.tree : undefined;
  const [loaded, setLoaded] = useState<Map<string, WorkspaceEntry[]>>();
  const tree = inherited ?? loaded;
  const query = props.filter?.trim().toLowerCase();
  const entries = query && tree ? [...tree.values()].flat().filter(entry =>
    !entry.is_dir && entry.name.toLowerCase().includes(query) &&
    (!props.projectRoot || entry.path.startsWith(props.projectRoot + "/")))
    : tree?.get(dir || props.projectRoot || "");
  const [error, setError] = useState("");
  useEffect(() => {
    if (inherited) return;
    let active = true;
    setError("");
    client.listWorkspaceTree(dir).then(
      (result) => {
        if (!active) return;
        if (!dir) onRoot?.(result);
        const groups = new Map<string, WorkspaceEntry[]>([[dir, []]]);
        for (const item of result) {
          const parent = parentDir(item.path);
          const children = groups.get(parent) ?? [];
          children.push(item);
          groups.set(parent, children);
        }
        setLoaded(groups);
      },
      (e) => { if (active) setError(String(e)); },
    );
    return () => { active = false; };
  }, [client, dir, revision, inherited, onRoot]);

  if (!inherited && error) return <p role="alert" className="red">{error}</p>;
  if (!entries) return <small>Loading…</small>;
  if (!entries.length) return <small>{query ? "No matching files" : "Empty folder"}</small>;
  return (
    <ul>
      {entries.map((entry) => {
        const { is_dir, path, name } = entry;
        const open = expanded.has(path);
        const included = sources.includes(path);
        return (
          <li key={path}>
            <button
              title={path}
              aria-pressed={selected === path}
              aria-expanded={is_dir ? open : undefined}
              disabled={disabled}
              onClick={() => select(entry)}
            >
              {is_dir ? (
                open ? <><ChevronDown /><FolderOpen className="blue" /></> : <><ChevronRight /><Folder className="blue" /></>
              ) : included ? <FileCode2 className="purple" /> : <File />}
              <span>{query ? path : name}{is_dir && "/"}</span>
              {included && <small title="Project source" className="purple">●</small>}
            </button>
            {is_dir && open && <WorkspaceTree {...props} dir={path} tree={tree} />}
          </li>
        );
      })}
    </ul>
  );
}
