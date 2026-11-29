import { FileText } from "lucide-react";
import { type KeyboardEvent, useEffect, useId, useRef, useState } from "react";

const TRAILING_SLASHES = /\/+$/;

const SHOWN = 30;

/** Mentions one of the thread's changed files (the latest authorized changes
 * snapshot, not a filesystem browser). A footer button, shown only when the
 * snapshot lists files, opens a search tray in the composer; choosing a path
 * hands it to `onPick`. Nothing is attached: the agent reads the file with the
 * thread's own account. Escape or an outside click closes it. */
export function FilePicker({ files, disabled, onPick, onClose }: {
  files: string[];
  disabled: boolean;
  onPick: (path: string) => void;
  onClose: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const root = useRef<HTMLSpanElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const id = useId();
  const unique = [...new Set(files)];
  const matching = unique.filter((path) => path.toLocaleLowerCase().includes(query.toLocaleLowerCase()));
  const shown = matching.slice(0, SHOWN);
  useEffect(() => {
    if (!open) return;
    search.current?.focus();
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) {
        setOpen(false);
        setQuery("");
      }
    };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);
  if (unique.length === 0) return null;

  function pick(path: string) {
    setOpen(false);
    setQuery("");
    onPick(path);
  }
  function onKey(e: KeyboardEvent<HTMLInputElement>) {
    if (e.nativeEvent.isComposing) return;
    if (e.key === "Enter") {
      e.preventDefault();
      if (shown[0]) pick(shown[0]);
    } else if (e.key === "Escape") {
      e.preventDefault();
      setOpen(false);
      setQuery("");
      onClose();
    }
  }
  const count = `${unique.length} changed file${unique.length === 1 ? "" : "s"}`;
  return (
    <span ref={root} className="file-pick">
      <button
        type="button"
        className="quiet small"
        aria-label="Mention a changed file"
        title={`Mention a changed file · ${count}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        disabled={disabled}
        onClick={() => (open ? (setOpen(false), setQuery("")) : setOpen(true))}
      >
        <FileText size={14} aria-hidden="true" />
        {unique.length}
      </button>
      {open && (
        <div id={id} role="dialog" aria-label="Changed files" className="file-picker">
          <input ref={search} type="search" aria-label="Search changed files" placeholder="Search changed files"
            value={query} maxLength={500} onChange={(e) => setQuery(e.target.value)} onKeyDown={onKey} />
          {shown.length ? (
            <ul>
              {shown.map((path) => {
                const trimmed = path.replace(TRAILING_SLASHES, "");
                const cut = trimmed.lastIndexOf("/");
                return (
                  <li key={path}>
                    <button type="button" aria-label={path} title={path} onClick={() => pick(path)}>
                      <span className="file-name">{trimmed.slice(cut + 1)}</span>
                      {cut > 0 && <span className="file-dir">{trimmed.slice(0, cut)}</span>}
                    </button>
                  </li>
                );
              })}
            </ul>
          ) : (
            <p className="file-picker-empty">No matching files.</p>
          )}
          <p className="file-picker-note">
            {matching.length > SHOWN && `Showing ${SHOWN} of ${matching.length}; type to narrow. `}
            Adds the path to your message. The agent reads the file itself.
          </p>
        </div>
      )}
    </span>
  );
}
