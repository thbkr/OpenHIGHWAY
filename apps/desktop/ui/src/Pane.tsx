import { createContext, memo, useLayoutEffect, useRef, type ReactNode } from "react";

/** False inside a tab that is mounted but not on screen. */
export const PaneVisible = createContext(true);

// A hidden tab keeps its last contents. It neither re-renders for every log line
// nor loads the next layout until it is on screen again.
const Content = memo(({ children }: { update: boolean; children: ReactNode }) => children, (_, next) => !next.update);

/**
 * One workspace tab. After the first visit it stays mounted so its inputs, scroll
 * position and camera survive a tab switch. The hidden pane keeps its exact size,
 * so no ResizeObserver fires and revealing a layout needs no backend render.
 */
export function Pane({ name, visible, column, live = false, children }: {
  name: string;
  visible: boolean;
  column: 1 | 3;
  /** Keep updating while hidden. */
  live?: boolean;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const size = useRef<ResizeObserverSize | undefined>(undefined);
  useLayoutEffect(() => {
    const { style } = ref.current!;
    if (!visible) {
      const focused = document.activeElement;
      if (focused instanceof HTMLElement && ref.current?.contains(focused)) focused.blur();
      if (size.current) {
        style.width = size.current.inlineSize + "px";
        style.height = size.current.blockSize + "px";
      }
      return;
    }
    style.width = style.height = "";
    const observer = new ResizeObserver(([entry]) => { size.current = entry.borderBoxSize[0]; });
    observer.observe(ref.current!);
    return () => observer.disconnect();
  }, [visible]);
  return <div className="workspace" ref={ref} hidden={!visible} inert={!visible} data-pane={name} style={{ gridColumn: column }}>
    <PaneVisible value={visible}><Content update={visible || live}>{children}</Content></PaneVisible>
  </div>;
}
