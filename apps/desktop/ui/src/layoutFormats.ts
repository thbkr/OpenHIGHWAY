import type { LayoutInfo } from "./contracts/protocol";

export const streamExtensions = ["gds", "gdsii", "oas", "oasis"];
export const streamLayout = /\.(gds|gdsii|oas|oasis)$/i;
export const physicalLayout = /\.(gds|gdsii|oas|oasis|mag)$/i;
export const viewerLayout = /\.(def|gds|gdsii|oas|oasis|mag)$/i;

export function binaryFile(path: string) {
  return streamLayout.test(path) || /\.(odb|png|jpe?g|bmp|gif|webp|ico|pdf|fst|ghw|zip|gz|bz2|xz|tar|7z|bin|exe|o|so|dll|wasm)$/i.test(path);
}

export function layoutMetadata({ format, cell_count, instance_count }: Pick<LayoutInfo, "format" | "cell_count" | "instance_count">) {
  return [
    format?.toUpperCase(),
    cell_count == null ? "" : cell_count.toLocaleString("en-US") + (cell_count === 1 ? " cell" : " cells"),
    instance_count == null ? "" : instance_count.toLocaleString("en-US") + (instance_count === 1 ? " inst" : " insts"),
  ].filter(Boolean).join(" · ");
}
