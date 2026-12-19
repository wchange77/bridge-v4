------------------------- MODULE ProfileBinding -------------------------
\* One local user, one configured path, two spellings, one native session.
\* A directory can disappear or be replaced while a probe, reply or SQLite
\* write is pending. The model stops at the end of this service lifetime.
CONSTANT Fault
VARIABLES directory, phase, alias, probe, error
vars == <<directory, phase, alias, probe, error>>

Init ==
    /\ directory = "original" /\ phase = "probing"
    /\ alias = "unused" /\ probe = "current" /\ error = "none"

Change ==
    /\ directory = "original"
    /\ directory' \in {"missing", "replacement"}
    /\ UNCHANGED <<phase, alias, probe, error>>

Supersede ==
    /\ phase = "probing" /\ probe = "current"
    /\ probe' = "old"
    /\ UNCHANGED <<directory, phase, alias, error>>

Publish ==
    /\ phase = "probing"
    /\ (directory = "original" \/ Fault = "lateProbe")
    /\ (probe = "current" \/ Fault = "oldResponse")
    /\ phase' = "ready"
    /\ error' = IF directory # "original" \/ probe # "current" THEN "probe" ELSE error
    /\ UNCHANGED <<directory, alias, probe>>

Restore ==
    /\ phase = "ready" /\ (directory = "original" \/ Fault = "reuse")
    /\ phase' = "active"
    /\ error' = IF directory # "original" THEN "restore" ELSE error
    /\ UNCHANGED <<directory, alias, probe>>

OpenAlias ==
    /\ phase \in {"active", "pending"} /\ alias = "unused"
    /\ directory = "original"
    /\ alias' = IF Fault = "pathOnly" THEN "secondWriter" ELSE "occupied"
    /\ UNCHANGED <<directory, phase, probe, error>>

Ask ==
    /\ phase = "active" /\ directory = "original"
    /\ phase' = "pending"
    /\ UNCHANGED <<directory, alias, probe, error>>

Approve ==
    /\ phase = "pending" /\ (directory = "original" \/ Fault = "staleApproval")
    /\ phase' = "inFlight"
    /\ error' = IF directory # "original" THEN "approval" ELSE error
    /\ UNCHANGED <<directory, alias, probe>>

LoseReceipt ==
    /\ phase = "inFlight" /\ phase' = "unknown"
    /\ UNCHANGED <<directory, alias, probe, error>>

Review ==
    /\ phase = "unknown" /\ directory = "original"
    /\ phase' = "waitingForLock"
    /\ UNCHANGED <<directory, alias, probe, error>>

Write ==
    /\ phase = "waitingForLock" /\ (directory = "original" \/ Fault = "earlyCheck")
    /\ phase' = "reviewed"
    /\ error' = IF directory # "original" THEN "review" ELSE error
    /\ UNCHANGED <<directory, alias, probe>>

Next == Change \/ Supersede \/ Publish \/ Restore \/ OpenAlias \/ Ask
        \/ Approve \/ LoseReceipt \/ Review \/ Write

CurrentProbe == error # "probe"
OriginalProfile == error # "restore"
SingleWriter == alias # "secondWriter"
AuthorizedReply == error # "approval"
BoundReview == error # "review"
NoReviewedOutcome == ~(phase = "reviewed" /\ alias = "occupied")
Spec == Init /\ [][Next]_vars
==========================================================================
