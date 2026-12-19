--------------------------- MODULE ApprovalGate ---------------------------
\* One Codex turn, one single-use write ticket, two asynchronous checks.
\* "signed" is the reply to the most recent local CLI probe. We do not model
\* remote revocation not yet observable by the CLI, or account substitution.
EXTENDS Naturals
CONSTANT Fault
VARIABLES ticket, waiting, signed, bound, active, sent, error
vars == <<ticket, waiting, signed, bound, active, sent, error>>

Init ==
    /\ ticket = "open" /\ waiting = "none"
    /\ signed = TRUE /\ bound = TRUE /\ active = TRUE /\ sent = 0 /\ error = "none"

Begin ==
    /\ ticket = "open" /\ waiting = "none" /\ active /\ bound
    /\ waiting' = "local"
    /\ UNCHANGED <<ticket, signed, bound, active, sent, error>>

Veto ==
    /\ ticket = "open" /\ ticket' = "closed"
    /\ UNCHANGED <<waiting, signed, bound, active, sent, error>>

Logout ==
    /\ signed /\ signed' = FALSE
    /\ UNCHANGED <<ticket, waiting, bound, active, sent, error>>

Replace ==
    /\ bound /\ bound' = FALSE
    /\ UNCHANGED <<ticket, waiting, signed, active, sent, error>>

Cancel ==
    /\ active /\ active' = FALSE
    /\ ticket' = IF ticket = "open" THEN "closed" ELSE ticket
    /\ UNCHANGED <<waiting, signed, bound, sent, error>>

LocalReply ==
    /\ waiting = "local" /\ waiting' = "native"
    /\ (ticket = "open" \/ Fault = "oldTicket") /\ active
    /\ (signed \/ Fault = "cachedLogin") /\ (bound \/ Fault = "reuseProfile")
    /\ ticket' = "spent"
    /\ error' = CASE ticket # "open" -> "ticket"
                    [] ~signed -> "login"
                    [] ~bound -> "binding"
                    [] OTHER -> error
    /\ UNCHANGED <<signed, bound, active, sent>>

SecondDecision ==
    /\ Fault = "secondDecision" /\ waiting = "local" /\ ticket = "open"
    /\ ticket' = "spent" /\ error' = "ticket"
    /\ UNCHANGED <<waiting, signed, bound, active, sent>>

NativeReply ==
    /\ waiting = "native" /\ ticket = "spent"
    /\ (signed \/ Fault = "lostLogin") /\ (bound \/ Fault = "lateReplace")
    /\ (active \/ Fault = "afterCancel")
    /\ sent' = sent + 1 /\ waiting' = "none"
    /\ error' = CASE ~active -> "cancel"
                    [] ~signed -> "login"
                    [] ~bound -> "binding"
                    [] OTHER -> error
    /\ UNCHANGED <<ticket, signed, bound, active>>

Replay ==
    /\ Fault = "repeatNative" /\ sent = 1 /\ sent' = 2
    /\ UNCHANGED <<ticket, waiting, signed, bound, active, error>>

Reject ==
    /\ waiting # "none" /\ (ticket = "closed" \/ ~active \/ ~signed \/ ~bound)
    /\ waiting' = "none" /\ ticket' = "closed"
    /\ UNCHANGED <<signed, bound, active, sent, error>>

Next == Begin \/ Veto \/ Logout \/ Replace \/ Cancel \/ LocalReply
        \/ SecondDecision \/ NativeReply \/ Replay \/ Reject

OneTicket == error # "ticket"
ActiveTurn == error # "cancel"
CurrentLogin == error # "login"
SameProfile == error # "binding"
Once == sent <= 1
NeverGranted == sent = 0
Spec == Init /\ [][Next]_vars
===========================================================================
