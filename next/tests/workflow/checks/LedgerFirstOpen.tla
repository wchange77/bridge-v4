------------------------ MODULE LedgerFirstOpen -----------------------
EXTENDS Naturals

\* Two local processes. The exclusive creator owns an empty file. The peer
\* just observed that same file without an initialization marker. Model
\* timeout as an event, not as a claim about OS scheduling or elapsed time.
CONSTANT Fault
VARIABLES creator, peer, disk, expired, initialized, waited
vars == <<creator, peer, disk, expired, initialized, waited>>
Pending == peer \in {"sawEmpty", "waiting"}
Init ==
    /\ creator = "writing" /\ peer = "sawEmpty" /\ disk = "empty"
    /\ expired = FALSE /\ initialized = 0 /\ waited = FALSE

\* Foreign includes a replaced, schema-valid database. Corrupt includes
\* an original inode with a readable header but the wrong schema.
Finish ==
    /\ Pending /\ creator = "writing" /\ disk = "empty"
    /\ creator' \in {"committed", "crashed", "partial"}
    /\ disk' = CASE creator' = "committed" -> "valid"
                 [] creator' = "crashed" -> "empty"
                 [] OTHER -> "corrupt"
    /\ initialized' = IF creator' = "committed" THEN initialized+1 ELSE initialized
    /\ UNCHANGED <<peer, expired, waited>>

Replace ==
    /\ Pending /\ disk # "foreign"
    /\ disk' = "foreign"
    /\ UNCHANGED <<creator, peer, expired, initialized, waited>>

Wait ==
    /\ peer = "sawEmpty"
    /\ peer' = IF Fault = "impatient" THEN "denied" ELSE "waiting"
    /\ waited' = (disk = "empty")
    /\ UNCHANGED <<creator, disk, expired, initialized>>

Timeout ==
    /\ peer = "waiting" /\ ~expired /\ disk = "empty"
    /\ expired' = TRUE
    /\ UNCHANGED <<creator, peer, disk, initialized, waited>>

Check ==
    /\ peer = "waiting" /\ (disk # "empty" \/ expired)
    /\ peer' = IF disk = "valid"
                   \/ (Fault = "ignoreIdentity" /\ disk = "foreign")
                   \/ (Fault = "ignoreSchema" /\ disk = "corrupt")
               THEN "open" ELSE "denied"
    /\ UNCHANGED <<creator, disk, expired, initialized, waited>>

TakeOver ==
    /\ Fault = "takeOver" /\ peer = "waiting" /\ disk = "empty"
    /\ peer' = "open" /\ initialized' = initialized+1 /\ disk' = "valid"
    /\ UNCHANGED <<creator, expired, waited>>

Next == Finish \/ Replace \/ Wait \/ Timeout \/ Check \/ TakeOver
OnlyCreator == initialized = IF creator = "committed" THEN 1 ELSE 0
OriginalFile == peer = "open" => disk = "valid"
NoEarlyDenial == peer = "denied" => expired \/ disk \in {"corrupt", "foreign"}
NoWaitedOpen == ~(waited /\ peer = "open" /\ creator = "committed" /\ ~expired)
Spec == Init /\ [][Next]_vars
=======================================================================
