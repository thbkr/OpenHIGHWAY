import { friendlyError } from "./friendlyError";
import { SchematicPreview } from "./SchematicPreview";
import type { GenerateSdc } from "./RtlActions";
import { Splitter } from "./Splitter";
import { LintPanel, type Verification } from "./Verification";
import { useEffect, useEffectEvent, useImperativeHandle, useLayoutEffect, useRef, useState, type Ref } from "react";
import { createPortal } from "react-dom";
import { EditorState, StateEffect, StateField } from "@codemirror/state";
import {
  Decoration, type DecorationSet,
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
import type { FlowDiagnostic, LogLine, RtlLintIssue, ProjectManifest, RtlScanReport, WorkspaceEntry } from "./contracts/protocol";
import { inside, parentDir, workspacePath } from "./transport/workspace";
import { SourceTools } from "./SourceTools";
import { HttpError, saveFailure, type OpenHighwayClient } from "./transport/client";
import type { projectReferences } from "./projectRefs";
import { projectFolders } from "./projectFile";
import { packagesFirst } from "./hdl";
import { WorkspaceHeader, WorkspaceTree } from "./WorkspaceTree";
import { Modal, saveShortcut } from "./Modal";
import { LeaveFile, type LeaveChoice } from "./LeaveFile";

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
// The version changes when text is replaced by anything other than typing.
type Buffer = { location?: SourceLocation; path: string; saved: string; text: string; version: number };
type Conflict = { path: string; missing: boolean; settle: (choice: "overwrite" | "reload" | "cancel") => void };
export type SourcesHandle = {
  /** The open file, when it has unsaved edits. Current even before the workbench renders again. */
  draft: () => string | undefined;
  /**
   * Save the open file. Resolves to false when the user cancels a conflict with
   * the copy on disk, and rejects when it cannot be written.
   */
  save: (onConflict?: () => void) => Promise<boolean>;
  /** Another window wrote this file. */
  fileSaved: (path: string, content: string) => void;
};
type Action = "Add Sim Files" | "New File" | "New Folder" | "Rename / Move" | "Delete" | "Save File As";

type Issues = { diagnostics: FlowDiagnostic[]; logs: LogLine[]; lintIssues?: RtlLintIssue[] };
const markErrors = StateEffect.define<DecorationSet>();
const inlineErrors = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update: (marks, transaction) => transaction.effects.find(e => e.is(markErrors))?.value ?? marks.map(transaction.changes),
  provide: field => EditorView.decorations.from(field),
});

function Editor({ diagnostics, logs, lintIssues, location, path, text, version, edit }: Issues & Pick<Buffer, "location" | "path" | "text" | "version"> & { edit: (text: string) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const editor = useRef<EditorView | null>(null);
  const onEdit = useRef(edit);
  onEdit.current = edit;
  useEffect(() => {
    const view = new EditorView({
      parent: ref.current!,
      doc: text,
      extensions: [
        inlineErrors,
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
  // Replace only the part that differs so the cursor and scroll position stay put.
  useEffect(() => {
    const view = editor.current;
    if (!view) return;
    const old = view.state.doc.toString();
    const next = view.state.toText(text).toString();
    if (old === next) return;
    const shared = Math.min(old.length, next.length);
    let start = 0;
    while (start < shared && old[start] === next[start]) start++;
    let end = 0;
    while (end < shared - start && old[old.length - 1 - end] === next[next.length - 1 - end]) end++;
    view.dispatch({ changes: { from: start, to: old.length - end, insert: next.slice(start, next.length - end) } });
  }, [version]);
  useEffect(() => {
    const view = editor.current;
    if (!view) return;
    const doc = view.state.doc;
    const lines = new Map<number, Set<string>>();
    function add(file: string | null | undefined, line: number | null | undefined, message: string) {
      if (!file || !line || line < 1 || line > doc.lines) return;
      const name = file.replaceAll("\\", "/").replace(/^\.\//, "");
      if (name !== path && !name.endsWith("/" + path) && !path.endsWith("/" + name)) return;
      const errors = lines.get(line) ?? new Set();
      errors.add(message);
      lines.set(line, errors);
    }
    for (const issue of lintIssues ?? []) if (issue.severity === "error") add(issue.file_path, issue.line, issue.message);
    for (const issue of diagnostics) if (issue.severity === "error") add(issue.file_path, issue.line_number, issue.summary);
    for (const { text, severity } of logs) {
      if (severity !== "error" && !/error/i.test(text)) continue;
      const match = text.match(/([^\s:]+):(\d+)(?::\d+)?[:\s]/);
      if (match) add(match[1], Number(match[2]), text);
    }
    const ranges = [...lines].map(([line, errors]) => {
      const { from, to } = doc.line(line);
      const attributes = { title: [...errors].join("\n") };
      return from === to ? Decoration.line({ class: "source-error", attributes }).range(from) :
        Decoration.mark({ class: "source-error", attributes }).range(from, to);
    });
    view.dispatch({ effects: markErrors.of(Decoration.set(ranges, true)) });
  }, [path, version, diagnostics, logs, lintIssues]);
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

function gone(e: unknown) {
  return e instanceof HttpError ? e.status === 404 : /not found|no such file|does not exist|cannot find/i.test(friendlyError(e));
}

export default function Sources({ ref, diagnostics, logs, lint, onDocument, onSaved, location, client, active, project, apply, generate, clocks, cleanRevision, projectPath, locked, update, relocate, references, relink, dirtyChanged, busyChanged, openProject }: Issues & Pick<Verification, "lint"> & {
  ref?: Ref<SourcesHandle>;
  onSaved: (path: string, content: string) => void;
  references: (path: string) => ReturnType<typeof projectReferences>;
  /** Follow a rename or deletion in the project and save the project file. */
  relink: (old: string, to: string | undefined, projectPath: string) => Promise<void>;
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
  const [conflict, settleConflict] = useState<Conflict>();
  const [leaving, askLeave] = useState<{ path: string; settle: (choice: LeaveChoice) => void }>();
  // A newer copy from another window or program while this one has unsaved edits.
  const [external, setExternal] = useState<{ path: string; content: string; window?: boolean }>();
  const [reloaded, announce] = useState<{ path: string }>();
  const [error, setError] = useState("");
  const dirty = !!buffer && buffer.text !== buffer.saved;
  const dir = entry?.is_dir ? entry.path : parentDir(entry?.path ?? "");
  const included = !!entry && sources.includes(entry.path);
  // A running job locks changes on disk. Browsing and reading only wait for each other.
  const disabled = locked || busy;
  const latest = useRef({ buffer, locked, entries });
  useLayoutEffect(() => { latest.current = { buffer, locked, entries }; });
  const pending = useRef<Conflict | undefined>(undefined);
  const pendingLeave = useRef<typeof leaving>(undefined);
  useEffect(() => () => {
    pending.current?.settle("cancel");
    pendingLeave.current?.settle("cancel");
  }, []);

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

  async function perform(fn: () => Promise<unknown>, reading = false) {
    if (reading ? busy : disabled) return;
    setBusy(true);
    setError("");
    try {
      await fn();
      setAction(undefined);
    } catch (e) {
      setError(friendlyError(e));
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
    open(file.path, file.content);
  }

  function open(path: string, content: string, location?: SourceLocation) {
    setExternal(undefined);
    setBuffer(prev => ({ location, path, saved: content, text: content, version: (prev?.version ?? 0) + 1 }));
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
    setError("");
    let active = true;
    setBusy(true);
    async function follow(path: string) {
      if (!(await leave()) || !active) return;
      reveal({ path, name: path.split("/").pop()!, is_dir: false });
      const file = await client.readWorkspaceFile(path);
      if (active) open(file.path, file.content, location);
    }
    follow(path).catch(e => { if (active) setError(friendlyError(e)); })
      .finally(() => { if (active) setBusy(false); });
    return () => {
      active = false;
      pendingLeave.current?.settle("cancel");
    };
  }, [location]);

  // Resolves to false when the open file has to stay.
  async function leave() {
    const file = latest.current.buffer;
    if (!file || file.text === file.saved) return true;
    const choice = await new Promise<LeaveChoice>(settle => {
      pendingLeave.current = { path: file.path, settle };
      askLeave(pendingLeave.current);
    });
    pendingLeave.current = undefined;
    askLeave(undefined);
    return choice === "save" ? store() : choice === "discard";
  }

  // Another editor or a git pull may change the open file while this window is in the background.
  const recheck = useEffectEvent(async () => {
    const open = latest.current.buffer;
    if (!active || !open || busy) return;
    let disk: string;
    // Saving reports a file that is gone.
    try { disk = (await client.readWorkspaceFile(open.path)).content; }
    catch { return; }
    const now = latest.current.buffer;
    if (now?.path !== open.path || now.saved !== open.saved || disk === now.saved || disk === external?.content) return;
    const clean = now.text === now.saved;
    if (now.text === disk) setBuffer({ ...now, saved: disk });
    else if (clean) {
      setBuffer({ ...now, saved: disk, text: disk, version: now.version + 1 });
      announce({ path: now.path });
    } else setExternal({ path: now.path, content: disk });
  });
  useEffect(() => {
    if (!active) return;
    void recheck();
    const listener = () => void recheck();
    window.addEventListener("focus", listener);
    return () => window.removeEventListener("focus", listener);
  }, [active]);
  useEffect(() => {
    if (!reloaded) return;
    const timer = setTimeout(() => announce(undefined), 4000);
    return () => clearTimeout(timer);
  }, [reloaded]);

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
    } else {
      void perform(async () => { if (await leave()) await read(item); }, true);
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

  async function write(path: string, text: string, fresh: boolean, createDirs = fresh) {
    if (path === projectPath || /\.ohw$/i.test(path)) throw new Error("Use File → Save As for project files.");
    let file;
    try { file = await client.writeWorkspaceFile(path, text, createDirs); }
    catch (e) { throw new Error(saveFailure(e)); }
    setBuffer(prev => prev && !fresh ? { ...prev, saved: text }
      : { path: file.path, saved: text, text, version: (prev?.version ?? 0) + 1 });
    setExternal(undefined);
    onSaved(file.path, text);
    reveal({ path: file.path, name: file.path.split("/").pop()!, is_dir: false });
    refresh((n) => n + 1);
  }

  // Another editor or a git pull may have changed the file since it was opened.
  async function store(onConflict?: () => void) {
    const file = latest.current.buffer;
    if (!file) return true;
    if (latest.current.locked) throw new Error("Wait for the running job to finish before saving " + file.path + ".");
    let disk: string | undefined;
    try { disk = (await client.readWorkspaceFile(file.path)).content; }
    catch (e) { if (!gone(e)) throw new Error(saveFailure(e)); }
    if (disk !== file.saved && disk !== file.text) {
      onConflict?.();
      const choice = await new Promise<Parameters<Conflict["settle"]>[0]>(resolve => {
        pending.current = { path: file.path, missing: disk === undefined, settle: resolve };
        settleConflict(pending.current);
      });
      pending.current = undefined;
      settleConflict(undefined);
      if (choice === "cancel") return false;
      if (choice === "reload") {
        open(file.path, disk!);
        return true;
      }
    }
    await write(file.path, file.text, false, disk === undefined);
    return true;
  }

  function save(as: boolean) {
    if (!buffer || disabled) return;
    if (as) show("Save File As");
    else void perform(() => store());
  }

  useImperativeHandle(ref, () => ({
    draft() {
      const { buffer } = latest.current;
      return buffer && buffer.text !== buffer.saved ? buffer.path : undefined;
    },
    async save(onConflict) {
      setBusy(true);
      setError("");
      try { return await store(onConflict); }
      finally { setBusy(false); }
    },
    fileSaved(path, content) {
      const { buffer: open, entries } = latest.current;
      if (open?.path === path) {
        const clean = open.text === open.saved;
        if (open.text === content) setBuffer({ ...open, saved: content });
        else if (clean) setBuffer({ ...open, saved: content, text: content, version: open.version + 1 });
        setExternal(clean || open.text === content ? undefined : { path, content, window: true });
      }
      if (!entries.some(e => e.path === path)) refresh(n => n + 1);
    },
  }));

  // The workbench handles Ctrl+S for sources and the project together.
  useEffect(() => {
    function shortcut(e: KeyboardEvent) {
      if (!active || !buffer || !saveShortcut(e) || !e.shiftKey || document.querySelector("dialog[open]")) return;
      e.preventDefault();
      if (!e.repeat) save(true);
    }
    document.addEventListener("keydown", shortcut);
    return () => document.removeEventListener("keydown", shortcut);
  });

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

  async function submit(input: string, add: boolean) {
    if (action === "Add Sim Files") {
      const paths = simPaths.split(/\r?\n/).map(p => p.trim()).filter(Boolean).map(p => workspacePath(p));
      if (!paths.length) throw new Error("Choose at least one simulation file.");
      addSim(paths);
      return;
    }
    const path = action === "Delete" ? "" : workspacePath(input.trim());
    if (action === "New File" || action === "Save File As") {
      if (path === buffer?.path) throw new Error("Choose a new path or use Save.");
      if (action === "New File" && !(await leave())) return;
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
      if (action === "New File" && add && !sources.includes(path)) update([...sources, path]);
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
        const home = inside(projectPath, old) ? "" : projectPath;
        if (home !== projectPath) relocate(home);
        select(undefined);
        await relink(old, undefined, home);
      } else {
        const moved = await client.renameWorkspaceEntry(old, path);
        const move = (p: string) => inside(p, old) ? moved.path + p.slice(old.length) : p;
        if (buffer) setBuffer((prev) => prev && { ...prev, path: move(prev.path) });
        if (move(projectPath) !== projectPath) relocate(move(projectPath));
        await relink(old, moved.path, move(projectPath));
        reveal(moved);
      }
    }
    refresh((n) => n + 1);
  }

  const used = action === "Delete" && entry ? references(entry.path) : [];
  const [filter, search] = useState("");
  useEffect(() => search(""), [projectPath, project.id]);
  const initial = action === "New File" ? root + (project.domain === "analog" ? "sources/analog/" : "sources/rtl/") :
    action === "Rename / Move" ? entry?.path :
    action === "Save File As" ? buffer?.path : dir ? dir + "/" : workspace ? "" : root;
  return (
    <div className="sources">
      <div className="source-header">
        <SourceTools lint={lint} sourceDir={root + "sources"} {...{ client, project, projectPath, disabled, apply, generate, clocks }} selected={entry?.path} refresh={() => refresh(n => n + 1)} reading={busy} />
        <LintPanel lint={lint} />
      </div>
      <aside>
        <WorkspaceHeader projectPath={projectPath} />
        <input className="file-filter" type="search" placeholder="Filter files…" aria-label="Filter files"
          value={filter} onChange={e => search(e.target.value)} />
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
                    disabled={busy} aria-pressed={buffer?.path === path}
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
              <button title={path} aria-pressed={buffer?.path === path} disabled={busy}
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
            <WorkspaceTree filter={filter} key={JSON.stringify([project.id, projectPath])} client={client} dir="" projectRoot={workspace ? "" : root.slice(0, -1)} onRoot={setEntries} revision={revision} expanded={expanded} selected={entry?.path}
              select={choose} sources={[...sources, ...simulation, ...constraints]} disabled={busy} />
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
          {reloaded?.path === buffer?.path && reloaded && <small className="green" role="status">Reloaded external change</small>}
          <button className="push" disabled={disabled || !buffer} onClick={() => save(false)} title="Save file (Ctrl+S)"><Save />Save</button>
          <button disabled={disabled || !buffer} onClick={() => save(true)} title="Save file as (Ctrl+Shift+S)"><SaveAll />Save As…</button>
        </div>
        {external && external.path === buffer?.path && <div className="error notice" role="alert">
          {external.window ? external.path + " was saved in another window. This window has different unsaved edits."
            : "File changed on disk. " + external.path + " has different unsaved edits here."}
          <button onClick={() => open(external.path, external.content)}>Reload</button>
          <button onClick={() => {
            setBuffer(prev => prev && { ...prev, saved: external.content });
            setExternal(undefined);
          }}>{external.window ? "Keep my edits" : "Keep mine"}</button>
        </div>}
        {!action && error && <div className="error" role="alert">{error}<button onClick={() => setError("")}>Dismiss</button></div>}
        {canPreview && schematic && <SchematicPreview key={buffer.saved} path={buffer.path} {...{ client, project, dirty }} />}
        {buffer ? <Editor diagnostics={diagnostics} logs={logs} lintIssues={lint?.result?.issues} location={buffer.location} path={buffer.path} text={buffer.text} version={buffer.version} edit={(text) => setBuffer((b) => b && { ...b, text })} />
          : <p className="empty">{busy ? "Loading…" : "Select a text file or create one in the workspace."}</p>}
      </div>
      {action && (
        <Modal title={action} close={() => show()} busy={busy}>
          <form onSubmit={(e) => {
            e.preventDefault();
            const data = new FormData(e.currentTarget);
            void perform(() => submit(String(data.get("path") ?? ""), data.has("add")));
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
            </> : action === "Delete" ? <>
              <p>Permanently delete <strong>{entry?.path}</strong>{entry?.is_dir && " and all its contents"}?
                {buffer && dirty && inside(buffer.path, entry!.path) && " Unsaved changes will be lost."}</p>
              {!!used.length && <div className="delete-warning">
                <strong className="amber">This project uses {entry?.is_dir ? "files in this folder" : "this file"}.</strong>
                <ul>{used.map((use, i) => <li key={i}>{use.label}{use.path !== entry?.path && <> · <code>{use.path}</code></>}</li>)}</ul>
                <small>{used.some(use => /^Macro .* (LEF|GDS)$/.test(use.label))
                  ? "Macros keep a missing LEF or GDS path until you relink or remove them. Other references" : "These references"
                } are removed{/\.ohw$/i.test(projectPath) && " and the project file is saved"}.</small>
              </div>}
            </> : (
              <label>Workspace path<input name="path" required defaultValue={initial} spellCheck={false} /></label>
            )}
            {action === "New File" && <label><input type="checkbox" name="add" defaultChecked />Add to Design Sources</label>}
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
      {leaving && createPortal(<LeaveFile {...leaving} locked={locked} />, document.body)}
      {conflict && createPortal(
        <Modal title="File changed on disk" close={() => conflict.settle("cancel")}>
          <p><strong>{conflict.path}</strong> {conflict.missing
            ? "no longer exists on disk. It was moved or deleted after you opened it."
            : "was modified outside this window after you opened it."}</p>
          <div className="actions">
            <button className="cancel" onClick={() => conflict.settle("cancel")}>Cancel</button>
            {!conflict.missing && <button className="cancel" onClick={() => conflict.settle("reload")}>Reload from disk</button>}
            <button className="danger" onClick={() => conflict.settle("overwrite")}>{conflict.missing ? "Write file again" : "Overwrite disk"}</button>
          </div>
        </Modal>, document.body)}
    </div>
  );
}
