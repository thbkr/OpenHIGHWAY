/** Marks a result whose sources or settings have changed since. */
export function Outdated({ children = "Outdated" }: { children?: string }) {
  return <strong className="stale-badge" title="Inputs changed since this result">{children}</strong>;
}
