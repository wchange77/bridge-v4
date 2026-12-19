---------------------- MODULE WorkflowDependencies ----------------------
EXTENDS Naturals
\* A and B verify the same approved revision on separate workers. Join
\* verifies only after both succeed. Review needs every verification.
\* Execution receipt validity and per-attempt binding are modeled by WorkflowGate.
CONSTANT Fault
VARIABLES state, starts, grant, damaged, resumed, unauthorized
vars == <<state, starts, grant, damaged, resumed, unauthorized>>
Tasks == {"A", "B", "Join", "Review"}
Needs(t) == CASE t = "Join" -> {"A", "B"}
              [] t = "Review" -> {"A", "B", "Join"}
              [] OTHER -> {}
Passed(t) == state[t] = "passed"
AllPassed(S) == \A p \in S : Passed(p)

Init ==
    /\ state = [t \in Tasks |-> "waiting"]
    /\ starts = [t \in Tasks |-> 0]
    /\ grant = TRUE /\ damaged = FALSE
    /\ resumed = FALSE /\ unauthorized = FALSE

\* A query that timed out has not proved non-execution. While an outcome
\* is unknown the scheduler may only reconcile, and a failed result blocks it.
Reserve(t) ==
    /\ grant \/ Fault = "lostGrant"
    /\ ~damaged \/ Fault = "badGraph"
    /\ (\A p \in Tasks : state[p] \notin {"failed","unknown"})
    /\ state[t] = "waiting"
    /\ \/ AllPassed(Needs(t))
       \/ (Fault = "shortJoin" /\ t = "Join" /\ Passed("A"))
       \/ (Fault = "earlyReview" /\ t = "Review" /\ Passed("B"))
    /\ state' = [state EXCEPT ![t] = "reserved"]
    /\ UNCHANGED <<starts, grant, damaged, resumed, unauthorized>>

Start(t) ==
    /\ grant \/ Fault = "lostGrant"
    /\ ~damaged \/ Fault = "badGraph"
    /\ state[t] = "reserved"
    /\ state' = [state EXCEPT ![t] = "started"]
    /\ starts' = [starts EXCEPT ![t] = @ + 1]
    /\ unauthorized' = (unauthorized \/ ~grant \/ damaged)
    /\ UNCHANGED <<grant, damaged, resumed>>

Complete(t) ==
    /\ state[t] = "started"
    /\ \E result \in {"passed","failed","unknown"} :
           state' = [state EXCEPT ![t] = result]
    /\ UNCHANGED <<starts, grant, damaged, resumed, unauthorized>>

Lookup(t) ==
    /\ state[t] = "unknown"
    /\ \E result \in (IF Fault = "requeue" THEN {"waiting"} ELSE {"passed","failed"}) :
           state' = [state EXCEPT ![t] = result]
    /\ resumed' = TRUE
    /\ UNCHANGED <<starts, grant, damaged, unauthorized>>

Revoke ==
    /\ grant /\ grant' = FALSE
    /\ UNCHANGED <<state, starts, damaged, resumed, unauthorized>>
Damage ==
    /\ ~damaged /\ damaged' = TRUE
    /\ UNCHANGED <<state, starts, grant, resumed, unauthorized>>
Next ==
    \/ Revoke \/ Damage
    \/ \E t \in Tasks : Reserve(t) \/ Start(t) \/ Complete(t) \/ Lookup(t)

Spec == Init /\ [][Next]_vars
JoinAfterBoth == state["Join"] = "waiting" \/ AllPassed(Needs("Join"))
ReviewAfterAll == state["Review"] = "waiting" \/ AllPassed(Needs("Review"))
UniqueDispatch == \A t \in Tasks : starts[t] <= 1
AuthorizedGraph == ~unauthorized
NoCompletedRecovery == ~(resumed /\ Passed("Review"))
=========================================================================
