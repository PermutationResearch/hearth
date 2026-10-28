# Selective journal retrieval alongside OptChat

The built-in agent keeps its existing OptChat view and can ask `thread_search`
for original journal passages when a question needs older details:

```json
{"query":"invoice rounding correction", "scope":"history", "limit":5}
```

`history` searches only this thread and the predecessor ranges actually
inherited at handover; the current turn is excluded. Results are ranked text
matches from the recorded journal with a thread ID, event sequence, timestamp,
character offset and bounded source passage. The offset is within the searchable
representation of that event, not necessarily its original JSON serialization.
Messages and tool results use their source text plus remaining recorded fields;
other events use their serialized journal payload. Path separators are also
treated as word boundaries without altering the returned source. Search calls
and their quoted results are excluded from later searches.

The existing `team` scope remains the default and searches threads the starter
may view. History scope is available to built-in agent threads whose frozen
tool selection permits `thread_search`; native and external provider threads
use a separate tool loop and do not gain this capability.

Search uses PostgreSQL lexical matching and ranking; it does not use the dense
embedding and model reranker from the research benchmark. It is invoked by the
agent, so ordinary turns incur no search call. Search reads recorded text in
512-character passages whose overlap is at least 128 characters and up to the
query length (at most 500 characters). Queries of at most 128 characters read a
passage index maintained in the journal's own transactions; longer queries scan
the eligible journal text. Search cost and the index's write overhead have not
yet been qualified on long production journals. Query terms and exclusions
apply within each passage, so terms far
apart in one event can require separate searches; a negative term elsewhere in
an event does not exclude a matching passage. Results are capped at 4,000 bytes
to reduce context pressure; a request can still exceed a model's remaining
window if other context has already filled it.

The journal holds the source as Hearth recorded it, including subsequent
historical redactions. Some tools already cut their output before the event is
written (for example, bash output is capped at 30,000 characters); discarded
bytes from earlier runs cannot be recovered by search. OptChat's separate
memory projection may be shorter still. The passage index holds a derived copy
of searchable journal text; a journal insert or redaction rewrites that event's
passages in the same transaction. Migration 64 backfills the index, which takes
time and disk space proportional to the journal.
