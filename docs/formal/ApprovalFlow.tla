--------------------------- MODULE ApprovalFlow ---------------------------
(***************************************************************************)
(* The life of one turn's tool calls: admission, a person's decision,      *)
(* running, the journal, and what a restart does to all of them.           *)
(*                                                                         *)
(* This models the code named beside each action; it is not generated from *)
(* it. TLC passing proves these properties of this model. It says nothing   *)
(* about the Rust unless the actions match it, which is a reviewer's job   *)
(* for now. docs/formal/README.md lists what is left out.                  *)
(***************************************************************************)
EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    N,            \* tool calls in the model's reply, handled in order
    MaxGens,      \* run generations (first run, recoveries, decisions)
    MaxReplays,   \* tools::MAX_REPLAYS is 2
    MaxAdmin      \* changes an admin or person makes to rules and mode

Calls == 1..N
Gens  == 1..MaxGens

Kinds == {"read", "write", "outside", "ask"}
\* read:    an inside tool that changes nothing (Replay::Safe)
\* write:   an inside tool that changes something (Replay::Never)
\* outside: leaves the machine (Class::Outside, Replay::Never)
\* ask:     a question for the person (Class::Outside, answered, not approved)

CallStates == {"proposed", "pending_approval", "approved", "denied", "running",
               "done", "failed", "uncertain", "cancelled"}
Unsettled  == {"proposed", "pending_approval", "approved", "running"}

\* The trigger thread_tool_calls_forward as migration 0074 leaves it.
Forward ==
    {"proposed"} \X {"pending_approval", "running", "denied", "failed", "cancelled"}
    \cup {"pending_approval"} \X {"approved", "denied", "cancelled"}
    \cup {"approved"} \X {"running", "denied", "cancelled"}
    \cup {"running"} \X {"done", "failed", "uncertain", "cancelled", "denied"}

VARIABLES
    kind,       \* each call's tool kind; chosen at Init, then fixed
    state,      \* thread_tool_calls.state
    thread,     \* threads.state, with every other ending folded into "idle"
    owner,      \* threads.lease_owner; 0 is NULL
    live,       \* lease_expires_at is still in the future
    gen,        \* the newest generation handed out
    alive,      \* generations whose process is still executing, stale or not
    busy,       \* the call a generation is running; 0 is none
    did,        \* whether that generation's call has reached the machine
    mode,       \* threads.mode
    rule,       \* the team's rule for a call, after deny > ask > allow
    access,     \* the starter can still use the machine
    cancelReq,  \* a turn.cancel_requested event is in this run
    effects,    \* how many times each call reached the machine (the world)
    replays,    \* tool.replayed events per call
    admin,      \* admin changes spent
    journal     \* thread_events, restricted to tool-call events

vars == << kind, state, thread, owner, live, gen, alive, busy, did, mode, rule,
           access, cancelReq, effects, replays, admin, journal >>

----------------------------------------------------------------------------
(* Journal events *)

Ev(k, c)           == [k |-> k, c |-> c, st |-> "", gated |-> FALSE, rec |-> FALSE, by |-> ""]
Started(c, gated)  == [Ev("started", c) EXCEPT !.gated = gated]
Result(c, st, rec) == [Ev("result", c) EXCEPT !.st = st, !.rec = rec]
DeniedBy(c, by)    == [Ev("denied", c) EXCEPT !.by = by]

IsOutside(c) == kind[c] \in {"outside", "ask"}
Changes(c)   == kind[c] \in {"write", "outside"}

\* tools::needs_approval. TASK_GRAPH tools are "read" here for this purpose.
NeedsApproval(c) == IsOutside(c) \/ (mode = "ask" /\ Changes(c))

\* tools::decide, in its order.
Admission(c) ==
    IF rule[c] = "deny" THEN "refuse"
    ELSE IF rule[c] = "ask" THEN "wait"
    ELSE IF IsOutside(c) THEN "wait"
    ELSE IF rule[c] = "allow" THEN "run"
    ELSE IF NeedsApproval(c) THEN "wait"
    ELSE "run"

\* The EXISTS in resolve_calls (calls.rs:63): a result that needs reconciling.
Reconcile == \E i \in DOMAIN journal : journal[i].rec

Open(c) == state[c] \in Unsettled

\* The first unsettled call: resolve_calls orders by reply_seq, position.
First ==
    IF \E c \in Calls : Open(c)
    THEN CHOOSE c \in Calls : Open(c) /\ \A d \in Calls : Open(d) => c <= d
    ELSE 0

----------------------------------------------------------------------------
Init ==
    /\ kind \in [Calls -> Kinds]
    /\ state = [c \in Calls |-> "proposed"]
    /\ thread = "running"
    /\ owner = 1
    /\ live = TRUE
    /\ gen = 1
    /\ alive = {1}
    /\ busy = [g \in Gens |-> 0]
    /\ did = [g \in Gens |-> FALSE]
    /\ mode \in {"auto", "ask"}
    /\ rule = [c \in Calls |-> "none"]
    /\ access = TRUE
    /\ cancelReq = FALSE
    /\ effects = [c \in Calls |-> 0]
    /\ replays = [c \in Calls |-> 0]
    /\ admin = 0
    /\ journal = << >>

\* `lock` then `telemetry::require_lease` (journal.rs:45, telemetry.rs:34).
Owner(g) == g = owner /\ live /\ g \in alive /\ thread = "running"

Free(g) == busy[g] = 0

\* Between calls, a live owner with nothing stopping it (run.rs:143, calls.rs:60,63,88).
Ready(g) == Owner(g) /\ Free(g) /\ ~cancelReq /\ access /\ ~Reconcile

Claim ==
    /\ gen < MaxGens
    /\ gen' = gen + 1
    /\ owner' = gen + 1
    /\ live' = TRUE
    /\ thread' = "running"
    /\ alive' = alive \cup {gen + 1}

\* Threads::finish (run.rs). `proposed`, `pending_approval` and `approved` rows are
\* cancelled, each with a `tool.cancelled` event. A row still `running` becomes
\* `uncertain` with its result, since no later turn would read it. The cancels are
\* journaled first, then the results, each in call order.
Finish(ending) ==
    /\ state' = [c \in Calls |->
                    IF state[c] \in {"proposed", "pending_approval", "approved"} THEN "cancelled"
                    ELSE IF state[c] = "running" THEN "uncertain"
                    ELSE state[c]]
    /\ journal' = journal
                  \o SelectSeq([c \in 1..N |-> Ev("cancelled", c)],
                               LAMBDA e : state[e.c] \in {"proposed", "pending_approval", "approved"})
                  \o SelectSeq([c \in 1..N |-> Result(c, "uncertain", TRUE)],
                               LAMBDA e : state[e.c] = "running")
    /\ thread' = ending
    /\ owner' = 0
    /\ live' = FALSE

----------------------------------------------------------------------------
(* A generation ending its run before it looks at any row. *)

\* run.rs:143, calls.rs:88: a durable cancel request is seen first.
CancelEnds(g) ==
    /\ Owner(g) /\ Free(g) /\ cancelReq
    /\ Finish("idle")
    /\ alive' = alive \ {g}
    /\ UNCHANGED << kind, gen, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* calls.rs:60: the starter lost access.
AccessEnds(g) ==
    /\ Owner(g) /\ Free(g) /\ ~cancelReq /\ ~access
    /\ Finish("paused_access")
    /\ alive' = alive \ {g}
    /\ UNCHANGED << kind, gen, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* calls.rs:67: this run has a result that needs reconciling.
ReconcileEnds(g) ==
    /\ Owner(g) /\ Free(g) /\ ~cancelReq /\ access /\ Reconcile
    /\ Finish("idle")
    /\ alive' = alive \ {g}
    /\ UNCHANGED << kind, gen, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* run_turn (mod.rs:2613): any Err out of drive becomes Ending::Failed. Here, an
\* error from the database while the lease still holds, with or without a call
\* in hand. call_result failing after the call ran is the usual way.
RunErrors(g) ==
    /\ Owner(g)
    /\ Finish("idle")
    /\ alive' = alive \ {g}
    /\ busy' = [busy EXCEPT ![g] = 0]
    /\ did' = [did EXCEPT ![g] = FALSE]
    /\ UNCHANGED << kind, gen, mode, rule, access, cancelReq, effects, replays, admin >>

\* complete (run.rs:614): every call settled. Later model replies are left out.
Completes(g) ==
    /\ Ready(g) /\ First = 0
    /\ thread' = "idle"
    /\ owner' = 0
    /\ live' = FALSE
    /\ alive' = alive \ {g}
    /\ UNCHANGED << kind, state, gen, busy, did, mode, rule, access, cancelReq, effects, replays, admin, journal >>

----------------------------------------------------------------------------
(* Threads::execute (calls.rs:343), for a `proposed` or `approved` row. *)

\* calls.rs:388: a deny refuses a call, approved or not.
Refused(g) ==
    LET c == First IN
    /\ Ready(g) /\ c # 0
    /\ state[c] \in {"proposed", "approved"}
    /\ Admission(c) = "refuse"
    /\ state' = [state EXCEPT ![c] = "denied"]
    /\ journal' = journal \o << DeniedBy(c, "rule"), Result(c, "denied", FALSE) >>
    /\ UNCHANGED << kind, thread, owner, live, gen, alive, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* calls.rs:398: it waits, and the run lets go of the thread (mod.rs:2442).
Waits(g) ==
    LET c == First IN
    /\ Ready(g) /\ c # 0
    /\ state[c] = "proposed"
    /\ Admission(c) = "wait"
    /\ state' = [state EXCEPT ![c] = "pending_approval"]
    /\ thread' = "waiting_approval"
    /\ alive' = alive \ {g}
    /\ journal' = Append(journal, Ev("pending", c))
    /\ UNCHANGED << kind, owner, live, gen, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* calls.rs:462: `running` and `tool.started` commit together, before the call runs.
Starts(g) ==
    LET c == First IN
    /\ Ready(g) /\ c # 0
    /\ Admission(c) # "refuse"
    /\ state[c] = "approved" \/ (state[c] = "proposed" /\ Admission(c) = "run")
    /\ state' = [state EXCEPT ![c] = "running"]
    /\ journal' = Append(journal, Started(c, Admission(c) = "wait"))
    /\ busy' = [busy EXCEPT ![g] = c]
    /\ UNCHANGED << kind, thread, owner, live, gen, alive, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* calls.rs:191: found `pending_approval` while running; pause again.
PausesAgain(g) ==
    LET c == First IN
    /\ Ready(g) /\ c # 0
    /\ state[c] = "pending_approval"
    /\ thread' = "waiting_approval"
    /\ alive' = alive \ {g}
    /\ UNCHANGED << kind, state, owner, live, gen, busy, did, mode, rule, access, cancelReq, effects, replays, admin, journal >>

----------------------------------------------------------------------------
(* The call itself, and its result. *)

\* run_admitted (calls.rs:648), after the commit. No lease is checked here: expiry
\* "does not prove the original process ... stopped" (recovery.rs:6), so a stale
\* generation can still reach the machine.
ReachesMachine(g) ==
    /\ g \in alive
    /\ busy[g] # 0
    /\ ~did[g]
    /\ effects' = [effects EXCEPT ![busy[g]] = @ + 1]
    /\ did' = [did EXCEPT ![g] = TRUE]
    /\ UNCHANGED << kind, state, thread, owner, live, gen, alive, busy, mode, rule, access, cancelReq, replays, admin, journal >>

\* finish_call (calls.rs:765) through call_result, which takes the fenced lock.
RecordsResult(g) ==
    LET c == busy[g] IN
    /\ Owner(g) /\ c # 0
    /\ \E st \in {"done", "failed", "failed_rec", "cancelled"} :
        /\ st = "done" => did[g]
        /\ st = "failed_rec" => did[g]          \* require_activity failed (calls.rs:717)
        /\ st = "cancelled" => cancelReq        \* the cancel signal reached it
        /\ state' = [state EXCEPT ![c] = IF st = "failed_rec" THEN "failed" ELSE st]
        /\ journal' = Append(journal,
               Result(c, IF st = "failed_rec" THEN "failed" ELSE st, st = "failed_rec"))
    /\ busy' = [busy EXCEPT ![g] = 0]
    /\ did' = [did EXCEPT ![g] = FALSE]
    /\ UNCHANGED << kind, thread, owner, live, gen, alive, mode, rule, access, cancelReq, effects, replays, admin >>

----------------------------------------------------------------------------
(* A later generation finding a `running` row: resolve_calls (calls.rs:102). *)

\* run_again (calls.rs:505): only a read, under the limit, and not under a deny.
RunsAgain(g) ==
    LET c == First IN
    /\ Ready(g) /\ c # 0
    /\ state[c] = "running"
    /\ kind[c] = "read"
    /\ replays[c] < MaxReplays
    /\ rule[c] # "deny"
    /\ replays' = [replays EXCEPT ![c] = @ + 1]
    /\ journal' = journal \o << Ev("replayed", c), Started(c, FALSE) >>
    /\ busy' = [busy EXCEPT ![g] = c]
    /\ UNCHANGED << kind, state, thread, owner, live, gen, alive, did, mode, rule, access, cancelReq, effects, admin >>

\* calls.rs:547: a deny that arrived meanwhile stops the replay (migration 0074).
ReplayRefused(g) ==
    LET c == First IN
    /\ Ready(g) /\ c # 0
    /\ state[c] = "running"
    /\ kind[c] = "read"
    /\ replays[c] < MaxReplays
    /\ rule[c] = "deny"
    /\ state' = [state EXCEPT ![c] = "denied"]
    /\ journal' = journal \o << DeniedBy(c, "rule"), Result(c, "denied", FALSE) >>
    /\ UNCHANGED << kind, thread, owner, live, gen, alive, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* calls.rs:129: cut short too often. It fails and the turn goes on.
GivesUp(g) ==
    LET c == First IN
    /\ Ready(g) /\ c # 0
    /\ state[c] = "running"
    /\ kind[c] = "read"
    /\ replays[c] >= MaxReplays
    /\ state' = [state EXCEPT ![c] = "failed"]
    /\ journal' = Append(journal, Result(c, "failed", FALSE))
    /\ UNCHANGED << kind, thread, owner, live, gen, alive, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* calls.rs:106 and reattach (calls.rs:815): a detached bash is collected from the
\* machine, journaled as `tool.reattached` before its result. It may report done
\* only if it reached the machine.
Reattached(g) ==
    LET c == First IN
    /\ Ready(g) /\ c # 0
    /\ state[c] = "running"
    /\ kind[c] = "write"
    /\ \E st \in {"done", "failed"} :
        /\ st = "done" => effects[c] > 0
        /\ state' = [state EXCEPT ![c] = st]
        /\ journal' = journal \o << Ev("reattached", c), Result(c, st, FALSE) >>
    /\ UNCHANGED << kind, thread, owner, live, gen, alive, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* calls.rs:152-189: anything that may have had effects is never run again. A
\* detached write whose result was lost is journaled `tool.reattached` first.
MarkedUncertain(g) ==
    LET c == First IN
    /\ Ready(g) /\ c # 0
    /\ state[c] = "running"
    /\ kind[c] \in {"write", "outside"}
    /\ state' = [state EXCEPT ![c] = "uncertain"]
    /\ \E lost \in IF kind[c] = "write" THEN {<< >>, << Ev("reattached", c) >>} ELSE {<< >>} :
        journal' = journal \o lost \o << Result(c, "uncertain", TRUE) >>
    /\ UNCHANGED << kind, thread, owner, live, gen, alive, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* reattach (calls.rs), on lost access: waking the machine to collect a detached
\* call finds the starter can no longer use it, after resolve_calls checked. The
\* call fails with no `tool.reattached`; AccessEnds then ends the run.
ReattachLosesAccess(g) ==
    LET c == First IN
    /\ Owner(g) /\ Free(g) /\ ~cancelReq /\ ~access /\ ~Reconcile /\ c # 0
    /\ state[c] = "running"
    /\ kind[c] = "write"
    /\ state' = [state EXCEPT ![c] = "failed"]
    /\ journal' = Append(journal, Result(c, "failed", FALSE))
    /\ UNCHANGED << kind, thread, owner, live, gen, alive, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

----------------------------------------------------------------------------
(* Failure and recovery. *)

\* The process dies, or is fenced and gives up (call_result's Err, then finish's
\* `lock` refuses too: run.rs:1015). Either way it writes nothing more.
WorkerStops(g) ==
    /\ g \in alive
    /\ alive' = alive \ {g}
    /\ busy' = [busy EXCEPT ![g] = 0]
    /\ did' = [did EXCEPT ![g] = FALSE]
    /\ UNCHANGED << kind, state, thread, owner, live, gen, mode, rule, access, cancelReq, effects, replays, admin, journal >>

\* Renewal stopped or stalled (mod.rs:2650), or release_leases at shutdown.
LeaseExpires ==
    /\ thread = "running"
    /\ live
    /\ live' = FALSE
    /\ UNCHANGED << kind, state, thread, owner, gen, alive, busy, did, mode, rule, access, cancelReq, effects, replays, admin, journal >>

\* Threads::recover (recovery.rs:12).
Recovers ==
    /\ thread = "running"
    /\ ~live
    /\ Claim
    /\ UNCHANGED << kind, state, busy, did, mode, rule, access, cancelReq, effects, replays, admin, journal >>

----------------------------------------------------------------------------
(* People. *)

\* Threads::decide (mod.rs:1751): the first decision wins, and a new run starts.
Approves(c) ==
    /\ thread = "waiting_approval"
    /\ state[c] = "pending_approval"
    /\ kind[c] # "ask"                          \* mod.rs:1792
    /\ state' = [state EXCEPT ![c] = "approved"]
    /\ journal' = Append(journal, Ev("approved", c))
    /\ Claim
    /\ UNCHANGED << kind, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

Denies(c) ==
    /\ thread = "waiting_approval"
    /\ state[c] = "pending_approval"
    /\ state' = [state EXCEPT ![c] = "denied"]
    /\ journal' = journal \o << DeniedBy(c, "person"), Result(c, "denied", FALSE) >>
    /\ Claim
    /\ UNCHANGED << kind, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* Threads::answer (questions.rs:219): a question's answer is its decision and its
\* result at once, unless a deny arrived while it waited.
Answers(c) ==
    /\ thread = "waiting_approval"
    /\ state[c] = "pending_approval"
    /\ kind[c] = "ask"
    /\ IF rule[c] = "deny"
       THEN /\ state' = [state EXCEPT ![c] = "denied"]
            /\ journal' = journal \o << DeniedBy(c, "rule"), Result(c, "denied", FALSE) >>
       ELSE /\ state' = [state EXCEPT ![c] = "done"]
            /\ journal' = journal \o << Ev("answered", c), Result(c, "done", FALSE) >>
    /\ Claim
    /\ UNCHANGED << kind, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* Threads::cancel (mod.rs:1553): durable first. An approval can still win the second lock.
RequestsCancel ==
    /\ thread \in {"running", "waiting_approval"}
    /\ ~cancelReq
    /\ cancelReq' = TRUE
    /\ UNCHANGED << kind, state, thread, owner, live, gen, alive, busy, did, mode, rule, access, effects, replays, admin, journal >>

\* end_waiting (run.rs:1132).
EndsWaiting ==
    /\ thread = "waiting_approval"
    /\ cancelReq
    /\ Finish("idle")
    /\ UNCHANGED << kind, gen, alive, busy, did, mode, rule, access, cancelReq, effects, replays, admin >>

\* approval_rules.rs: rules are read at every call. Only a bounded number of changes.
SetsRule(c, r) ==
    /\ admin < MaxAdmin
    /\ rule[c] # r
    /\ rule' = [rule EXCEPT ![c] = r]
    /\ admin' = admin + 1
    /\ UNCHANGED << kind, state, thread, owner, live, gen, alive, busy, did, mode, access, cancelReq, effects, replays, journal >>

SetsMode(m) ==
    /\ admin < MaxAdmin
    /\ mode # m
    /\ mode' = m
    /\ admin' = admin + 1
    /\ UNCHANGED << kind, state, thread, owner, live, gen, alive, busy, did, rule, access, cancelReq, effects, replays, journal >>

\* starter_access (calls.rs:9) starts to refuse. Regaining it is left out.
LosesAccess ==
    /\ access
    /\ access' = FALSE
    /\ UNCHANGED << kind, state, thread, owner, live, gen, alive, busy, did, mode, rule, cancelReq, effects, replays, admin, journal >>

----------------------------------------------------------------------------
Next ==
    \/ \E g \in Gens :
        \/ CancelEnds(g) \/ AccessEnds(g) \/ ReconcileEnds(g) \/ RunErrors(g) \/ Completes(g)
        \/ Refused(g) \/ Waits(g) \/ Starts(g) \/ PausesAgain(g)
        \/ ReachesMachine(g) \/ RecordsResult(g)
        \/ RunsAgain(g) \/ ReplayRefused(g) \/ GivesUp(g) \/ Reattached(g) \/ MarkedUncertain(g)
        \/ ReattachLosesAccess(g) \/ WorkerStops(g)
    \/ LeaseExpires \/ Recovers
    \/ \E c \in Calls : Approves(c) \/ Denies(c) \/ Answers(c)
    \/ RequestsCancel \/ EndsWaiting \/ LosesAccess
    \/ \E c \in Calls, r \in {"none", "deny", "ask", "allow"} : SetsRule(c, r)
    \/ \E m \in {"auto", "ask"} : SetsMode(m)

Spec == Init /\ [][Next]_vars

----------------------------------------------------------------------------
(* Properties. Written by hand, and the part to review first.              *)

TypeOK ==
    /\ kind \in [Calls -> Kinds]
    /\ state \in [Calls -> CallStates]
    /\ thread \in {"running", "waiting_approval", "idle", "paused_access"}
    /\ owner \in 0..MaxGens
    /\ live \in BOOLEAN
    /\ gen \in 1..MaxGens
    /\ alive \subseteq Gens
    /\ busy \in [Gens -> 0..N]
    /\ did \in [Gens -> BOOLEAN]
    /\ mode \in {"auto", "ask"}
    /\ rule \in [Calls -> {"none", "deny", "ask", "allow"}]
    /\ access \in BOOLEAN
    /\ cancelReq \in BOOLEAN
    /\ effects \in [Calls -> Nat]
    /\ replays \in [Calls -> 0..MaxReplays]
    /\ admin \in 0..MaxAdmin

\* A person's approval or answer for call c stands in the journal before position i.
DecidedBefore(c, i) ==
    \E j \in DOMAIN journal :
        /\ j < i
        /\ journal[j].c = c
        /\ journal[j].k \in {"approved", "answered"}

\* Whether any run of c was admitted while its admission said "wait".
EverGated(c) ==
    \E i \in DOMAIN journal :
        journal[i].k = "started" /\ journal[i].c = c /\ journal[i].gated

\* THE ONE THAT MATTERS: no action is journaled as done before its approval.
NoDoneBeforeApproval ==
    \A i \in DOMAIN journal :
        LET e == journal[i] IN
        (e.k = "result" /\ e.st = "done" /\ (IsOutside(e.c) \/ EverGated(e.c)))
            => DecidedBefore(e.c, i)

\* A run admitted under "wait" has its decision before it starts, not just before it ends.
NoGatedStartWithoutDecision ==
    \A i \in DOMAIN journal :
        (journal[i].k = "started" /\ journal[i].gated) => DecidedBefore(journal[i].c, i)

\* A call that leaves the machine needs a person, whatever the rules and the mode say.
OutsideNeverStartsUndecided ==
    \A i \in DOMAIN journal :
        (journal[i].k = "started" /\ IsOutside(journal[i].c)) => DecidedBefore(journal[i].c, i)

\* "The first decision wins": a person decides a call at most once.
DecisionIsFinal ==
    \A c \in Calls :
        Cardinality({ i \in DOMAIN journal :
                        /\ journal[i].c = c
                        /\ \/ journal[i].k \in {"approved", "answered"}
                           \/ (journal[i].k = "denied" /\ journal[i].by = "person") }) <= 1

\* Only a read can be denied after running (a refused replay, migration 0074).
DeniedDidNotRun ==
    \A c \in Calls :
        (state[c] = "denied" /\ kind[c] # "read") => effects[c] = 0

\* Anything that may change something reaches the machine at most once.
AtMostOnce ==
    \A c \in Calls :
        IF kind[c] = "read" THEN effects[c] <= 1 + MaxReplays ELSE effects[c] <= 1

\* The journal says a call started before the call reaches the machine.
JournaledBeforeEffect ==
    \A c \in Calls :
        effects[c] <= Cardinality({ i \in DOMAIN journal :
                                      journal[i].k = "started" /\ journal[i].c = c })

\* Once a result needs reconciling, this turn starts nothing else.
NoStartAfterReconcile ==
    \A i, j \in DOMAIN journal :
        (i < j /\ journal[i].rec) => journal[j].k # "started"

\* A call has one result, even with a stale generation still running.
OneResult ==
    \A c \in Calls :
        Cardinality({ i \in DOMAIN journal :
                        journal[i].k = "result" /\ journal[i].c = c }) <= 1

\* A settled row matches its result. `cancelled` rows from Finish carry no result,
\* by design, so they are not covered here; CancelledRowIsJournaled covers them.
SettledRowHasItsResult ==
    \A c \in Calls :
        state[c] \in {"done", "failed", "uncertain", "denied"} =>
            \E i \in DOMAIN journal :
                /\ journal[i].k = "result"
                /\ journal[i].c = c
                /\ journal[i].st = state[c]

\* A cancelled row says so in the journal: a `tool.cancelled` from Finish, or a
\* result for a call the cancel signal reached while it ran.
CancelledRowIsJournaled ==
    \A c \in Calls :
        state[c] = "cancelled" =>
            \E i \in DOMAIN journal :
                /\ journal[i].c = c
                /\ \/ journal[i].k = "cancelled"
                   \/ journal[i].k = "result" /\ journal[i].st = "cancelled"

\* Action properties: what a single step may do.

\* Each step is one the database trigger allows. An answer takes its three steps in
\* one transaction (questions.rs:239), which the model takes as one.
ForwardOnly ==
    [][\A c \in Calls :
        \/ state'[c] = state[c]
        \/ << state[c], state'[c] >> \in Forward
        \/ (state[c] = "pending_approval" /\ state'[c] = "done" /\ kind[c] = "ask")
      ]_vars

\* Nothing starts under a deny or a cancel, the two checks execute makes under the lock.
StartRespectsGuards ==
    [][Len(journal') > Len(journal) =>
        \A i \in (Len(journal) + 1)..Len(journal') :
            journal'[i].k = "started" =>
                /\ rule[journal'[i].c] # "deny"
                /\ ~cancelReq
      ]_vars

\* When a turn is over, no call is still `running`, with no result and no one to read it.
NoRunningCallAfterTurnEnds ==
    thread \in {"idle", "paused_access"} => \A c \in Calls : state[c] # "running"

============================================================================
