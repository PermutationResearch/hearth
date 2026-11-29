/** Coalesces streamed reply text so a fast model cannot force one React
 * render per token. The journal remains the authority: a frame delivers the
 * text received since the last frame, in order, and nothing else.
 *
 * `schedule` runs `flush` on the next frame; `flush()` delivers immediately
 * and is how a stored event that ends the reply drains the buffer first. */
export function createDeltaBuffer(
  schedule: (flush: () => void) => void,
  emit: (text: string) => void,
) {
  let pending = "";
  let scheduled = false;
  let live = true;

  const flush = () => {
    scheduled = false;
    if (!live || pending === "") return;
    const text = pending;
    pending = "";
    emit(text);
  };

  return {
    push(text: string) {
      if (!live || text === "") return;
      pending += text;
      if (!scheduled) {
        scheduled = true;
        schedule(flush);
      }
    },
    /** Deliver what is buffered now; a queued frame becomes a no-op. */
    flush() {
      flush();
    },
    /** Discard what is buffered without emitting it; used when the server
     * replaces the live text with a `partial` or asks for a resync. */
    drop() {
      pending = "";
    },
    /** Drop buffered text and ignore a frame already queued by a slow
     * browser. The hook calls this when its stream is disposed. */
    dispose() {
      live = false;
      pending = "";
    },
  };
}
