---------------------- MODULE idempotency_key_concurrency ----------------------
(*
 * `Idempotency-Key` concurrency, conflict detection, and crash-before-store leasing
 * across `OrderService` (`order.rs`), `AITaskService` (`ai_task.rs`), `PhotoExporter`
 * (`photo_exporter.rs`), `AdminExporter` (`admin_exporter.rs`), and `UploadService`
 * (`upload.rs`: `upload_photo`, `upload_idem`).
 *
 * Regression toggles (when FALSE):
 *   - `LockByIdemKey`: reproduces CE-C2 (locks per-target instead of `(scope, actor, key)`,
 *     allowing concurrent different-target requests to both execute side effects).
 *   - `InFlightLeaseFence`: omits durable `in_progress` row before executing the side effect
 *     (`idempotency_keys.{status, lease_expires_at}`), so crashing before `StoreAndCommit`
 *     lets a concurrent/retried request execute a duplicate side effect.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Requests,          \* e.g. {"r1", "r2"}
    Targets,           \* e.g. {"t1", "t2"} (distinct request payloads/targets)
    LockByIdemKey,     \* FALSE reproduces CE-C2
    InFlightLeaseFence \* FALSE reproduces duplicate side effect on crash before StoreAndCommit

ReqPhases == {
    "idle", "locked", "checked_miss", "effect_done",
    "done_ok", "done_replay", "done_409", "done_in_progress", "crashed"
}
TerminalPhases == {"done_ok", "done_replay", "done_409", "done_in_progress", "crashed"}
IdemStatuses == {"none", "in_progress", "committed"} \* SQL 0015 names these 'in_flight'/'completed'

VARIABLES
    reqPhase,          \* [Requests -> ReqPhases]
    reqTarget,         \* [Requests -> Targets]
    idemLockOwner,     \* Requests \cup {"none"} (advisory lock on (scope, actor, key))
    targetLockOwner,   \* [Targets -> Requests \cup {"none"}] (target-only lock when ~LockByIdemKey)
    storedHash,        \* Targets \cup {"none"} (row hash in idempotency_keys)
    idemStatus,        \* IdemStatuses (durable status in idempotency_keys)
    crashUsed,         \* BOOLEAN (bounds crash-before-store fault to at most once)
    effectsExecuted,   \* 0..Cardinality(Requests)
    conflictWitness    \* BOOLEAN (non-vacuity witness: 409 conflict actually detected)

vars == <<
    reqPhase, reqTarget, idemLockOwner, targetLockOwner,
    storedHash, idemStatus, crashUsed, effectsExecuted, conflictWitness
>>

TypeOK ==
    /\ reqPhase \in [Requests -> ReqPhases]
    /\ reqTarget \in [Requests -> Targets]
    /\ idemLockOwner \in Requests \cup {"none"}
    /\ targetLockOwner \in [Targets -> Requests \cup {"none"}]
    /\ storedHash \in Targets \cup {"none"}
    /\ idemStatus \in IdemStatuses
    /\ crashUsed \in BOOLEAN
    /\ effectsExecuted \in 0..Cardinality(Requests)
    /\ conflictWitness \in BOOLEAN

Init ==
    /\ reqPhase = [r \in Requests |-> "idle"]
    /\ reqTarget = [r \in Requests |-> IF r = "r1" THEN "t1" ELSE "t2"]
    /\ idemLockOwner = "none"
    /\ targetLockOwner = [t \in Targets |-> "none"]
    /\ storedHash = "none"
    /\ idemStatus = "none"
    /\ crashUsed = FALSE
    /\ effectsExecuted = 0
    /\ conflictWitness = FALSE

ReleaseLock(r) ==
    /\ idemLockOwner' = IF idemLockOwner = r THEN "none" ELSE idemLockOwner
    /\ targetLockOwner' = [t \in Targets |-> IF targetLockOwner[t] = r THEN "none" ELSE targetLockOwner[t]]

\* Canonical target assignment: r1 targets t1; r2 exercises both t1 (replay) and t2 (conflict).
PickTargetAndAcquireLock(r, tgt) ==
    /\ reqPhase[r] = "idle"
    /\ tgt \in Targets
    /\ (r = "r1" => tgt = "t1")
    /\ IF LockByIdemKey THEN
          /\ idemLockOwner = "none"
          /\ idemLockOwner' = r
          /\ UNCHANGED targetLockOwner
       ELSE
          /\ targetLockOwner[tgt] = "none"
          /\ targetLockOwner' = [targetLockOwner EXCEPT ![tgt] = r]
          /\ UNCHANGED idemLockOwner
    /\ reqTarget' = [reqTarget EXCEPT ![r] = tgt]
    /\ reqPhase' = [reqPhase EXCEPT ![r] = "locked"]
    /\ UNCHANGED <<storedHash, idemStatus, crashUsed, effectsExecuted, conflictWitness>>

\* Lookup `idempotency_keys` under lock: miss -> proceed, committed match -> replay,
\* in_progress match -> retry-later (no second effect), mismatch -> 409.
CheckIdemTable(r) ==
    /\ reqPhase[r] = "locked"
    /\ LET tgt == reqTarget[r] IN
       IF storedHash = "none" THEN
          /\ reqPhase' = [reqPhase EXCEPT ![r] = "checked_miss"]
          /\ UNCHANGED <<idemLockOwner, targetLockOwner, conflictWitness>>
       ELSE IF storedHash # tgt THEN
          /\ reqPhase' = [reqPhase EXCEPT ![r] = "done_409"]
          /\ conflictWitness' = TRUE
          /\ ReleaseLock(r)
       ELSE IF idemStatus = "committed" THEN
          /\ reqPhase' = [reqPhase EXCEPT ![r] = "done_replay"]
          /\ ReleaseLock(r)
          /\ UNCHANGED conflictWitness
       ELSE
          /\ reqPhase' = [reqPhase EXCEPT ![r] = "done_in_progress"]
          /\ ReleaseLock(r)
          /\ UNCHANGED conflictWitness
    /\ UNCHANGED <<reqTarget, storedHash, idemStatus, crashUsed, effectsExecuted>>

\* Persist durable `in_progress` lease row (when `InFlightLeaseFence`) and execute side effect.
ExecuteSideEffect(r) ==
    /\ reqPhase[r] = "checked_miss"
    /\ effectsExecuted < Cardinality(Requests)
    /\ effectsExecuted' = effectsExecuted + 1
    /\ reqPhase' = [reqPhase EXCEPT ![r] = "effect_done"]
    /\ IF InFlightLeaseFence THEN
          /\ storedHash' = IF storedHash = "none" THEN reqTarget[r] ELSE storedHash
          /\ idemStatus' = IF idemStatus = "none" THEN "in_progress" ELSE idemStatus
       ELSE
          UNCHANGED <<storedHash, idemStatus>>
    /\ UNCHANGED <<reqTarget, idemLockOwner, targetLockOwner, crashUsed, conflictWitness>>

\* Handler crashes/times out between `ExecuteSideEffect` and `StoreAndCommit`, releasing session lock.
CrashBeforeStore(r) ==
    /\ reqPhase[r] = "effect_done"
    /\ ~crashUsed
    /\ crashUsed' = TRUE
    /\ reqPhase' = [reqPhase EXCEPT ![r] = "crashed"]
    /\ ReleaseLock(r)
    /\ UNCHANGED <<reqTarget, storedHash, idemStatus, effectsExecuted, conflictWitness>>

\* Store response in `idempotency_keys` (`status = 'committed'`) and release lock.
StoreAndCommit(r) ==
    /\ reqPhase[r] = "effect_done"
    /\ storedHash' = IF storedHash = "none" THEN reqTarget[r] ELSE storedHash
    /\ idemStatus' = "committed"
    /\ reqPhase' = [reqPhase EXCEPT ![r] = "done_ok"]
    /\ ReleaseLock(r)
    /\ UNCHANGED <<reqTarget, crashUsed, effectsExecuted, conflictWitness>>

\* Lease-expiry reconciliation finalizes an orphaned `in_progress` row after confirming the effect.
ReconcileExpiredLease ==
    /\ idemStatus = "in_progress"
    /\ idemLockOwner = "none"
    /\ \A r \in Requests : reqPhase[r] # "effect_done"
    /\ idemStatus' = "committed"
    /\ UNCHANGED <<reqPhase, reqTarget, idemLockOwner, targetLockOwner,
                   storedHash, crashUsed, effectsExecuted, conflictWitness>>

TerminalDone ==
    /\ \A r \in Requests : reqPhase[r] \in TerminalPhases
    /\ UNCHANGED vars

Next ==
    \/ \E r \in Requests, t \in Targets : PickTargetAndAcquireLock(r, t)
    \/ \E r \in Requests :
        CheckIdemTable(r) \/ ExecuteSideEffect(r) \/ CrashBeforeStore(r) \/ StoreAndCommit(r)
    \/ ReconcileExpiredLease
    \/ TerminalDone

Fairness ==
    /\ WF_vars(ReconcileExpiredLease)
    /\ \A r \in Requests :
        /\ WF_vars(CheckIdemTable(r))
        /\ WF_vars(ExecuteSideEffect(r))
        /\ WF_vars(StoreAndCommit(r))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety 1 (CE-C2): At most one side effect executes for a given Idempotency-Key.
AtMostOneSideEffectPerKey == effectsExecuted <= 1

\* Safety 2 (CE-C2): A request whose target differs from storedHash never returns done_ok or done_replay.
ConflictNeverReturnsOk ==
    \A r \in Requests :
        (storedHash # "none" /\ reqTarget[r] # storedHash) =>
            reqPhase[r] \notin {"done_ok", "done_replay"}

\* Liveness: Every request that acquired a lock eventually terminates cleanly.
EventualCompletion ==
    \A r \in Requests :
        [](reqPhase[r] = "locked" => <>(reqPhase[r] \in TerminalPhases))

\* Non-vacuity witness (refuted by TLC in tlc-non-vacuous):
NotWitnessConflictDetected == ~conflictWitness
===============================================================================
