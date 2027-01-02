export function isTestbench(path: string) {
  const parts = path.replaceAll("\\", "/").toLowerCase().split("/");
  const name = parts.pop()!;
  return parts.includes("sim") || /^tb_|_tb(?:\.|$)/.test(name);
}

export function isFilelist(path: string) {
  return /\.f$/i.test(path);
}

export function addToDesign(path: string, analog: boolean) {
  if (isFilelist(path)) return false;
  return (analog && /\.(sp|spice|cir|sch)$/i.test(path)) || !isTestbench(path);
}

export function newFileError(path: string) {
  const parts = path.replaceAll("\\", "/").split("/");
  const name = parts.at(-1);
  if (!name) return "Enter a file name.";
  if (parts.includes("..")) return "Use a workspace-relative path without '..'.";
  if (!/^[a-zA-Z0-9_.-]+$/.test(name) || name.endsWith(".") || name.startsWith("-"))
    return "Use letters, numbers, underscores, dots or hyphens. Avoid spaces, leading hyphens and trailing dots.";
  return "";
}
