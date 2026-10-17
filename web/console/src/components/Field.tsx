import { type ReactElement, cloneElement, useId } from "react";

/** A labelled form control. The label names the control; the hint or error
 * describes it (aria-describedby), so neither becomes part of its name. */
export function Field({
  label,
  error,
  hint,
  children,
}: {
  label: string;
  error?: string | false;
  hint?: string;
  children: ReactElement<{ id?: string; "aria-describedby"?: string; "aria-invalid"?: boolean }>;
}) {
  const id = useId();
  const noteId = `${id}-note`;
  const note = error || hint;
  return (
    <div className="field">
      <label className="label" htmlFor={id}>
        {label}
      </label>
      {cloneElement(children, {
        id,
        "aria-describedby": note ? noteId : undefined,
        "aria-invalid": error ? true : undefined,
      })}
      {error ? (
        <span id={noteId} className="field-error">
          {error}
        </span>
      ) : hint ? (
        <span id={noteId} className="hint mono">
          {hint}
        </span>
      ) : null}
    </div>
  );
}
