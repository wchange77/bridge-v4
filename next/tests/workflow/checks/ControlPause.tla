--------------------------- MODULE ControlPause ---------------------------
EXTENDS Naturals
CONSTANT Fault

\* One viewer, up to two stops. A poll can return an old armed result while
\* the previous arm, key or paint is still in flight. Epoch 0 starts armed.
\* The only way to regain consent is to act on a fresh post-stop frame.
VARIABLES epoch, allowed, armed, frame, poll, arm, queued, missed, invalid, replay, resumed
vars == <<epoch, allowed, armed, frame, poll, arm, queued, missed, invalid, replay, resumed>>
Init ==
  /\ epoch = 0 /\ allowed = TRUE /\ armed = TRUE /\ frame = "fresh"
  /\ poll = 3 /\ arm = 3 /\ queued = 3
  /\ missed = FALSE /\ invalid = FALSE /\ replay = FALSE /\ resumed = FALSE

Stop ==
  /\ epoch < 2
  /\ epoch' = epoch + 1 /\ allowed' = FALSE /\ armed' = FALSE /\ frame' = "none"
  /\ queued' = IF Fault = "keepKeys" THEN queued ELSE 3
  /\ UNCHANGED <<poll, arm, missed, invalid, replay, resumed>>

Poll ==
  /\ armed /\ poll = 3 /\ poll' = epoch
  /\ UNCHANGED <<epoch, allowed, armed, frame, arm, queued, missed, invalid, replay, resumed>>

Status ==
  /\ poll # 3 /\ poll' = 3
  /\ armed' = IF Fault = "pollReopens" \/ poll = epoch THEN TRUE ELSE armed
  /\ UNCHANGED <<epoch, allowed, frame, arm, queued, missed, invalid, replay, resumed>>

Expire ==
  /\ frame = "fresh" /\ frame' = "expired"
  /\ UNCHANGED <<epoch, allowed, armed, poll, arm, queued, missed, invalid, replay, resumed>>

IgnoreFreeze ==
  /\ missed' = TRUE
  /\ UNCHANGED <<epoch, allowed, armed, frame, poll, arm, queued, invalid, replay, resumed>>

Watch ==
  /\ frame = "expired"
  /\ IF Fault = "waitForPoll" /\ poll # 3 THEN IgnoreFreeze ELSE Stop

Paint ==
  IF armed /\ frame = "expired"
  THEN IF Fault = "hideGap" THEN IgnoreFreeze ELSE Stop
  ELSE /\ frame' = "fresh"
       /\ UNCHANGED <<epoch, allowed, armed, poll, arm, queued, missed, invalid, replay, resumed>>

\* ViewerGate can receive an earlier screen while a release is in transit,
\* or after a valid new frame. Neither arrival may replace the current slot.
OldPaint ==
  /\ epoch > 0 /\ ~armed /\ frame \in {"none", "fresh"}
  /\ frame' = IF Fault = "oldPaint" THEN "old" ELSE frame
  /\ UNCHANGED <<epoch, allowed, armed, poll, arm, queued, missed, invalid, replay, resumed>>

Request ==
  /\ ~armed /\ arm = 3
  /\ IF frame = "expired" /\ Fault # "staleArm" THEN Stop
     ELSE /\ frame # "none" /\ arm' = epoch /\ invalid' = (frame # "fresh")
          /\ UNCHANGED <<epoch, allowed, armed, frame, poll, queued, missed, replay, resumed>>

Reply ==
  /\ arm # 3 /\ arm' = 3
  /\ allowed' = ((arm = epoch) \/ allowed)
  /\ armed' = ((arm = epoch) \/ armed \/ Fault = "lateArm")
  /\ UNCHANGED <<epoch, frame, poll, queued, missed, invalid, replay, resumed>>

Key ==
  /\ armed /\ queued = 3
  /\ IF frame # "fresh"
     THEN IF Fault = "skipKey" THEN IgnoreFreeze ELSE Stop
     ELSE /\ queued' = epoch
          /\ UNCHANGED <<epoch, allowed, armed, frame, poll, arm, missed, invalid, replay, resumed>>

Dispatch ==
  /\ armed /\ queued # 3 /\ frame = "fresh"
  /\ queued' = 3 /\ replay' = (queued # epoch) /\ resumed' = (epoch > 0)
  /\ UNCHANGED <<epoch, allowed, armed, frame, poll, arm, missed, invalid>>

Next == Stop \/ Poll \/ Status \/ Expire \/ Watch \/ Paint \/ OldPaint \/ Request \/ Reply \/ Key \/ Dispatch
Spec == Init /\ [][Next]_vars
ExplicitArm == armed => allowed
StoppedOnExpiry == ~missed
NewFrame == ~invalid
NoReplay == ~replay
NoRearm == ~resumed
============================================================================
