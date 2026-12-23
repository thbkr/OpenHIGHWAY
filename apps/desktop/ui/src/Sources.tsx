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
import { ChevronDown, Download, FileCode2, FolderOpen, RotateCcw } from "lucide-react";
import type { ProjectManifest } from "./contracts/protocol";
import { examples } from "./demo";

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

function Editor({ path, project }: { path: string; project: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const editor = useRef<EditorView | null>(null);
  const [status, setStatus] = useState("Local draft");
  useEffect(() => {
    const key = "openhighway:" + project + ":" + path;
    let doc = Object.hasOwn(examples, path) ? examples[path] : "";
    try {
      doc = localStorage.getItem(key) ?? doc;
    } catch {
      setStatus("Session only");
    }
    const view = new EditorView({
      parent: ref.current!,
      doc,
      extensions: [
        EditorState.tabSize.of(4),
        lineNumbers(),
        foldGutter(),
        history(),
        bracketMatching(),
        highlightActiveLine(),
        highlightActiveLineGutter(),
        keymap.of([...defaultKeymap, ...historyKeymap, ...searchKeymap, indentWithTab]),
        path.endsWith(".spice") ? [] : StreamLanguage.define(path.endsWith(".sdc") ? tcl : verilog),
        theme,
        colors,
        EditorView.updateListener.of((update) => {
          if (!update.docChanged) return;
          try {
            localStorage.setItem(key, update.state.doc.toString());
            setStatus("Saved locally");
          } catch {
            setStatus("Session only");
          }
        }),
      ],
    });
    editor.current = view;
    return () => view.destroy();
  }, [path, project]);
  return (
    <div className="editor">
      <div className="strip">
        <FileCode2 className="purple" />
        {path}
        <small className="push">{status}</small>
        <button
          title="Restore example"
          disabled={!Object.hasOwn(examples, path)}
          onClick={() => {
            const view = editor.current!;
            if (window.confirm("Replace this local draft with the example?"))
              view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: examples[path] } });
          }}
        >
          <RotateCcw />
        </button>
        <button
          title="Download source"
          onClick={() => {
            const a = document.createElement("a");
            a.href = URL.createObjectURL(
              new Blob([editor.current!.state.doc.toString()], { type: "text/plain" }),
            );
            a.download = path.split("/").pop()!;
            a.click();
            setTimeout(() => URL.revokeObjectURL(a.href), 1000);
          }}
        >
          <Download />
        </button>
      </div>
      <div ref={ref} className="cm-host" />
    </div>
  );
}

export default function Sources({ project }: { project: ProjectManifest }) {
  const [path, select] = useState(project.source_files[0]);
  const files = [...new Set(project.source_files)];
  const directory = (file: string) => file.slice(0, file.lastIndexOf("/") + 1);
  return (
    <div className="sources">
      <aside>
        <h3>Project files</h3>
        {[...new Set(files.map(directory))].map((dir) => (
          <details open key={dir}>
            <summary title={dir}>
              <ChevronDown />
              <FolderOpen className="blue" />
              {dir.slice(0, -1).split("/").pop() || "Project root"}
            </summary>
            {files
              .filter((f) => directory(f) === dir)
              .map((file) => (
                <button key={file} title={file} aria-pressed={file === path} onClick={() => select(file)}>
                  <FileCode2 />
                  {file.slice(dir.length)}
                </button>
              ))}
          </details>
        ))}
        <p>Edits stay in this browser. Runs read files from the workspace.</p>
      </aside>
      <Editor path={path} project={project.id} key={path} />
    </div>
  );
}
