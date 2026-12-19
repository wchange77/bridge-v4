------------------------ MODULE LedgerRecovery ------------------------
EXTENDS Naturals

\* One device, one workspace, one request id. The head of the backup here
\* is the last intact receipt for that id, not an arbitrary older snapshot.
\* A missing main file retains its initialization marker. Simultaneous loss
\* of both, or storage that lies about a successful commit, is out of scope.
CONSTANT Fault
VARIABLES storage, marked, connected, cleanup, lock, receipt, starts,
          unsafe, restored
vars == <<storage, marked, connected, cleanup, lock, receipt, starts,
          unsafe, restored>>
Broken == {"partial", "empty", "absent", "future"}
Settled == {"new", "done", "reviewed"}

Init ==
    /\ storage = "absent" /\ marked = FALSE /\ connected = FALSE
    /\ cleanup = FALSE /\ lock = FALSE /\ receipt = "new" /\ starts = 0
    /\ unsafe = FALSE /\ restored = FALSE

\* Desktop reservations can create the only supported version-zero
\* precursor. A cleanup token is still held when the runtime upgrades it.
ReserveTree ==
    /\ ~cleanup /\ ~connected /\ receipt \in Settled
    /\ storage = "ready" \/ (~marked /\ storage \in {"absent","precursor"})
    /\ storage' = IF storage = "absent" THEN "precursor" ELSE storage
    /\ cleanup' = TRUE /\ lock' = TRUE
    /\ UNCHANGED <<marked, connected, receipt, starts, unsafe, restored>>

ReleaseTree ==
    /\ cleanup /\ cleanup' = FALSE /\ lock' = FALSE
    /\ UNCHANGED <<storage, marked, connected, receipt, starts, unsafe, restored>>

ResetBug ==
    /\ marked
    /\ \/ (Fault = "recreate" /\ storage = "partial" /\ receipt = "done")
       \/ (Fault = "truncate" /\ storage = "empty")
       \/ (Fault = "loseMarker" /\ storage = "absent")

Open ==
    /\ ~connected
    /\ storage = "ready" \/ (~marked /\ storage \in {"absent","precursor"}) \/ ResetBug
    /\ storage' = "ready" /\ marked' = TRUE /\ connected' = TRUE
    /\ receipt' = IF ResetBug THEN "new" ELSE receipt
    /\ lock' = IF Fault = "discardLock" /\ storage = "precursor" THEN FALSE ELSE lock
    /\ UNCHANGED <<cleanup, starts, unsafe, restored>>

Close ==
    /\ connected /\ receipt # "running" /\ connected' = FALSE
    /\ UNCHANGED <<storage, marked, cleanup, lock, receipt, starts, unsafe, restored>>

\* Reservation and the worker launch are abstracted into one transition.
\* Crash before a known outcome leaves an uncertain receipt, never a retry.
Dispatch ==
    /\ connected /\ ~lock /\ starts < 2
    /\ storage = "ready" \/ Fault = "staleWrite"
    /\ receipt = "new" \/ (Fault = "retryUnknown" /\ receipt = "unknown")
    /\ receipt' = "running" /\ starts' = starts + 1
    /\ unsafe' = (unsafe \/ storage # "ready")
    /\ UNCHANGED <<storage, marked, connected, cleanup, lock, restored>>

Finish ==
    /\ connected /\ storage = "ready" /\ receipt = "running"
    /\ receipt' = "done"
    /\ UNCHANGED <<storage, marked, connected, cleanup, lock, starts, unsafe, restored>>

Crash ==
    /\ connected /\ receipt = "running"
    /\ connected' = FALSE /\ receipt' = "unknown"
    /\ UNCHANGED <<storage, marked, cleanup, lock, starts, unsafe, restored>>

Review ==
    /\ connected /\ storage = "ready" /\ receipt = "unknown"
    /\ receipt' = "reviewed"
    /\ UNCHANGED <<storage, marked, connected, cleanup, lock, starts, unsafe, restored>>

Damage ==
    /\ marked /\ storage = "ready" /\ ~cleanup /\ receipt # "running"
    /\ storage' \in Broken
    /\ UNCHANGED <<marked, connected, cleanup, lock, receipt, starts, unsafe, restored>>

Read ==
    /\ connected /\ (storage = "ready" \/ Fault = "staleRead")
    /\ unsafe' = (unsafe \/ storage # "ready")
    /\ UNCHANGED <<storage, marked, connected, cleanup, lock, receipt, starts, restored>>

RestoreExact ==
    /\ ~connected /\ marked /\ storage \in Broken
    /\ storage' = "ready"
    /\ restored' = (restored \/ receipt = "done")
    /\ UNCHANGED <<marked, connected, cleanup, lock, receipt, starts, unsafe>>

Next == ReserveTree \/ ReleaseTree \/ Open \/ Close \/ Dispatch \/ Finish
        \/ Crash \/ Review \/ Damage \/ Read \/ RestoreExact

UniqueStart == starts <= 1
ValidStorage == ~unsafe
ProtectedTree == ~(cleanup /\ receipt = "running")
NoRestoredReceipt == ~(restored /\ connected /\ starts = 1 /\ receipt = "done")
Spec == Init /\ [][Next]_vars
=======================================================================
