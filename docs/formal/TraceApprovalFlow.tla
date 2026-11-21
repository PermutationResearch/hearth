------------------------- MODULE TraceApprovalFlow -------------------------
(***************************************************************************)
(* Is a journal Hearth recorded a behaviour of ApprovalFlow?               *)
(*                                                                         *)
(* One model reply's calls at a time: scripts/approval_trace.py cuts a     *)
(* journal into replies and writes each as ApprovalTraceData. Every step   *)
(* of the model either leaves lines, which must be the next lines of the   *)
(* trace, or leaves none and counts as unseen. At most MaxUnseen unseen    *)
(* steps may fall between two lines, so unseen steps cannot explain away a *)
(* missing line (docs/formal/approval-flow-events.md says which actions    *)
(* leave none).                                                            *)
(*                                                                         *)
(* TLC answers by violating TraceNotDone: a behaviour that consumed every  *)
(* line is the witness that the trace is one the model allows. No          *)
(* violation means no behaviour matches. scripts/approval-conform.sh reads *)
(* the answer and the furthest line matched.                               *)
(***************************************************************************)
EXTENDS ApprovalFlow, ApprovalTraceData, TLC

CONSTANT MaxUnseen   \* steps that leave no line, allowed between two lines

\* ApprovalTraceData defines:
\*   Trace            the reply's lines, each a journal record as ApprovalFlow
\*                    writes one, or a turn event (Mark below)
\*   Modes            per line, the thread mode the line says held, or ""
\*   KindOK           per call, the kinds its events leave possible
\*   TurnEventsKnown  whether the export kept turn events; if not, the steps
\*                    that leave only a turn event are unseen

VARIABLES
    l,       \* the next line to match
    unseen   \* unseen steps since the last line

traceVars == << vars, l, unseen >>

Mark(k, st) == [k |-> k, c |-> 0, st |-> st, gated |-> FALSE, rec |-> FALSE, by |-> ""]

\* The journal records this step added, in order.
Added == SubSeq(journal', Len(journal) + 1, Len(journal'))

\* The step's lines are its records, then its turn event: the order the code
\* writes them in (Threads::finish journals a turn's end last).
Consume(marks) ==
    LET lines == Added \o (IF TurnEventsKnown THEN marks ELSE << >>)
        n     == Len(lines)
    IN  IF n = 0
        THEN /\ unseen < MaxUnseen
             /\ unseen' = unseen + 1
             /\ l' = l
        ELSE /\ l + n - 1 <= Len(Trace)
             /\ SubSeq(Trace, l, l + n - 1) = lines
             /\ \A j \in l..(l + n - 1) : Modes[j] # "" => Modes[j] = mode
             /\ l' = l + n
             /\ unseen' = 0

TraceInit ==
    /\ Init
    /\ \A c \in Calls : kind[c] \in KindOK[c]
    /\ l = 1
    /\ unseen = 0

None == << >>

TraceNext ==
    \/ \E g \in Gens :
        \/ CancelEnds(g)          /\ Consume(<< Mark("turn.cancelled", "") >>)
        \/ AccessEnds(g)          /\ Consume(<< Mark("turn.stopped", "access") >>)
        \/ ReconcileEnds(g)       /\ Consume(<< Mark("turn.failed", "reconcile") >>)
        \/ RunErrors(g)           /\ Consume(<< Mark("turn.failed", "error") >>)
        \/ Completes(g)           /\ Consume(<< Mark("turn.completed", "") >>)
        \/ Refused(g)             /\ Consume(None)
        \/ Waits(g)               /\ Consume(None)
        \/ Starts(g)              /\ Consume(None)
        \/ PausesAgain(g)         /\ Consume(None)
        \/ ReachesMachine(g)      /\ Consume(None)
        \/ RecordsResult(g)       /\ Consume(None)
        \/ RunsAgain(g)           /\ Consume(None)
        \/ ReplayRefused(g)       /\ Consume(None)
        \/ GivesUp(g)             /\ Consume(None)
        \/ Reattached(g)          /\ Consume(None)
        \/ MarkedUncertain(g)     /\ Consume(None)
        \/ ReattachLosesAccess(g) /\ Consume(None)
        \/ WorkerStops(g)         /\ Consume(None)
    \/ LeaseExpires               /\ Consume(None)
    \/ Recovers                   /\ Consume(<< Mark("turn.resumed", "") >>)
    \/ \E c \in Calls :
        \/ Approves(c)            /\ Consume(None)
        \/ Denies(c)              /\ Consume(None)
        \/ Answers(c)             /\ Consume(None)
    \/ RequestsCancel             /\ Consume(<< Mark("turn.cancel_requested", "") >>)
    \/ EndsWaiting                /\ Consume(<< Mark("turn.cancelled", "") >>)
    \/ LosesAccess                /\ Consume(None)
    \/ \E c \in Calls, r \in {"none", "deny", "ask", "allow"} :
        SetsRule(c, r)            /\ Consume(None)
    \/ \E m \in {"auto", "ask"} :
        SetsMode(m)               /\ Consume(<< Mark("thread.mode", m) >>)

TraceSpec == TraceInit /\ [][TraceNext]_traceVars

\* Violated exactly when a behaviour has matched every line: the trace is accepted.
TraceNotDone == l <= Len(Trace)

\* Always true. Prints how far each matching behaviour got, for the report of a
\* trace that is not accepted.
Furthest == unseen # 0 \/ l = 1 \/ PrintT(<< "matched", l - 1 >>)

=============================================================================
