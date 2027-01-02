import { useEffect, useEffectEvent, useRef, type KeyboardEvent as ReactKeyboardEvent, type ReactNode, type SyntheticEvent } from "react";
import { X } from "lucide-react";

export function ModalClose({ close, busy = false }: { close: () => void; busy?: boolean }) {
  return <button type="button" className="push modal-close" disabled={busy} onClick={close} aria-label="Close">
    <X size={16} strokeWidth={2} aria-hidden="true" />
  </button>;
}

const fields = "input:enabled:not([type=hidden],[type=file]),select:enabled,textarea:enabled";

/** Shared behavior of every modal dialog: initial focus, Esc, and focus restoration. */
export function useDialog(close: () => void, busy = false) {
  const ref = useRef<HTMLDialogElement>(null);
  const settled = useRef(false);
  useEffect(() => {
    const dialog = ref.current!;
    const previous = document.activeElement;
    dialog.showModal();
    return () => {
      dialog.close();
      settled.current = false;
      // The dialog has already left the page here, so the browser cannot restore focus itself.
      const focused = document.activeElement;
      if (previous instanceof HTMLElement && previous.isConnected && (!focused || focused === document.body)) previous.focus();
    };
  }, []);
  // showModal() focuses the × button. Move on to the first field, including one
  // that appears after loading, until the user has moved the focus themselves.
  useEffect(() => {
    const dialog = ref.current!;
    if (settled.current) return;
    const focused = document.activeElement;
    if (focused !== dialog && focused !== document.body && !focused?.matches(".modal-close")) {
      settled.current = true;
      return;
    }
    const target = dialog.querySelector<HTMLElement>("[data-autofocus]:enabled") ??
      dialog.querySelector<HTMLElement>(fields) ??
      dialog.querySelector<HTMLElement>("button:enabled:not(.modal-close)");
    if (!target) return;
    settled.current = true;
    target.focus();
  });
  const dismiss = useEffectEvent(() => { if (!busy) close(); });
  return {
    ref,
    // Chrome closes a dialog on a repeated Esc without a cancelable event, which
    // would bypass a declined confirmation. Handle the key first.
    onKeyDown(e: ReactKeyboardEvent) {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      e.preventDefault();
      if (!e.repeat) dismiss();
    },
    onCancel(e: SyntheticEvent) {
      if (e.target !== ref.current) return;
      e.preventDefault();
      dismiss();
    },
  };
}

export function Modal({ title, close, children, busy = false }: {
  title: string;
  close: () => void;
  children: ReactNode;
  busy?: boolean;
}) {
  const dialog = useDialog(close, busy);
  return (
    <dialog className="modal" aria-label={title} {...dialog}>
      <h2>{title}<ModalClose close={close} busy={busy} /></h2>
      {children}
    </dialog>
  );
}

export function saveShortcut(e: KeyboardEvent) {
  return (e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "s" && !e.defaultPrevented;
}
