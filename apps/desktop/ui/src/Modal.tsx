import { useEffect, useRef, type ReactNode } from "react";
import { X } from "lucide-react";

export function ModalClose({ close, busy = false }: { close: () => void; busy?: boolean }) {
  return <button type="button" className="push modal-close" disabled={busy} onClick={close} aria-label="Close">
    <X size={16} strokeWidth={2} aria-hidden="true" />
  </button>;
}

export function Modal({ title, close, children, busy = false }: {
  title: string;
  close: () => void;
  children: ReactNode;
  busy?: boolean;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  return (
    <dialog className="modal" aria-label={title} ref={ref} onCancel={(e) => {
      e.preventDefault();
      if (!busy) close();
    }}>
      <h2>{title}<ModalClose close={close} busy={busy} /></h2>
      {children}
    </dialog>
  );
}

export function saveShortcut(e: KeyboardEvent) {
  return (e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === "s" && !e.defaultPrevented;
}
