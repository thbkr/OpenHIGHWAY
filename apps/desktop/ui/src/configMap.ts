const jsonStart = /^[{"\[]/;

type MapResult = { value: Record<string, unknown> } | { error: string };

export type NumberDrafts = Record<string, { text: string; label: string }>;

export function numberError(drafts: NumberDrafts) {
  const labels = Object.values(drafts).map(d => d.label);
  return labels.length ? "Fix invalid numbers in Flow Config before running: " + labels.join(", ") : "";
}

export type ExtraDraft = { key: string; text: string; error: string };

export function isExtraVariable(key: string) {
  return key === "extra_mk_vars" || key === "extra_json";
}

export function parseKeyValueMap(text: string): MapResult {
  const input = text.trim();
  if (jsonStart.test(input)) {
    try {
      const value = JSON.parse(input);
      if (value && typeof value === "object" && !Array.isArray(value)) return { value };
      return { error: "Expected a JSON object, not an array or primitive." };
    } catch {
      return { error: "Invalid JSON. Enter a JSON object or KEY = value lines." };
    }
  }

  const entries: [string, unknown][] = [];
  for (const [i, raw] of text.split("\n").entries()) {
    const line = raw.trim();
    if (!line || line.startsWith("#")) continue;
    const prefix = "Line " + (i + 1) + ": ";
    const equals = line.indexOf("=");
    if (equals < 0) return { error: prefix + "expected KEY = value." };
    const key = line.slice(0, equals).replace(/^export\s+/, "").trim();
    if (!/^[A-Za-z_]\w*$/.test(key)) return { error: prefix + "invalid variable name." };
    const token = line.slice(equals + 1).trim();
    if (!token) return { error: prefix + "missing value for " + key + "." };

    let value: unknown = token;
    if (jsonStart.test(token)) {
      try { value = JSON.parse(token); }
      catch { return { error: prefix + "invalid JSON value for " + key + "." }; }
    } else if (token === "true" || token === "false") value = token === "true";
    else if (Number.isFinite(Number(token))) value = Number(token);
    entries.push([key, value]);
  }
  return { value: Object.fromEntries(entries) };
}
