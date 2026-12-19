-------------------------- MODULE WorkflowGate --------------------------
EXTENDS Naturals
\* One native verification task, one dependency and two attempts. Authorization
\* is for one stamp. Disconnects may occur between any pair of durable steps.
\* A local computation may finish while disconnected. A fresh session does
\* not regain a revoked stamp. The lab additionally tests arbitrary inputs.
CONSTANT Fault
VARIABLES grant, connected, attempt, stage, starts, tests, model, result,
          stored, observed, downstream, unauthorized, lost
vars == <<grant, connected, attempt, stage, starts, tests, model, result,
          stored, observed, downstream, unauthorized, lost>>
Init ==
    /\ grant = TRUE /\ connected = TRUE /\ attempt = 1 /\ stage = "queued"
    /\ starts = 0 /\ tests = 0 /\ model = FALSE /\ result = "none"
    /\ stored = "none" /\ observed = "none" /\ downstream = FALSE
    /\ unauthorized = FALSE /\ lost = FALSE

\* runs/mod.rs authorization and runs/queue.rs grant_stamp comparisons.
Revoke ==
    /\ grant /\ grant' = FALSE
    /\ UNCHANGED <<connected, attempt, stage, starts, tests, model, result,
                   stored, observed, downstream, unauthorized, lost>>

\* Scheduler.#lookup: losing a reply or restarting cannot create work.
Network ==
    /\ connected' = ~connected
    /\ lost' = (lost \/ (connected /\ stage \in {"running","saved"}))
    /\ UNCHANGED <<grant, attempt, stage, starts, tests, model, result,
                   stored, observed, downstream, unauthorized>>

\* queue.rs::apply(Claim), then refusal/cancellation before Start.
Claim ==
    /\ grant /\ connected /\ stage = "queued" /\ stage' = "preparing"
    /\ UNCHANGED <<grant, connected, attempt, starts, tests, model, result,
                   stored, observed, downstream, unauthorized, lost>>
Reject ==
    /\ connected /\ grant /\ stage \in {"queued","preparing"} /\ stage' = "rejected"
    /\ UNCHANGED <<grant, connected, attempt, starts, tests, model, result,
                   stored, observed, downstream, unauthorized, lost>>

\* plan.retry and workflow.rs::assign require an acknowledged non-start.
Retry ==
    /\ grant /\ connected /\ attempt = 1
    /\ (stage = "rejected" \/ (Fault = "redeliver" /\ lost /\ stage = "running"))
    /\ attempt' = 2 /\ stage' = "queued"
    /\ UNCHANGED <<grant, connected, starts, tests, model, result, stored,
                   observed, downstream, unauthorized, lost>>

\* workflow.rs::apply(Start) admits one native turn and its test at the
\* same compare-and-set. Starts and tests count admissions, not successful
\* child processes. Actual launch may be lost after admission, never retried.
Start ==
    /\ connected /\ stage = "preparing" /\ (grant \/ Fault = "revoked")
    /\ starts' = starts + 1 /\ tests' = tests + 1 /\ stage' = "running"
    /\ unauthorized' = (unauthorized \/ ~grant)
    /\ UNCHANGED <<grant, connected, attempt, model, result, stored, observed,
                   downstream, lost>>

\* No such action in the fixed code. Probe an improper side effect in
\* remote.query or native.recover after losing the original response.
Retest ==
    /\ Fault = "retest" /\ stage = "running" /\ grant /\ connected /\ lost
    /\ tests < 2 /\ tests' = tests + 1
    /\ UNCHANGED <<grant, connected, attempt, stage, starts, model, result,
                   stored, observed, downstream, unauthorized, lost>>

\* Native prompt returns the most permissive possible reply. In the code,
\* Evidence.finish receives it separately from verification.execute.
ClaimPass ==
    /\ stage = "running" /\ ~model /\ model' = TRUE
    /\ UNCHANGED <<grant, connected, attempt, stage, starts, tests, result,
                   stored, observed, downstream, unauthorized, lost>>
TestResult ==
    /\ stage = "running" /\ result = "none"
    /\ result' \in {"good","failed","wrong","missing"}
    /\ UNCHANGED <<grant, connected, attempt, stage, starts, tests, model,
                   stored, observed, downstream, unauthorized, lost>>

\* Book.save. A missing result covers an absent test, crash, no cases,
\* skipped cases or no authenticated reporter output. The two inputs can
\* arrive in either order. No downstream action can observe this write.
Save ==
    /\ stage = "running" /\ model /\ result # "none" /\ stage' = "saved"
    /\ stored' = IF result = "good" \/ (Fault = "selfReport" /\ result = "missing")
                      \/ (Fault = "wrongBinding" /\ result = "wrong")
                  THEN "pass" ELSE "blocked"
    /\ UNCHANGED <<grant, connected, attempt, starts, tests, model, result,
                   observed, downstream, unauthorized, lost>>

\* workflow.rs::complete and queue::apply(Finish) commit together.
Finish ==
    /\ grant /\ connected /\ stage = "saved" /\ stage' = "done"
    /\ UNCHANGED <<grant, connected, attempt, starts, tests, model, result,
                   stored, observed, downstream, unauthorized, lost>>
\* Elapsed time before a first acceptance. Already accepted receipts stay
\* immutable and are not invalidated just because a user opens the history.
Expire ==
    /\ result = "good" /\ observed = "none" /\ result' = "stale"
    /\ UNCHANGED <<grant, connected, attempt, stage, starts, tests, model,
                   stored, observed, downstream, unauthorized, lost>>

\* plan.record rechecks the stored attempt and rejects a stale proof on
\* delivery, even if it was current at the server's transaction.
Lookup ==
    /\ grant /\ connected /\ observed = "none"
    /\ (stage = "done" \/ (Fault = "early" /\ stage = "saved"))
    /\ observed' = IF result = "stale" /\ Fault # "staleProof" THEN "blocked" ELSE stored
    /\ UNCHANGED <<grant, connected, attempt, starts, tests, model, result,
                   stored, stage, downstream, unauthorized, lost>>

\* plan.ready and plan.reserve for a separate, independently authorized
\* dependency. Withdrawal cannot erase a result already delivered.
Advance ==
    /\ observed = "pass" /\ ~downstream /\ downstream' = TRUE
    /\ UNCHANGED <<grant, connected, attempt, stage, starts, tests, model,
                   result, stored, observed, unauthorized, lost>>

Next == Revoke \/ Network \/ Claim \/ Reject \/ Retry \/ Start \/ Retest \/
        ClaimPass \/ TestResult \/ Save \/ Finish \/ Expire \/ Lookup \/ Advance
Spec == Init /\ [][Next]_vars
UniqueExecution == starts <= 1 /\ tests <= starts
Authorized == ~unauthorized
Ordered == observed = "none" \/ stage = "done"
EvidenceRequired == downstream => (starts = 1 /\ tests = 1 /\ result = "good"
                                     /\ model /\ observed = "pass" /\ stored = "pass")
\* A witness config must violate this anti-property. A system that blocks
\* every test, or cannot recover after a partition, fails the witness.
NoRecovery == ~(downstream /\ lost /\ attempt = 2)
=============================================================================
