import { type ReactNode, useEffect, useId, useRef } from "react";

/** A modal using the native <dialog>: focus trapping, Escape and the
 * backdrop come from the browser. Mark the field to focus first with
 * `data-autofocus`. Children mount only while open, so forms
 * start fresh each time. */
export function Dialog({
  open,
  onClose,
  title,
  wide = false,
  children,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  /** Most of the screen, for a picture or a page. */
  wide?: boolean;
  children: ReactNode;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const titleId = useId();

  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) {
      try {
        d.showModal();
      } catch {
        d.setAttribute("open", ""); // test DOMs without showModal
      }
      // React's autoFocus runs before the dialog opens, when focus cannot land;
      // fields ask for it with data-autofocus instead.
      d.querySelector<HTMLElement>("[data-autofocus]")?.focus();
    } else if (!open && d.open) {
      try {
        d.close();
      } catch {
        d.removeAttribute("open");
      }
    }
  }, [open]);

  return (
    <dialog ref={ref} aria-labelledby={titleId} onClose={onClose} className={wide ? "wide" : undefined}>
      {open && (
        <>
          <header className="dialog-head">
            <h2 id={titleId}>{title}</h2>
            <button type="button" className="quiet" aria-label="Close" onClick={onClose}>
              ×
            </button>
          </header>
          {children}
        </>
      )}
    </dialog>
  );
}
