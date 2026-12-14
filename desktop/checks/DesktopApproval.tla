---- MODULE DesktopApproval ----
EXTENDS Naturals
CONSTANT PIN
VARIABLES task, shown, approved, step, online, sent, merged, disconnected
vars == <<task, shown, approved, step, online, sent, merged, disconnected>>
Init == /\ task = 1 /\ shown = 1 /\ approved = 0 /\ step = 0 /\ online = TRUE
        /\ sent = 0 /\ merged = 0 /\ disconnected = {}
\* A version stands for base, head, command, output and the corresponding task policy.
Confirm == /\ step = 0 /\ approved' = shown /\ step' = 1
           /\ UNCHANGED <<task, shown, online, sent, merged, disconnected>>
\* Change in the five second undo window, while returning, or between retries.
Replace == /\ task = 1 /\ merged = 0 /\ task' = 2
           /\ UNCHANGED <<shown, approved, step, online, sent, merged, disconnected>>
\* Persist the missing step and retry it. A verified receipt is for one version only.
Drop == /\ step \in 1..5 /\ online /\ step \notin disconnected
        /\ disconnected' = disconnected \cup {step} /\ online' = FALSE
        /\ UNCHANGED <<task, shown, approved, step, sent, merged>>
Resume == /\ ~online /\ online' = TRUE
          /\ UNCHANGED <<task, shown, approved, step, sent, merged, disconnected>>
\* ReturnPin::bind, submit_locked and MergePin::matches check before writing.
Write == /\ online /\ step \in 1..5 /\ (~PIN \/ approved = task)
         /\ sent' = IF step = 4 THEN task ELSE sent
         /\ merged' = IF step = 5 THEN task ELSE merged
         /\ step' = step + 1 /\ UNCHANGED <<task, shown, approved, online, disconnected>>
Next == Confirm \/ Replace \/ Drop \/ Resume \/ Write \/ UNCHANGED vars
Spec == Init /\ [][Next]_vars
OnlyApproved == (sent = 0 \/ sent = approved) /\ (merged = 0 \/ merged = approved)
ReceiptFirst == merged = 0 \/ (merged = sent /\ step = 6)
====
