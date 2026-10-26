import { useEffect, useMemo, useRef, useState } from "react";
import { diffIndex, parseDiff, statusEntries, type DiffFile } from "../diff";
import type { ChangesSnapshot } from "../types";

import type {AnchorSelection} from "../workbench";

type Result = { file?: DiffFile; error?: string };

/** The existing snapshot is the authority: no new guest filesystem reads.
 * One selected file is parsed at a time, with cancellation on selection or
 * unmount. With two panes there are at most two active diff workers. */
export function DiffReview({ snapshot, onAnchor }: { snapshot: ChangesSnapshot; onAnchor?: (selection: AnchorSelection) => void }) {
  const indexed = useMemo(() => diffIndex(snapshot.diff ?? ""), [snapshot.diff]);
  const status = useMemo(() => statusEntries(snapshot.status ?? []), [snapshot.status]);
  const files = useMemo(() => [...new Set([
    ...indexed.map((f) => f.path),
    ...status.map((f) => f.path),
  ])], [indexed, status]);
  const [chosen, setChosen] = useState("");
  const selected = files.includes(chosen) ? chosen : files[0];
  const patch = indexed.find((f) => f.path === selected);
  const [results, setResults] = useState<Map<string, Result>>(() => new Map());
  const [attempt, setAttempt] = useState(0);
  const target = useRef<HTMLDivElement>(null);
  const focusRequested = useRef(false);
  const result = selected ? results.get(selected) : undefined;
  useEffect(() => {
    if (!patch || result) return;
    const raw = (snapshot.diff ?? "").slice(patch.start, patch.end);
    let disposed = false;
    let worker: Worker | undefined;
    let timer: number | undefined;
    const finish = (next: Result) => {
      if (!disposed) setResults((old) => new Map(old).set(selected, next));
    };
    try {
      if (typeof Worker !== "undefined") {
        worker = new Worker(new URL("../diff.worker.ts", import.meta.url), { type: "module" });
        worker.onmessage = (event: MessageEvent<Result>) => finish(event.data);
        worker.onerror = () => finish({ error: "Could not load this file's diff. Retry this file." });
        worker.postMessage(raw);
      } else {
        // Same parser on browsers without workers; the captured patch is bounded.
        timer = window.setTimeout(() => {
          try {
            const parsed = parseDiff(raw);
            if (parsed.length !== 1) throw new Error("The captured patch could not be read as one file.");
            finish({ file: parsed[0] });
          } catch (error) { finish({ error: error instanceof Error ? error.message : String(error) }); }
        }, 0);
      }
    } catch (error) { finish({ error: error instanceof Error ? error.message : String(error) }); }
    return () => { disposed = true; worker?.terminate(); window.clearTimeout(timer); };
  }, [selected, patch, result, snapshot.diff, attempt]);
  useEffect(() => {
    if (focusRequested.current && (result || !patch)) {
      target.current?.focus({ preventScroll: true });
      target.current?.scrollIntoView?.({ block: "nearest" });
      focusRequested.current = false;
    }
  }, [selected, result, patch]);
  const select = (path: string) => { focusRequested.current = true; setChosen(path); };
  if (files.length === 0) return <p className="dim small">No captured file changes.</p>;
  const position = files.indexOf(selected);
  return (
    <div className="diff-review">
      <nav aria-label="Changed files" className="diff-files">
        {files.map((path) => (
          <button type="button" key={path} className="diff-file-link" aria-current={selected === path ? "true" : undefined}
            onClick={() => select(path)}>{path}{" "}<span className="dim">{status.find((f) => f.path === path)?.state}</span></button>
        ))}
      </nav>
      <div className="diff-navigation">
        <button type="button" className="quiet small" disabled={position <= 0} onClick={() => select(files[position - 1])}>Previous file</button>
        <span className="small dim">{position + 1} of {files.length}</span>
        <button type="button" className="quiet small" disabled={position >= files.length - 1} onClick={() => select(files[position + 1])}>Next file</button>
      </div>
      <div className="selected-diff" ref={target} tabIndex={-1} aria-label={`Diff for ${selected}`}>
        <h3 className="mono">{selected}</h3>
        {!patch ? <p className="small dim">No patch was captured for this file. It may be untracked, renamed, or outside the captured size limit.</p> : !result ? (
          <p role="status" className="small dim">Loading this file's diff…</p>
        ) : result.error ? (
          <div role="alert"><p className="error small">{result.error}</p>
            <button type="button" className="secondary small" onClick={() => {
              setResults((old) => { const next = new Map(old); next.delete(selected); return next; });
              setAttempt((n) => n + 1);
            }}>Retry file</button>
          </div>
        ) : result.file && (
          <>
            <p className="diff-count small"><span className="add">+{result.file.added}</span>{" "}<span className="del">−{result.file.removed}</span></p>
            {result.file.binary && <p className="small dim">Binary file; no textual diff.</p>}
            <pre className={`diff${onAnchor ? " has-review-anchors" : ""}`} tabIndex={0} aria-label={`Patch for ${selected}`}>
              {result.file.lines.map((line, i) => <span key={i} className={`dl dl-${line.kind}`}>
                {onAnchor && <>{(["before", "after"] as const).map(side => {
                  const number = side === "before" ? line.oldLine : line.newLine;
                  const path = (side === "before" ? result.file!.oldPath : result.file!.newPath) ?? selected;
                  return number !== undefined && line.quote !== undefined ? <button key={side} type="button" className="diff-anchor-number"
                    aria-label={`Comment on ${side} ${path} line ${number}`}
                    onClick={() => onAnchor({path, side, line_start: number, line_end: number, quote: line.quote!})}>{number}</button>
                    : <span key={side} aria-hidden="true" />;
                })}</>}
                <span className="diff-line-content">{line.text}{"\n"}</span>
              </span>)}
            </pre>
          </>
        )}
      </div>
      {snapshot.truncated && <p className="small error">Captured diff was cut at 200 KB. This is not a complete review of the changes.</p>}
    </div>
  );
}
