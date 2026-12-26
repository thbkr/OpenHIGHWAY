import { cloneElement, isValidElement, useEffect, useLayoutEffect, useState, type ComponentProps, type ReactElement, type ReactNode } from "react";
import { SignalBrowser, type SignalBrowserProps } from "./SignalBrowser";
import { recallWaveform, rememberWaveform } from "./waveSession";
import { WaveViewer } from "./WaveViewer";

type Parent = ReactElement<{ className?: string; children: ReactNode[] }>;

/** The parts of the viewer around its own signal browser, which owns the props that select signals. */
function parts(view: Parent) {
  const sections = view.props.children;
  const grid = sections.find((node): node is Parent => isValidElement<{ className?: string }>(node) && node.props.className === "wave-grid");
  const [browser, ...rest] = grid?.props.children ?? [];
  if (!grid || !isValidElement<SignalBrowserProps>(browser) || !browser.props.select) return;
  return { sections, grid, browser: browser.props, rest };
}

/**
 * The waveform viewer with a signal browser that searches all modules, and with the signals
 * that were selected before a reload. WaveViewer keeps the selection to itself and its file is
 * left as it is, so this takes the rendered tree and exchanges the browser in it.
 */
export function WavePanel({ projectId, path, ...props }: ComponentProps<typeof WaveViewer> & { projectId: string; path: string }) {
  const view = WaveViewer(props) as Parent;
  const found = parts(view);
  const [saved] = useState(() => recallWaveform(projectId));
  const ids = found?.browser.ids;
  useLayoutEffect(() => {
    if (saved?.path !== path) return;
    const known = new Set(props.info.signals.map(s => s.id));
    const kept = saved.ids.filter(id => known.has(id));
    if (kept.length) found?.browser.select(kept);
  }, []);
  useEffect(() => {
    if (ids) rememberWaveform(projectId, { path, ids });
  }, [projectId, path, ids]);
  if (!found) return view;
  const grid = cloneElement(found.grid, undefined, <SignalBrowser {...found.browser} />, ...found.rest);
  return cloneElement(view, undefined, ...found.sections.map(node => node === found.grid ? grid : node));
}
