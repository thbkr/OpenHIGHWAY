import { listen } from "@tauri-apps/api/event";

export const technicalInput = { autoCapitalize: "off", autoCorrect: "off", spellCheck: false } as const;

export function shortcut(key: string, shift = false, platform = typeof navigator === "undefined"
  ? "" : navigator.platform || navigator.userAgent) {
  return /Mac/i.test(platform)
    ? "⌘" + (shift ? "⇧" : "") + key
    : "Ctrl+" + (shift ? "Shift+" : "") + key;
}

export function guardWebView(event: KeyboardEvent) {
  const key = event.key.toLowerCase();
  if (event.key === "F5" || ((event.ctrlKey || event.metaKey) && !event.altKey &&
    (event.code === "KeyR" || key === "r" || (event.ctrlKey && (event.code === "KeyJ" || key === "j"))))) {
    event.preventDefault();
  }
}

// Native Edit menu actions can target the last focused control after its pane is hidden.
export function blockHiddenHistory(event: InputEvent) {
  if (event.inputType !== "historyUndo" && event.inputType !== "historyRedo") return;
  if (event.target instanceof HTMLElement && !visible(event.target)) event.preventDefault();
}

function visible(element: HTMLElement) {
  for (let node: HTMLElement | null = element; node; node = node.parentElement) {
    const style = getComputedStyle(node);
    if (node.hidden || node.inert || style.display === "none" || style.visibility === "hidden") return false;
  }
  return true;
}

type HistoryCommand = "undo" | "redo";
const handlers = new WeakMap<Element, (command: HistoryCommand) => void>();

// Keep CodeMirror in the lazy Sources bundle and share the same stack with both floorplan views.
export function registerHistory(root: Element, handle: (command: HistoryCommand) => void) {
  handlers.set(root, handle);
  return () => { handlers.delete(root); };
}

// WebKit can undo in a previous input if the current focus has no native edit.
type Field = HTMLInputElement | HTMLTextAreaElement;
let focus: { field: Field; initialValue: string } | null = null;
let editedField: EventTarget | null = null;
let nativeRedoField: Field | null = null;
let runningNativeHistory = false;

// Each focus starts a distinct edit, even when the same control is revisited.
export function fieldEditState(field: Element) {
  if (!focus || focus.field !== field) return;
  return { focus, restored: runningNativeHistory && focus.field.value === focus.initialValue };
}

export function trackFieldEdit(event: Event) {
  const target = event.target;
  if (event.type === "input") {
    const { inputType } = event as InputEvent;
    if (runningNativeHistory || inputType === "historyUndo" || inputType === "historyRedo") return;
    editedField = target === document.activeElement ? target : null;
  } else {
    const field = event.type === "focus" && target instanceof HTMLElement && target.matches("input,textarea")
      ? target as Field : null;
    focus = field && { field, initialValue: field.value };
    editedField = null;
  }
  nativeRedoField = null;
}

export function dispatchHistory(command: HistoryCommand) {
  if (runningNativeHistory) return;
  const target = document.activeElement;
  if (target instanceof HTMLElement && visible(target)) {
    const editor = target.closest(".cm-editor");
    if (editor) return handlers.get(editor)?.(command);
    if (target.matches("input:not([type=hidden]),textarea")) {
      const field = target as Field;
      if (editedField === field || (command === "redo" && nativeRedoField === field) ||
        (field.value !== "" && !field.closest(".floorplan"))) {
        const { value, selectionStart, selectionEnd } = field;
        runningNativeHistory = true;
        try {
          document.execCommand(command);
        } finally {
          runningNativeHistory = false;
        }
        if (document.activeElement !== field) return;
        const changed = value !== field.value ||
          selectionStart !== field.selectionStart || selectionEnd !== field.selectionEnd;
        if (focus?.field === field) {
          // At the focus value only an immediate redo should use this field's history.
          editedField = changed && field.value !== focus.initialValue ? field : null;
          nativeRedoField = changed && command === "undo" ? field : null;
        }
        if (changed) return;
      }
    }
  }
  if (document.querySelector("dialog[open]")) return;
  nativeRedoField = null;
  for (const controls of document.querySelectorAll<HTMLElement>(".floorplan .undo-controls")) {
    if (visible(controls)) return handlers.get(controls)?.(command);
  }
}

export function listenForHistory() {
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
  let active = true;
  const webview = import("@tauri-apps/api/webviewWindow")
    .then(api => api.getCurrentWebviewWindow()).catch(() => ({ listen }));
  const subscriptions = (["undo", "redo"] as const).map(command => webview.then(win =>
    win.listen("openhighway://edit-" + command, () => {
      if (active) dispatchHistory(command);
    })).catch(() => undefined));
  return () => {
    active = false;
    for (const subscription of subscriptions) void subscription.then(stop => stop?.());
  };
}
