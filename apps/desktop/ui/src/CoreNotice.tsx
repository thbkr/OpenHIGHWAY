import { replacedCore, type Bounds } from "./floorplan";

/** Says that the core moved because it no longer fits into the die. */
export function CoreNotice({ before, now }: { before?: Bounds; now: Bounds }) {
  const core = before && replacedCore(before, now);
  return core ? <small className="amber core-notice" role="status">
    Core Area moved inside the new die: {now.core!.join(" ")} (was {core.join(" ")}).
  </small> : null;
}
