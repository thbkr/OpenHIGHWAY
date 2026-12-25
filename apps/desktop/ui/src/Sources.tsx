import { SchematicPreview } from "./SchematicPreview";
import type { GenerateSdc } from "./RtlActions";
import { Splitter } from "./Splitter";
import { LintPanel, type Verification } from "./Verification";
import { useEffect, useRef, useState } from "react";
import { EditorState } from "@codemirror/state";
import {
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers,
} from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import {
  bracketMatching,
  foldGutter,
  HighlightStyle,
  StreamLanguage,
  syntaxHighlighting,
} from "@codemirror/language";
import { searchKeymap } from "@codemirror/search";
import { tcl } from "@codemirror/legacy-modes/mode/tcl";
import { verilog } from "@codemirror/legacy-modes/mode/verilog";
import { tags } from "@lezer/highlight";
import { ArrowDown, ArrowUp, ChevronDown, FileCode2, FilePlus2, FolderPlus, Pencil, RefreshCw, Save, SaveAll, Trash2, X } from "lucide-react";
import type { ProjectManifest, RtlScanReport, WorkspaceEntry } from "./contracts/protocol";
import { inside, parentDir, workspacePath } from "./transport/workspace";
import { SourceTools } from "./SourceTools";
import type { OpenHighwayClient } from "./transport/client";
import { projectFolders } from "./projectFile";
import { packagesFirst } from "./hdl";
import { WorkspaceHeader, WorkspaceTree } from "./WorkspaceTree";
import { Modal, saveShortcut } from "./Modal";

const theme = EditorView.theme(
  {
    "&": { height: "100%", backgroundColor: "#101219", color: "#dce1f0" },
    ".cm-content": { caretColor: "#b69bff", paddingTop: "12px" },
    ".cm-scroller": { fontFamily: "var(--mono)", lineHeight: "1.75", fontSize: "13px" },
    ".cm-gutters": { backgroundColor: "#101219", color: "#747e94", border: "none", paddingLeft: "10px" },
    ".cm-activeLine, .cm-activeLineGutter": { backgroundColor: "#1c2030" },
  },
  { dark: true },
);
const colors = syntaxHighlighting(
  HighlightStyle.define([
    { tag: tags.keyword, color: "#bd9dff" },
    { tag: tags.comment, color: "#8993a7" },
    { tag: [tags.number, tags.bool], color: "#f5be70" },
    { tag: tags.string, color: "#66dfbc" },
    { tag: [tags.typeName, tags.definition(tags.variableName)], color: "#79c0ff" },
    { tag: tags.operator, color: "#63d7de" },
  ]),
);

export type SourceLocation = { path: string; generated?: boolean; line?: number | null; column?: number | null };
type Buffer = { location?: SourceLocation; path: string; saved: string; text: string };
type Action = "Add Sim Files" | "New File" | "New Folder" | "Rename / Move" | "Delete" | "Save File As";

function Editor({ location, path, text, edit }: { location?: SourceLocation; path: string; text: string; edit: (text: string) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const editor = useRef<EditorView | null>(null);
  const onEdit = useRef(edit);
  onEdit.current = edit;
  useEffect(() => {
    const view = new EditorView({
      parent: ref.current!,
      doc: text,
      extensions: [
        EditorState.tabSize.of(4),
        lineNumbers(),
        foldGutter(),
        history(),
        bracketMatching(),
        highlightActiveLine(),
        highlightActiveLineGutter(),
        keymap.of([...defaultKeymap, ...historyKeymap, ...searchKeymap, indentWithTab]),
        /\.(spice|sch)$/i.test(path) ? [] : StreamLanguage.define(path.endsWith(".sdc") ? tcl : verilog),
        theme,
        colors,
        EditorView.updateListener.of((update) => {
          if (update.docChanged) onEdit.current(update.state.doc.toString());
        }),
      ],
    });
    editor.current = view;
    return () => view.destroy();
  }, [path]);
  useEffect(() => {
    const view = editor.current;
    if (!view || !location) return;
    const line = Math.max(1, Math.min(location.line ?? 1, view.state.doc.lines));
    const { from, to } = view.state.doc.line(line);
    const anchor = Math.min(to, from + Math.max(0, (location.column ?? 1) - 1));
    view.dispatch({ selection: { anchor }, scrollIntoView: true });
    view.focus();
  }, [location]);
  return <div ref={ref} className="cm-host" />;
}

function parents(path: string) {
  const dirs = [];
  for (let dir = parentDir(path); dir; dir = parentDir(dir)) dirs.push(dir);
  return dirs;
}

export default function Sources({ lint, onDocument, location, client, active, project, apply, generate, clocks, cleanRevision, projectPath, locked, update, relocate, dirtyChanged, busyChanged, openProject }: Pick<Verification, "lint"> & {
  location?: SourceLocation;
  onDocument: (path?: string) => void;
  client: OpenHighwayClient;
  active: boolean;
  project: ProjectManifest;
  cleanRevision: number;
  generate: GenerateSdc;
  clocks: string[];
  apply: (next: ProjectManifest, report?: RtlScanReport) => void;
  projectPath: string;
  locked: boolean;
  update: (files: string[]) => void;
  relocate: (path: string) => void;
  dirtyChanged: (dirty: boolean) => void;
  busyChanged: (busy: boolean) => void;
  openProject: (path: string) => Promise<void>;
}) {
  const sources = project.source_files;
  const simulation = project.sim_files ?? [];
  const [entries, setEntries] = useState<WorkspaceEntry[]>([]);
  const [simPaths, setSimPaths] = useState("");
  const folder = parentDir(projectPath.replaceAll("\\", "/"));
  const [workspace, showWorkspace] = useState(false);
  const root = folder && entries.some(e => e.is_dir && parentDir(e.path) === folder && projectFolders.includes(e.name))
    ? folder + "/" : "";
  const constraints = [...new Set([
    ...[project.config.custom_sdc_file, project.config.PNR_SDC_FILE].filter((v): v is string => typeof v === "string" && !!v),
    ...entries.filter(e => !e.is_dir && e.path.startsWith(root + "constraints/")).map(e => e.path),
  ])];
  const [entry, select] = useState<WorkspaceEntry>();
  const [buffer, setBuffer] = useState<Buffer>();
  const [schematic, showSchematic] = useState(false);
  const canPreview = buffer && /\.sch$/i.test(buffer.path);
  useEffect(() => showSchematic(false), [buffer?.path]);
  useEffect(() => onDocument(buffer?.path), [onDocument, buffer?.path]);
  const [expanded, expand] = useState(new Set<string>());
  const [revision, refresh] = useState(0);
  const [busy, setBusy] = useState(false);
  const [action, setAction] = useState<Action>();
  const [error, setError] = useState("");
  const dirty = !!buffer && buffer.text !== buffer.saved;
  const dir = entry?.is_dir ? entry.path : parentDir(entry?.path ?? "");
  const included = !!entry && sources.includes(entry.path);
  const disabled = locked || busy;

  useEffect(() => { dirtyChanged(dirty); }, [dirty, dirtyChanged]);

  useEffect(() => {
    busyChanged(busy);
    return () => busyChanged(false);
  }, [busy, busyChanged]);

  useEffect(() => { refresh((n) => n + 1); }, [cleanRevision]);

  // A new workspace can reuse the same relative file names. Reset only the
  // browser on a path change so Save As keeps any unsaved editor buffer.
  useEffect(() => {
    const path = sources[0] ?? simulation[0];
    setEntries([]);
    showWorkspace(false);
    select(path ? { path, name: path.split("/").pop()!, is_dir: false } : undefined);
    expand(new Set(parents(path ?? "")));
  }, [project.id, projectPath]);

  async function perform(fn: () => Promise<void>) {
    if (disabled) return;
    setBusy(true);
    setError("");
    try {
      await fn();
      setAction(undefined);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }

  function reveal(item: WorkspaceEntry) {
    select(item);
    expand((prev) => new Set([...prev, ...parents(item.path)]));
  }

  async function read(item: WorkspaceEntry) {
    const file = await client.readWorkspaceFile(item.path);
    select(item);
    setBuffer({ path: file.path, saved: file.content, text: file.content });
  }

  useEffect(() => {
    const path = location?.path ?? sources[0];
    if (!path) return;
    if (location?.generated) refresh(n => n + 1);
    if (!location?.generated && path === buffer?.path) {
      reveal({ path, name: path.split("/").pop()!, is_dir: false });
      setBuffer({ ...buffer, location });
      return;
    }
    if (!discard()) return;
    setError("");
    let active = true;
    reveal({ path, name: path.split("/").pop()!, is_dir: false });
    setBusy(true);
    client.readWorkspaceFile(path).then((file) => {
      if (active) setBuffer({ location, path: file.path, saved: file.content, text: file.content });
    }, (e) => { if (active) setError(String(e)); })
      .finally(() => { if (active) setBusy(false); });
    return () => { active = false; };
  }, [location]);

  function discard() {
    return !dirty || window.confirm("Discard unsaved changes to " + buffer!.path + "?");
  }

  function choose(item: WorkspaceEntry) {
    if (item.is_dir) {
      select(item);
      const next = new Set(expanded);
      if (next.has(item.path)) next.delete(item.path);
      else next.add(item.path);
      expand(next);
    } else if (item.path === buffer?.path) {
      select(item);
    } else if (/\.ohw$/i.test(item.path)) {
      select(item);
    } else if (discard()) {
      void perform(() => read(item));
    }
  }

  function moveSource(index: number, offset: -1 | 1) {
    const next = [...sources];
    const dest = index + offset;
    [next[index], next[dest]] = [next[dest], next[index]];
    update(next);
  }

  function show(next?: Action) {
    setAction(next);
    setError("");
  }

  async function write(path: string, text: string, create: boolean) {
    if (path === projectPath || /\.ohw$/i.test(path)) throw new Error("Use File → Save As for project files.");
    const file = await client.writeWorkspaceFile(path, text, create);
    setBuffer((prev) => ({ path: file.path, saved: text, text: prev && !create ? prev.text : text }));
    reveal({ path: file.path, name: file.path.split("/").pop()!, is_dir: false });
    refresh((n) => n + 1);
  }

  function save(as: boolean) {
    if (!buffer || disabled) return;
    if (as) show("Save File As");
    else void perform(() => write(buffer.path, buffer.text, false));
  }

  useEffect(() => {
    function shortcut(e: KeyboardEvent) {
      if (!active || !buffer || !saveShortcut(e) || document.querySelector("dialog[open]")) return;
      e.preventDefault();
      if (!e.repeat) save(e.shiftKey);
    }
    document.addEventListener("keydown", shortcut);
    return () => document.removeEventListener("keydown", shortcut);
  });

  function remapFiles(old: string, to?: string) {
    const move = (p: string) => !inside(p, old) ? p : to ? to + p.slice(old.length) : "";
    const remap = (files: string[]) => [...new Set(files.map(move).filter(Boolean))];
    const config = { ...project.config };
    for (const key of ["custom_sdc_file", "PNR_SDC_FILE"]) {
      const path = config[key];
      if (typeof path !== "string" || !inside(path, old)) continue;
      if (to) config[key] = move(path);
      else delete config[key];
    }
    apply({ ...project, config, source_files: remap(sources), sim_files: project.sim_files && remap(simulation) });
  }

  function addSim(files: string[]) {
    const sim_files = [...new Set([...simulation, ...files])];
    apply({ ...project, sim_files, source_files: sources.filter(p => !sim_files.includes(p)) });
  }

  function addSimulationFiles() {
    if (!client.pickImportPaths) {
      setSimPaths("");
      show("Add Sim Files");
      return;
    }
    void perform(async () => {
      const source_paths = await client.pickImportPaths!(false);
      if (!source_paths.length) return;
      const result = await client.importFilesToWorkspace({ source_paths, target_dir: root + "sim" });
      if (result.imported_paths.length) addSim(result.imported_paths);
      refresh(n => n + 1);
      if (result.skipped.length) throw new Error(result.skipped.join(", "));
    });
  }

  async function submit(input: string) {
    if (action === "Add Sim Files") {
      const paths = simPaths.split(/\r?\n/).map(p => p.trim()).filter(Boolean).map(p => workspacePath(p));
      if (!paths.length) throw new Error("Choose at least one simulation file.");
      addSim(paths);
      return;
    }
    const path = action === "Delete" ? "" : workspacePath(input.trim());
    if (action === "New File" || action === "Save File As") {
      if (path === buffer?.path) throw new Error("Choose a new path or use Save.");
      if (action === "New File" && !discard()) return;
      // Check the destination even in trees that omit large subdirectories.
      for (const part of [...parents(path).reverse(), path]) {
        const files = await client.listWorkspaceTree(parentDir(part));
        const existing = files.find((item) => item.path === part);
        if (!existing) {
          if (files.length >= 20000) throw new Error("Too many files to check for a name conflict.");
          break;
        }
        if (!existing.is_dir || part === path) throw new Error("Path already exists: " + part);
      }
      await write(path, action === "New File" ? "" : buffer!.text, true);
      return;
    }
    if (action === "New Folder") {
      reveal(await client.createWorkspaceDir(path));
    } else if (entry) {
      const old = entry.path;
      if (action === "Delete") {
        const result = await client.deleteWorkspaceEntry(old, entry.is_dir);
        if (!result.deleted) throw new Error("Delete failed.");
        if (buffer && inside(buffer.path, old)) setBuffer(undefined);
        if (projectPath && inside(projectPath, old)) relocate("");
        select(undefined);
        remapFiles(old);
      } else {
        const moved = await client.renameWorkspaceEntry(old, path);
        const move = (p: string) => inside(p, old) ? moved.path + p.slice(old.length) : p;
        if (buffer) setBuffer((prev) => prev && { ...prev, path: move(prev.path) });
        if (projectPath && inside(projectPath, old)) relocate(move(projectPath));
        remapFiles(old, moved.path);
        reveal(moved);
      }
    }
    refresh((n) => n + 1);
  }

  const initial = action === "Rename / Move" ? entry?.path :
    action === "Save File As" ? buffer?.path : dir ? dir + "/" : workspace ? "" : root;
  return (
    <div className="sources">
      <div className="source-header">
        <SourceTools lint={lint} sourceDir={root + "sources"} {...{ client, project, disabled, apply, generate, clocks }} selected={entry?.path} refresh={() => refresh(n => n + 1)} />
        <LintPanel lint={lint} />
      </div>
      <aside>
        <WorkspaceHeader projectPath={projectPath} />
        <details open className="compile-order">
          <summary><ChevronDown />Design Sources <small>({sources.length})</small></summary>
          {project.domain !== "analog" && <div className="order-tools">
            <small>Compile Order</small>
            <button className="push" title="Move packages and headers to the front"
              disabled={disabled || sources.length < 2} onClick={() => update(packagesFirst(sources))}>
              Packages First
            </button>
          </div>}
          {!sources.length && <small>Add design files from the folder browser.</small>}
          <ol>
            {sources.map((path, i) => {
              const name = path.split(/[\\/]/).pop()!;
              return (
                <li key={path}>
                  <small>{i + 1}</small>
                  <button className="source-path" title={path} aria-label={"Open " + path}
                    disabled={disabled} aria-pressed={buffer?.path === path}
                    onClick={() => choose({ path, name, is_dir: false })}>
                    <span>{name}</span>
                    {name !== path && <small>{path.slice(0, -name.length)}</small>}
                  </button>
                  <button title="Move up" aria-label={"Move up " + path} disabled={disabled || i === 0}
                    onClick={() => moveSource(i, -1)}><ArrowUp /></button>
                  <button title="Move down" aria-label={"Move down " + path} disabled={disabled || i === sources.length - 1}
                    onClick={() => moveSource(i, 1)}><ArrowDown /></button>
                  <button title="Remove from project" aria-label={"Remove " + path + " from project"} disabled={disabled}
                    onClick={() => update(sources.filter((_, index) => index !== i))}><X /></button>
                </li>
              );
            })}
          </ol>
        </details>
        {[{ title: "Simulation Sources", paths: simulation }, { title: "Constraints", paths: constraints }].map(({ title, paths }) =>
          <details open className="source-group" key={title}>
            <summary><ChevronDown />{title} <small>({paths.length})</small></summary>
            {paths.map(path => <div key={path}>
              <button title={path} aria-pressed={buffer?.path === path} disabled={disabled}
                onClick={() => choose({ path, name: path.split("/").pop()!, is_dir: false })}>{path}</button>
              {paths === simulation && <button disabled={disabled} title="Remove simulation source"
                aria-label={"Remove " + path} onClick={() => apply({ ...project, sim_files: simulation.filter(p => p !== path) })}><X /></button>}
            </div>)}
            {paths === simulation ? <button disabled={disabled} onClick={addSimulationFiles}>+ Add Sim Files</button>
              : !paths.length && <small>No constraints linked.</small>}
          </details>)}
        <details open className="project-tree">
          <summary><ChevronDown />Project Folder Browser</summary>
          {root && <button className="purple" onClick={() => showWorkspace(!workspace)}>
            {workspace ? "Show project folder" : "Show full workspace"}
          </button>}
          <div className="tree-tools">
            <button title="New File" disabled={disabled} onClick={() => show("New File")}><FilePlus2 /></button>
            <button title="New Folder" disabled={disabled} onClick={() => show("New Folder")}><FolderPlus /></button>
            <button title="Rename / Move" disabled={disabled || !entry} onClick={() => show("Rename / Move")}><Pencil /></button>
            <button title="Delete" disabled={disabled || !entry} onClick={() => show("Delete")}><Trash2 /></button>
            <button title="Refresh tree" className="push" onClick={() => refresh(revision + 1)}><RefreshCw /></button>
          </div>
          <div className="file-tree">
            <WorkspaceTree key={JSON.stringify([project.id, projectPath])} client={client} dir="" projectRoot={workspace ? "" : root.slice(0, -1)} onRoot={setEntries} revision={revision} expanded={expanded} selected={entry?.path}
              select={choose} sources={[...sources, ...simulation, ...constraints]} disabled={disabled} />
          </div>
          {entry && (
            <div className="tree-selection">
              <code>{entry.path}</code>
              {!entry.is_dir && /\.(json|ohw)$/i.test(entry.path) && (
                <button disabled={disabled} onClick={() => void perform(() => openProject(entry.path))}>Open Project</button>
              )}
              {!entry.is_dir && !simulation.includes(entry.path) && /\.s?vh?$/i.test(entry.path) && (
                <button disabled={disabled} onClick={() => addSim([entry.path])}>
                  {included ? "Move to" : "Add to"} Simulation Sources
                </button>
              )}
              {!entry.is_dir && !simulation.includes(entry.path) && !constraints.includes(entry.path) && !/\.ohw$/i.test(entry.path) && (
                <button disabled={disabled} onClick={() => update(included ? sources.filter((p) => p !== entry.path) : [...sources, entry.path])}>
                  {included ? "Remove from" : "Add to"} Design Sources
                </button>
              )}
            </div>
          )}
        </details>
      </aside>
      <Splitter pane="sources" />
      <div className="editor" data-schematic={!!canPreview && schematic}>
        <div className="strip">
          <FileCode2 className="purple" />
          <code title={buffer?.path}>{buffer?.path ?? "No file open"}</code>
          {canPreview && <>
            <button aria-pressed={!schematic} onClick={() => showSchematic(false)}>Code</button>
            <button aria-pressed={schematic} onClick={() => showSchematic(true)}>Schematic</button>
          </>}
          {dirty && <span aria-label="Unsaved file" className="dirty">●</span>}
          <button className="push" disabled={disabled || !buffer} onClick={() => save(false)} title="Save file (Ctrl+S)"><Save />Save</button>
          <button disabled={disabled || !buffer} onClick={() => save(true)} title="Save file as (Ctrl+Shift+S)"><SaveAll />Save As…</button>
        </div>
        {!action && error && <div className="error" role="alert">{error}<button onClick={() => setError("")}>Dismiss</button></div>}
        {canPreview && schematic && <SchematicPreview key={buffer.saved} path={buffer.path} {...{ client, project, dirty }} />}
        {buffer ? <Editor location={buffer.location} path={buffer.path} text={buffer.text} edit={(text) => setBuffer((b) => b && { ...b, text })} />
          : <p className="empty">{busy ? "Loading…" : "Select a text file or create one in the workspace."}</p>}
      </div>
      {action && (
        <Modal title={action} close={() => show()} busy={busy}>
          <form onSubmit={(e) => {
            e.preventDefault();
            const input = String(new FormData(e.currentTarget).get("path") ?? "");
            void perform(() => submit(input));
          }}>
            {action === "Add Sim Files" ? <>
              <label>Simulation paths (one per line)
                <textarea rows={4} required value={simPaths} onChange={e => setSimPaths(e.target.value)} />
              </label>
              <fieldset className="sim-extras"><legend>Workspace files</legend><div>
                {entries.filter(e => !e.is_dir && /\.s?vh?$/i.test(e.path) && !simulation.includes(e.path)).map(({ path }) => {
                  const paths = simPaths.split("\n").filter(Boolean);
                  return <label key={path}><input type="checkbox" checked={paths.includes(path)} onChange={e =>
                    setSimPaths((e.target.checked ? [...paths, path] : paths.filter(p => p !== path)).join("\n"))} />{path}</label>;
                })}
              </div></fieldset>
            </> : action === "Delete" ? (
              <p>Permanently delete <strong>{entry?.path}</strong>{entry?.is_dir && " and all its contents"}?
                {buffer && dirty && inside(buffer.path, entry!.path) && " Unsaved changes will be lost."}</p>
            ) : (
              <label>Workspace path<input name="path" required autoFocus defaultValue={initial} spellCheck={false} /></label>
            )}
            {error && <div className="error" role="alert">{error}</div>}
            <div className="actions">
              <button type="button" className="cancel" disabled={busy} onClick={() => show()}>Cancel</button>
              <button className={action === "Delete" ? "danger" : "primary"} disabled={disabled}>
                {action === "Add Sim Files" ? "Add Files" : action === "Save File As" ? "Save As" : action === "New Folder" || action === "New File" ? "Create" : action}
              </button>
            </div>
          </form>
        </Modal>
      )}
    </div>
  );
}
