--------------------- MODULE ai_scan_fallback_lifecycle ---------------------
(*
 * Formal TLA+ specification of sync-to-async moderation scanning and fallback
 * handoff (`moderation.rs (run_scan_chain, apply_verdict, SET_PEND_Q)`).
 * Covers D8-01 duplicate driver charges from concurrent `photo_scan_fallback`
 * and `photo_scan` jobs, and D8-02 unguarded `SET_PEND_Q` regressing a terminal
 * verdict back to `pending` after `job_effect_ledger` is written.
 *)
EXTENDS Naturals

CONSTANTS
    SingleKeyAndCancelFallback, \* when FALSE: reproduces D8-01 double driver charge
    GuardSetPendingStatus       \* when FALSE: reproduces D8-02 blocked->pending regression

VARIABLES
    scanStatus, committedVerdict, ledgerWritten, isDeleted, scanLock, d1Done,
    fallbackQueued, scanJobQueued, inlinePhase, asyncPhase, fbPhase,
    d1Charges, d2Charges, fallbackCompleted, staleSetPendBlocked

verdictVars == <<scanStatus, committedVerdict, ledgerWritten>>
queueVars   == <<fallbackQueued, scanJobQueued>>
chargeVars  == <<d1Charges, d2Charges>>
witVars     == <<fallbackCompleted, staleSetPendBlocked>>
vars        == <<scanStatus, committedVerdict, ledgerWritten, isDeleted, scanLock, d1Done,
                 fallbackQueued, scanJobQueued, inlinePhase, asyncPhase, fbPhase,
                 d1Charges, d2Charges, fallbackCompleted, staleSetPendBlocked>>

TypeOK ==
    /\ scanStatus \in {"pending", "passed", "blocked"}
    /\ committedVerdict \in {"none", "passed", "blocked"}
    /\ ledgerWritten \in BOOLEAN /\ isDeleted \in BOOLEAN /\ d1Done \in BOOLEAN
    /\ scanLock \in {"none", "inline", "async", "fallback"}
    /\ fallbackQueued \in BOOLEAN /\ scanJobQueued \in BOOLEAN
    /\ inlinePhase \in {"idle", "running_d1", "after_d1_pass", "after_d1_blocked", "done"}
    /\ asyncPhase \in {"idle", "claimed", "done"}
    /\ fbPhase \in {"idle", "claimed", "d1_checked", "done"}
    /\ d1Charges \in 0..2 /\ d2Charges \in 0..2
    /\ fallbackCompleted \in BOOLEAN /\ staleSetPendBlocked \in BOOLEAN

\* Upload transaction already committed `scan_status='pending'` and queued fallback.
Init ==
    /\ scanStatus = "pending" /\ committedVerdict = "none" /\ ledgerWritten = FALSE
    /\ isDeleted = FALSE /\ scanLock = "none" /\ d1Done = FALSE
    /\ fallbackQueued = TRUE /\ scanJobQueued = FALSE
    /\ inlinePhase = "idle" /\ asyncPhase = "idle" /\ fbPhase = "idle"
    /\ d1Charges = 0 /\ d2Charges = 0
    /\ fallbackCompleted = FALSE /\ staleSetPendBlocked = FALSE

ApplyVerdict(v) ==
    IF ~ledgerWritten THEN
       /\ scanStatus' = v /\ ledgerWritten' = TRUE
       /\ committedVerdict' = IF committedVerdict = "none" THEN v ELSE committedVerdict
    ELSE UNCHANGED verdictVars

InlineStart ==
    /\ inlinePhase = "idle" /\ (~SingleKeyAndCancelFallback \/ scanLock = "none")
    /\ IF scanStatus = "pending" /\ ~isDeleted /\ ~ledgerWritten THEN
          /\ inlinePhase' = "running_d1" /\ UNCHANGED fallbackQueued
          /\ scanLock' = IF SingleKeyAndCancelFallback THEN "inline" ELSE scanLock
       ELSE
          /\ inlinePhase' = "done" /\ UNCHANGED scanLock
          /\ fallbackQueued' = IF SingleKeyAndCancelFallback THEN FALSE ELSE fallbackQueued
    /\ UNCHANGED <<verdictVars, isDeleted, d1Done, scanJobQueued, asyncPhase, fbPhase, chargeVars, witVars>>

\* Inline handler may die after upload tx commit before invoking sync_d1.
InlineCrashBeforeD1 ==
    /\ inlinePhase = "idle" /\ inlinePhase' = "done"
    /\ UNCHANGED <<verdictVars, isDeleted, scanLock, d1Done, queueVars, asyncPhase, fbPhase, chargeVars, witVars>>

\* Invoke sync_d1; when single-key fix is enabled, record `d1Done` on the chain cursor.
InlineRunD1(outcome) ==
    /\ inlinePhase = "running_d1" /\ d1Charges < 2 /\ d1Charges' = d1Charges + 1
    /\ d1Done' = IF SingleKeyAndCancelFallback THEN TRUE ELSE d1Done
    /\ inlinePhase' = IF outcome = "pass" THEN "after_d1_pass" ELSE "after_d1_blocked"
    /\ UNCHANGED <<verdictVars, isDeleted, scanLock, queueVars, asyncPhase, fbPhase, d2Charges, witVars>>

\* Slow inline handler stalls before `SET_PEND_Q`; `omi:photo_scan:{pid}` lock expires/drops.
InlineStallReleaseLock ==
    /\ inlinePhase = "after_d1_pass" /\ scanLock = "inline" /\ scanLock' = "none"
    /\ UNCHANGED <<verdictVars, isDeleted, d1Done, queueVars, inlinePhase, asyncPhase, fbPhase, chargeVars, witVars>>

\* `SET_PEND_Q` + enqueue `photo_scan:{pid}` for async_d2 (cancelling fallback when fixed).
InlineHandoffAsync ==
    /\ inlinePhase = "after_d1_pass"
    /\ IF (~GuardSetPendingStatus) \/ (scanStatus = "pending" /\ ~isDeleted) THEN
          /\ scanStatus' = "pending" /\ scanJobQueued' = TRUE /\ UNCHANGED staleSetPendBlocked
          /\ fallbackQueued' = IF SingleKeyAndCancelFallback THEN FALSE ELSE fallbackQueued
       ELSE
          /\ staleSetPendBlocked' = TRUE /\ UNCHANGED <<scanStatus, queueVars>>
    /\ inlinePhase' = "done"
    /\ scanLock' = IF scanLock = "inline" THEN "none" ELSE scanLock
    /\ UNCHANGED <<committedVerdict, ledgerWritten, isDeleted, d1Done, asyncPhase, fbPhase,
                   chargeVars, fallbackCompleted>>

InlineApplyBlocked ==
    /\ inlinePhase = "after_d1_blocked" /\ ApplyVerdict("blocked")
    /\ fallbackQueued' = IF SingleKeyAndCancelFallback THEN FALSE ELSE fallbackQueued
    /\ inlinePhase' = "done" /\ scanLock' = IF scanLock = "inline" THEN "none" ELSE scanLock
    /\ UNCHANGED <<isDeleted, d1Done, scanJobQueued, asyncPhase, fbPhase, chargeVars, witVars>>

\* Delayed `photo_scan_fallback:{pid}` dequeues and acquires lock (when fixed).
FallbackStart ==
    /\ fbPhase = "idle" /\ fallbackQueued /\ (~SingleKeyAndCancelFallback \/ scanLock = "none")
    /\ fallbackQueued' = FALSE
    /\ IF scanStatus = "pending" /\ ~isDeleted /\ ~ledgerWritten THEN
          /\ fbPhase' = "claimed"
          /\ scanLock' = IF SingleKeyAndCancelFallback THEN "fallback" ELSE scanLock
       ELSE fbPhase' = "done" /\ UNCHANGED scanLock
    /\ UNCHANGED <<verdictVars, isDeleted, d1Done, scanJobQueued, inlinePhase, asyncPhase, chargeVars, witVars>>

FallbackStepD1 ==
    /\ fbPhase = "claimed"
    /\ IF SingleKeyAndCancelFallback /\ d1Done THEN
          /\ fbPhase' = "d1_checked"
          /\ UNCHANGED <<d1Charges, d1Done, verdictVars, scanLock, fallbackCompleted>>
       ELSE
          /\ d1Charges < 2 /\ d1Charges' = d1Charges + 1
          /\ d1Done' = IF SingleKeyAndCancelFallback THEN TRUE ELSE d1Done
          /\ \E v \in {"pass", "blocked"} :
             IF v = "pass" THEN
                /\ fbPhase' = "d1_checked" /\ UNCHANGED <<verdictVars, scanLock, fallbackCompleted>>
             ELSE
                /\ ApplyVerdict("blocked") /\ fbPhase' = "done" /\ fallbackCompleted' = TRUE
                /\ scanLock' = IF scanLock = "fallback" THEN "none" ELSE scanLock
    /\ UNCHANGED <<isDeleted, queueVars, inlinePhase, asyncPhase, d2Charges, staleSetPendBlocked>>

FallbackStepD2 ==
    /\ fbPhase = "d1_checked" /\ d2Charges < 2 /\ d2Charges' = d2Charges + 1
    /\ \E v \in {"passed", "blocked"} : ApplyVerdict(v)
    /\ fbPhase' = "done" /\ fallbackCompleted' = TRUE
    /\ scanLock' = IF scanLock = "fallback" THEN "none" ELSE scanLock
    /\ UNCHANGED <<isDeleted, d1Done, queueVars, inlinePhase, asyncPhase, d1Charges, staleSetPendBlocked>>

\* `photo_scan:{pid}` worker dequeues and runs async_d2 unless already terminal/ledger-hit.
AsyncStart ==
    /\ asyncPhase = "idle" /\ scanJobQueued /\ (~SingleKeyAndCancelFallback \/ scanLock = "none")
    /\ scanJobQueued' = FALSE
    /\ IF scanStatus = "pending" /\ ~isDeleted /\ ~ledgerWritten THEN
          /\ asyncPhase' = "claimed"
          /\ scanLock' = IF SingleKeyAndCancelFallback THEN "async" ELSE scanLock
       ELSE asyncPhase' = "done" /\ UNCHANGED scanLock
    /\ UNCHANGED <<verdictVars, isDeleted, d1Done, fallbackQueued, inlinePhase, fbPhase, chargeVars, witVars>>

AsyncStepD2 ==
    /\ asyncPhase = "claimed" /\ d2Charges < 2 /\ d2Charges' = d2Charges + 1
    /\ \E v \in {"passed", "blocked"} : ApplyVerdict(v)
    /\ asyncPhase' = "done" /\ scanLock' = IF scanLock = "async" THEN "none" ELSE scanLock
    /\ UNCHANGED <<isDeleted, d1Done, queueVars, inlinePhase, fbPhase, d1Charges, witVars>>

DeletePhoto ==
    /\ ~isDeleted /\ isDeleted' = TRUE
    /\ UNCHANGED <<verdictVars, scanLock, d1Done, queueVars, inlinePhase, asyncPhase, fbPhase, chargeVars, witVars>>

Done ==
    /\ inlinePhase = "done" /\ asyncPhase \in {"idle", "done"} /\ fbPhase \in {"idle", "done"}
    /\ ~scanJobQueued /\ ~fallbackQueued /\ UNCHANGED vars

Next ==
    \/ InlineStart \/ InlineCrashBeforeD1 \/ InlineRunD1("pass") \/ InlineRunD1("blocked")
    \/ InlineStallReleaseLock \/ InlineHandoffAsync \/ InlineApplyBlocked
    \/ FallbackStart \/ FallbackStepD1 \/ FallbackStepD2
    \/ AsyncStart \/ AsyncStepD2 \/ DeletePhoto \/ Done

Fairness ==
    /\ WF_vars(InlineStart) /\ WF_vars(InlineRunD1("pass") \/ InlineRunD1("blocked"))
    /\ WF_vars(InlineHandoffAsync) /\ WF_vars(InlineApplyBlocked)
    /\ WF_vars(FallbackStart) /\ WF_vars(FallbackStepD1) /\ WF_vars(FallbackStepD2)
    /\ WF_vars(AsyncStart) /\ WF_vars(AsyncStepD2)

Spec == Init /\ [][Next]_vars /\ Fairness

TerminalVerdictMonotonic == committedVerdict # "none" => scanStatus = committedVerdict

NoStuckPendingWithLedger == ledgerWritten => scanStatus \in {"passed", "blocked"}

AtMostOnceDriverCharge == d1Charges <= 1 /\ d2Charges <= 1

EventualScanTerminal == <>(scanStatus \in {"passed", "blocked"} \/ isDeleted)

NotWitnessFallbackHandoff ==
    ~(fallbackCompleted /\ staleSetPendBlocked /\ committedVerdict = "blocked" /\ ~isDeleted)
===============================================================================
