const EVENT_HASH = /^#event-([0-9]+)$/;

/** Open a specific displayed message in one thread's conversation. */
export function jumpToSourceEvent(list: ParentNode | null, hash: string): boolean {
  const match = EVENT_HASH.exec(hash);
  if (!match || !list) return false;
  const target = list.querySelector(`[data-search-key="user-${match[1]}"], [data-search-key="agent-${match[1]}"]`);
  if (!target) return false;
  target.scrollIntoView?.({ block: "center" });
  return true;
}
