import { createContext, lazy, Suspense, useContext, useState } from "react";
import { createPortal } from "react-dom";
import type { PackageDigitalMacroResponse, ProjectManifest } from "./contracts/protocol";
import type { OpenHighwayClient } from "./transport/client";

export const ProjectPath = createContext("");

export type PackageProps = {
  client: OpenHighwayClient;
  project: ProjectManifest;
  update: (project: ProjectManifest) => void;
  locked: boolean;
};
export const Packager = lazy(() => import("./MacroDialog"));

export function PackageMacro(props: PackageProps) {
  const projectPath = useContext(ProjectPath);
  const [open, show] = useState(false);
  return <>
    <button type="button" className="purple" disabled={props.locked} onClick={() => show(true)}>Hard Macro Packager</button>
    {open && createPortal(<Suspense fallback="Opening packager…">
      <Packager {...props} projectPath={projectPath} close={() => show(false)} />
    </Suspense>, document.body)}
  </>;
}

export type DigitalPackage = { result: PackageDigitalMacroResponse; pdk: string; projectPath: string; sourceDir?: string };
export const LastDigitalPackage = createContext<{
  lastPackage?: DigitalPackage; remember: (pack: DigitalPackage) => void;
}>({ remember: () => {} });
export const DigitalPackager = lazy(() => import("./MacroDialog").then(module => ({ default: module.DigitalMacroDialog })));
