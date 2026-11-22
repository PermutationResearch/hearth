#!/usr/bin/env python3
"""Cut a Hearth journal into model replies, each a trace for TraceApprovalFlow.

    python3 scripts/approval_trace.py JOURNAL OUT_DIR [--max-unseen K]

JOURNAL is JSON: a list of [kind, payload] pairs (crates/hearth-control/tests/
fixtures/approval_path_journal.json), or of thread_events rows ({"seq", "kind",
"payload", "actor_kind", ...}, put in seq order), or a list of threads each with
its "events" (a heartbox evidence file). Each thread is checked on its own. For each model reply that proposed tool
calls, OUT_DIR/reply-NN/ gets ApprovalTraceData.tla (the reply's lines) and
run.cfg (TLC's configuration). scripts/approval-conform.sh runs TLC on them.

The mapping from events to the model's journal records is
docs/formal/approval-flow-events.md. A journal the model does not cover is
refused (exit 2) rather than explained: an event this script does not know, a
denial that names both a rule and a person, an execution-blocked or budget
stop. A journal whose event names another tool or other arguments than the
call proposed fails (exit 1), as the replay in tests/approval_path.rs does.
Exit 0 when every reply was written.
"""
import argparse
import json
import sys
from pathlib import Path

# threads/mod.rs RECONCILIATION: the error of a turn that stops for a result
# that needs reconciling (the model's ReconcileEnds). test_approval_trace.py
# checks it against the source.
RECONCILIATION = (
    "Remote effects require reconciliation before continuing. "
    "Inspect the machine's state before starting another turn."
)
# threads/run.rs: the reason of a budget stop, which the model leaves out.
BUDGET_STOP = "the thread used its token budget"
# tools::MAX_REPLAYS.
MAX_REPLAYS = 2

KINDS = frozenset({"read", "write", "outside", "ask"})
RESULT_STATES = frozenset({"done", "failed", "cancelled", "uncertain"})
SIMPLE = {
    "tool.replayed": "replayed",
    "tool.approved": "approved",
    "tool.answered": "answered",
    "tool.cancelled": "cancelled",
    "tool.reattached": "reattached",
}


class Refused(Exception):
    """The journal is not one the model covers."""


class Contradicts(Exception):
    """The journal contradicts itself: an event is not for the call proposed."""


def record(k, c, st="", gated=False, rec=False, by=""):
    return {"k": k, "c": c, "st": st, "gated": gated, "rec": rec, "by": by}


def mark(k, st=""):
    return record(k, 0, st)


class Reply:
    def __init__(self, number, calls):
        self.number = number
        self.ids = [call["id"] for call in calls]
        self.proposed = {call["id"]: (call.get("name"), arguments(call.get("arguments"))) for call in calls}
        self.index = {call_id: i + 1 for i, call_id in enumerate(self.ids)}
        self.kinds = [
            {"ask"} if call.get("name") == "ask" else set(KINDS - {"ask"})
            for call in calls
        ]
        self.lines = []  # (record, mode)

    def narrow(self, c, allowed, why):
        kinds = self.kinds[c - 1] & allowed
        if not kinds:
            raise Refused(f"reply {self.number}: {self.ids[c - 1]} {why}, which no kind allows")
        self.kinds[c - 1] = kinds

    def add(self, line, mode=""):
        self.lines.append((line, mode))


def arguments(value):
    """A proposal's arguments: journaled as the model sent them, as text."""
    if isinstance(value, str):
        try:
            return json.loads(value)
        except ValueError:
            return value
    return value


def threads(document):
    """(label, events) per thread: a file of threads, or one journal."""
    if document and all(isinstance(t, dict) and "events" in t for t in document):
        return [(str((t.get("thread") or {}).get("id", i))[:8], t["events"]) for i, t in enumerate(document)]
    return [("", document)]


def events(journal):
    """(kind, payload, actor_kind or None), in journal order."""
    if journal and all(isinstance(e, dict) and "seq" in e for e in journal):
        seqs = [e["seq"] for e in journal]
        if len(set(seqs)) != len(seqs):
            raise Refused("the journal repeats a seq, so its order is unknown")
        journal = sorted(journal, key=lambda e: e["seq"])
    for entry in journal:
        if isinstance(entry, dict):
            yield entry["kind"], entry.get("payload") or {}, entry.get("actor_kind")
        else:
            kind, payload = entry
            yield kind, payload or {}, None


def tool_line(reply, kind, payload, actor=None):
    call_id = payload.get("call_id")
    if call_id not in reply.index:
        raise Refused(f"reply {reply.number}: {kind} for {call_id!r}, not a call of this reply")
    c = reply.index[call_id]
    tool, proposed = reply.proposed[call_id]
    if ("tool" in payload and payload["tool"] != tool) or (
        payload.get("arguments") is not None and payload["arguments"] != proposed
    ):
        raise Contradicts(f"reply {reply.number}: {kind} is not for the call {call_id} that was proposed")
    cls = payload.get("class")
    if cls == "inside":
        reply.narrow(c, {"read", "write"}, f"is classed inside in {kind}")
    elif cls == "outside":
        reply.narrow(c, {"outside", "ask"}, f"is classed outside in {kind}")
    if kind == "tool.pending":
        reply.add(record("pending", c), payload.get("mode") or "")
    elif kind == "tool.started":
        admitted_by = payload.get("admitted_by")
        if not admitted_by:
            raise Refused(f"reply {reply.number}: {call_id} started with no admitted_by")
        replay = payload.get("replay")
        if replay == "safe":
            reply.narrow(c, {"read"}, "replays safely")
        elif replay == "never":
            reply.narrow(c, {"write", "outside"}, "never replays")
        reply.add(record("started", c, gated=admitted_by == "person"))
    elif kind == "tool.result":
        if payload.get("denied") is True:
            st = "denied"
        else:
            st = payload.get("state")
            if st not in RESULT_STATES:
                raise Refused(f"reply {reply.number}: {call_id} has a result with state {st!r}")
        reply.add(record("result", c, st=st, rec=payload.get("reconciliation_required") is True))
    elif kind == "tool.denied":
        if "rule" in payload and "session" in payload:
            raise Refused(f"reply {reply.number}: {call_id} denied by a rule and a person at once")
        by = "rule" if "rule" in payload else "person"
        # A rule's refusal is written by the system, a person's denial by them.
        if actor is not None and actor != {"rule": "system", "person": "user"}[by]:
            raise Contradicts(f"reply {reply.number}: {call_id} denied by {by}, written by {actor}")
        reply.add(record("denied", c, by=by))
    elif kind in SIMPLE:
        reply.add(record(SIMPLE[kind], c))
    else:
        raise Refused(f"reply {reply.number}: {kind} is not an event the model knows")


def turn_line(kind, payload):
    """The turn event's line, or None for events the model ignores."""
    if kind in ("turn.cancel_requested", "turn.resumed", "turn.cancelled", "turn.completed"):
        return mark(kind)
    if kind == "turn.failed":
        return mark(kind, "reconcile" if payload.get("error") == RECONCILIATION else "error")
    if kind == "turn.stopped":
        if "requires_workspace_migration" in payload or "requires_verify_review" in payload:
            raise Refused("an execution-blocked thread is outside the model")
        if payload.get("reason") == BUDGET_STOP:
            raise Refused("a budget stop is outside the model")
        return mark(kind, "access")
    if kind == "thread.mode":
        return mark(kind, payload.get("mode", ""))
    return None


def replies(journal):
    """The journal's model replies that proposed calls, with their lines."""
    pairs = list(events(journal))
    turn_events = any(kind.startswith("turn.") for kind, _, _ in pairs)
    found = []
    reply = None
    for kind, payload, actor in pairs:
        if kind == "assistant.message":
            calls = payload.get("tool_calls") or []
            reply = Reply(len(found) + 1, calls) if calls else None
            if reply:
                found.append(reply)
        elif kind.startswith("tool."):
            if reply is None:
                raise Refused(f"{kind} for {payload.get('call_id')!r} outside any reply")
            tool_line(reply, kind, payload, actor)
        elif turn_events:
            line = turn_line(kind, payload)
            if line is not None and reply is not None:
                reply.add(line)
    return found, turn_events


def tla(value):
    if isinstance(value, bool):
        return "TRUE" if value else "FALSE"
    if isinstance(value, int):
        return str(value)
    if isinstance(value, str):
        return json.dumps(value)
    if isinstance(value, (set, frozenset)):
        return "{" + ", ".join(tla(v) for v in sorted(value)) + "}"
    if isinstance(value, dict):
        return "[" + ", ".join(f"{k} |-> {tla(v)}" for k, v in value.items()) + "]"
    return "<< " + ", ".join(tla(v) for v in value) + " >>"


def data_module(reply, turn_events, source):
    calls = ", ".join(reply.ids)
    trace = ",\n    ".join(tla(line) for line, _ in reply.lines)
    return (
        "--------------------------- MODULE ApprovalTraceData ---------------------------\n"
        f"\\* Generated by scripts/approval_trace.py from {source}, reply {reply.number}: {calls}.\n"
        f"Trace == <<\n    {trace}\n    >>\n"
        f"Modes == {tla([mode for _, mode in reply.lines])}\n"
        f"KindOK == {tla(reply.kinds)}\n"
        f"TurnEventsKnown == {tla(turn_events)}\n"
        "=============================================================================\n"
    )


def config(reply, turn_events, max_unseen):
    kinds = [line["k"] for line, _ in reply.lines]
    decisions = sum(
        1
        for line, _ in reply.lines
        if line["k"] in ("approved", "answered") or (line["k"] == "denied" and line["by"] == "person")
    )
    gens = 1 + decisions + kinds.count("turn.resumed") + (0 if turn_events else 1)
    admin = len(reply.ids) + kinds.count("thread.mode")
    return (
        "SPECIFICATION TraceSpec\n"
        "CONSTANTS\n"
        f"    N = {len(reply.ids)}\n"
        f"    MaxGens = {gens}\n"
        f"    MaxReplays = {MAX_REPLAYS}\n"
        f"    MaxAdmin = {admin}\n"
        f"    MaxUnseen = {max_unseen}\n"
        "INVARIANTS\n"
        "    TraceNotDone\n"
        "    Furthest\n"
    )


def write(journal_path, out_dir, max_unseen):
    written = []
    for label, journal in threads(json.loads(Path(journal_path).read_text())):
        written += write_thread(journal_path, label, journal, out_dir, max_unseen)
    return written


def write_thread(journal_path, label, journal, out_dir, max_unseen):
    try:
        found, turn_events = replies(journal)
    except (Refused, Contradicts) as why:
        raise type(why)(f"thread {label}: {why}" if label else str(why)) from None
    written = []
    prefix = f"{label}-" if label else ""
    for reply in found:
        if not reply.lines:
            print(f"{prefix}reply {reply.number}: no events for {', '.join(reply.ids)}; skipped", file=sys.stderr)
            continue
        target = Path(out_dir) / f"{prefix}reply-{reply.number:02d}"
        target.mkdir(parents=True, exist_ok=True)
        (target / "ApprovalTraceData.tla").write_text(
            data_module(reply, turn_events, Path(journal_path).name)
        )
        (target / "run.cfg").write_text(config(reply, turn_events, max_unseen))
        written.append(target)
    return written


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("journal")
    parser.add_argument("out_dir")
    parser.add_argument("--max-unseen", type=int, default=1)
    args = parser.parse_args(argv)
    try:
        written = write(args.journal, args.out_dir, args.max_unseen)
    except Refused as why:
        print(f"approval_trace: refused: {why}", file=sys.stderr)
        return 2
    except Contradicts as why:
        print(f"approval_trace: fails: {why}", file=sys.stderr)
        return 1
    for target in written:
        print(target)
    return 0


if __name__ == "__main__":
    sys.exit(main())
