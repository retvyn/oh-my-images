------------------------- MODULE worker_lease_fencing -------------------------
(*
 * Worker lease fencing and dead-letter task synchronization (`crates/omi-core/src/worker.rs`:
 * `QueueClient::{claim_next, complete_with_token, fail, recover_stale}`, `spawn_renew`).
 * Toggles (when FALSE): `FailTaskOnDeadLetter` (F-01), `CancelOnRenewalError` (renewal timeout).
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,              \* Set of worker IDs (e.g., {"w1", "w2"})
    MaxAttempts,          \* Max execution attempts before dead-letter (e.g., 2)
    FailTaskOnDeadLetter, \* FALSE reproduces F-01 (dead-letter leaves taskState running)
    CancelOnRenewalError  \* FALSE reproduces stale worker running effect after renewal error past deadline

JobStates == {"pending", "running", "completed", "dead_letter"}
TaskStates == {"pending", "running", "completed", "failed"}

VARIABLES
    jobState,               \* JobStates
    attempts,               \* 0..MaxAttempts
    leaseToken,             \* 0..(MaxAttempts + 1) (0 = unlocked)
    leaseExpired,           \* BOOLEAN
    nextToken,              \* 1..(MaxAttempts + 2)
    workerToken,            \* [Workers -> 0..(MaxAttempts + 1)] (0 = idle)
    workerExecutedEffect,   \* [Workers -> BOOLEAN] (this claim passed effect-ledger step)
    taskState,              \* TaskStates (mirrors ai_tasks_hot / photo_exports_hot / admin_exports_hot)
    effectLedgerRecorded,   \* BOOLEAN (mirrors job_effect_ledger unique row for this job key)
    sideEffectCount,        \* 0..2 (counts external/DB side effects executed)
    activeJobsForKey,       \* 0..1 (mirrors partial unique idx_jobs_active_idempotency_key)
    completedCount          \* 0..1 (times job committed completion)

vars == <<
    jobState, attempts, leaseToken, leaseExpired, nextToken,
    workerToken, workerExecutedEffect, taskState,
    effectLedgerRecorded, sideEffectCount, activeJobsForKey, completedCount
>>

TypeOK ==
    /\ jobState \in JobStates
    /\ attempts \in 0..MaxAttempts
    /\ leaseToken \in 0..(MaxAttempts + 1)
    /\ leaseExpired \in BOOLEAN
    /\ nextToken \in 1..(MaxAttempts + 2)
    /\ workerToken \in [Workers -> 0..(MaxAttempts + 1)]
    /\ workerExecutedEffect \in [Workers -> BOOLEAN]
    /\ taskState \in TaskStates
    /\ effectLedgerRecorded \in BOOLEAN
    /\ sideEffectCount \in 0..2
    /\ activeJobsForKey \in 0..1
    /\ completedCount \in 0..1

Init ==
    /\ jobState = "pending"
    /\ attempts = 0
    /\ leaseToken = 0
    /\ leaseExpired = FALSE
    /\ nextToken = 1
    /\ workerToken = [w \in Workers |-> 0]
    /\ workerExecutedEffect = [w \in Workers |-> FALSE]
    /\ taskState = "pending"
    /\ effectLedgerRecorded = FALSE
    /\ sideEffectCount = 0
    /\ activeJobsForKey = 1
    /\ completedCount = 0

\* Duplicate enqueue while active hits `idx_jobs_active_idempotency_key` ON CONFLICT DO NOTHING.
DuplicateEnqueueWithKey ==
    /\ jobState \in {"pending", "running"}
    /\ activeJobsForKey = 1
    /\ UNCHANGED vars

\* `claim_next` strictly guards `attempts < MaxAttempts` (note: `release_on_shutdown` `max_attempts`
\* bump capped at 32767 is modeled in `specs/export_ai_crash_recovery.tla`).
ClaimNext(w) ==
    /\ workerToken[w] = 0
    /\ jobState = "pending"
    /\ attempts < MaxAttempts
    /\ nextToken <= MaxAttempts + 1
    /\ jobState' = "running"
    /\ attempts' = attempts + 1
    /\ leaseToken' = nextToken
    /\ leaseExpired' = FALSE
    /\ nextToken' = nextToken + 1
    /\ workerToken' = [workerToken EXCEPT ![w] = nextToken]
    /\ workerExecutedEffect' = [workerExecutedEffect EXCEPT ![w] = FALSE]
    /\ taskState' = IF taskState \in {"pending", "running", "failed"} THEN "running" ELSE taskState
    /\ UNCHANGED <<effectLedgerRecorded, sideEffectCount, activeJobsForKey, completedCount>>

\* `job_effect_ledger` guard: executes idempotent DB side effect at most once per key.
ExecuteSideEffect(w) ==
    /\ workerToken[w] # 0
    /\ ~workerExecutedEffect[w]
    /\ workerExecutedEffect' = [workerExecutedEffect EXCEPT ![w] = TRUE]
    /\ IF ~effectLedgerRecorded
       THEN /\ effectLedgerRecorded' = TRUE
            /\ sideEffectCount' = sideEffectCount + 1
       ELSE UNCHANGED <<effectLedgerRecorded, sideEffectCount>>
    /\ UNCHANGED <<jobState, attempts, leaseToken, leaseExpired, nextToken,
                   workerToken, taskState, activeJobsForKey, completedCount>>

\* Lease expires while worker stalls or crashes (including after ExecuteSideEffect).
LeaseExpires ==
    /\ jobState = "running"
    /\ ~leaseExpired
    /\ leaseExpired' = TRUE
    /\ UNCHANGED <<jobState, attempts, leaseToken, nextToken, workerToken, workerExecutedEffect,
                   taskState, effectLedgerRecorded, sideEffectCount, activeJobsForKey, completedCount>>

\* `spawn_renew` hits repeated DB error/timeout past lease deadline:
\* when `CancelOnRenewalError = TRUE`, cancels the worker before an un-ledgered effect executes;
\* when `FALSE`, stale worker continues executing past lease expiry without ledger fence.
RenewErrorPastDeadline(w) ==
    /\ workerToken[w] # 0
    /\ ~workerExecutedEffect[w]
    /\ (leaseExpired \/ leaseToken # workerToken[w])
    /\ IF CancelOnRenewalError
       THEN /\ workerToken' = [workerToken EXCEPT ![w] = 0]
            /\ UNCHANGED <<workerExecutedEffect, effectLedgerRecorded, sideEffectCount>>
       ELSE /\ sideEffectCount < 2
            /\ workerExecutedEffect' = [workerExecutedEffect EXCEPT ![w] = TRUE]
            /\ sideEffectCount' = sideEffectCount + 1
            /\ UNCHANGED <<workerToken, effectLedgerRecorded>>
    /\ UNCHANGED <<jobState, attempts, leaseToken, leaseExpired, nextToken,
                   taskState, activeJobsForKey, completedCount>>

\* Worker crashes without completing (before or after ExecuteSideEffect).
WorkerCrash(w) ==
    /\ workerToken[w] # 0
    /\ workerToken' = [workerToken EXCEPT ![w] = 0]
    /\ workerExecutedEffect' = [workerExecutedEffect EXCEPT ![w] = FALSE]
    /\ UNCHANGED <<jobState, attempts, leaseToken, leaseExpired, nextToken,
                   taskState, effectLedgerRecorded, sideEffectCount, activeJobsForKey, completedCount>>

\* `recover_stale`: dead-letters if `attempts >= MaxAttempts` (marking taskState failed iff
\* `FailTaskOnDeadLetter`); otherwise resets to pending with cleared lease token.
RecoverStale ==
    /\ jobState = "running"
    /\ leaseExpired
    /\ IF attempts >= MaxAttempts
       THEN /\ jobState' = "dead_letter"
            /\ activeJobsForKey' = 0
            /\ taskState' = IF taskState = "completed" THEN "completed"
                            ELSE IF FailTaskOnDeadLetter THEN "failed"
                            ELSE taskState
       ELSE /\ jobState' = "pending"
            /\ UNCHANGED <<taskState, activeJobsForKey>>
    /\ leaseToken' = 0
    /\ leaseExpired' = FALSE
    /\ UNCHANGED <<attempts, nextToken, workerToken, workerExecutedEffect,
                   effectLedgerRecorded, sideEffectCount, completedCount>>

\* Fenced `complete_with_token`: commits iff effect ran and token still matches active leaseToken.
CompleteWithToken(w) ==
    /\ workerToken[w] # 0
    /\ workerExecutedEffect[w]
    /\ workerToken' = [workerToken EXCEPT ![w] = 0]
    /\ workerExecutedEffect' = [workerExecutedEffect EXCEPT ![w] = FALSE]
    /\ IF jobState = "running" /\ leaseToken = workerToken[w]
       THEN /\ jobState' = "completed"
            /\ leaseToken' = 0
            /\ leaseExpired' = FALSE
            /\ taskState' = "completed"
            /\ activeJobsForKey' = 0
            /\ completedCount' = completedCount + 1
       ELSE UNCHANGED <<jobState, leaseToken, leaseExpired, taskState, activeJobsForKey, completedCount>>
    /\ UNCHANGED <<attempts, nextToken, effectLedgerRecorded, sideEffectCount>>

\* Fenced `fail`: reschedules or dead-letters iff token matches active leaseToken.
FailWithToken(w) ==
    /\ workerToken[w] # 0
    /\ workerToken' = [workerToken EXCEPT ![w] = 0]
    /\ workerExecutedEffect' = [workerExecutedEffect EXCEPT ![w] = FALSE]
    /\ IF jobState = "running" /\ leaseToken = workerToken[w]
       THEN /\ IF attempts >= MaxAttempts
               THEN /\ jobState' = "dead_letter"
                    /\ taskState' = IF FailTaskOnDeadLetter THEN "failed" ELSE taskState
                    /\ activeJobsForKey' = 0
               ELSE /\ jobState' = "pending"
                    /\ taskState' = "failed"
                    /\ UNCHANGED activeJobsForKey
            /\ leaseToken' = 0
            /\ leaseExpired' = FALSE
       ELSE UNCHANGED <<jobState, leaseToken, leaseExpired, taskState, activeJobsForKey>>
    /\ UNCHANGED <<attempts, nextToken, effectLedgerRecorded, sideEffectCount, completedCount>>

TerminalDone ==
    /\ jobState \in {"completed", "dead_letter"}
    /\ \A w \in Workers : workerToken[w] = 0
    /\ UNCHANGED vars

Next ==
    \/ DuplicateEnqueueWithKey
    \/ LeaseExpires
    \/ RecoverStale
    \/ \E w \in Workers :
        \/ ClaimNext(w)
        \/ ExecuteSideEffect(w)
        \/ RenewErrorPastDeadline(w)
        \/ WorkerCrash(w)
        \/ CompleteWithToken(w)
        \/ FailWithToken(w)
    \/ TerminalDone

Fairness ==
    /\ WF_vars(LeaseExpires)
    /\ WF_vars(RecoverStale)
    /\ \A w \in Workers :
        /\ WF_vars(ClaimNext(w))
        /\ WF_vars(ExecuteSideEffect(w))
        /\ WF_vars(CompleteWithToken(w))

Spec == Init /\ [][Next]_vars /\ Fairness

AttemptsBounded == attempts <= MaxAttempts

AtMostOneLeaseHolder ==
    Cardinality({w \in Workers : workerToken[w] # 0 /\ workerToken[w] = leaseToken}) <= 1

CompletionConsistency ==
    /\ completedCount <= 1
    /\ (jobState = "completed") <=> (taskState = "completed" /\ completedCount = 1)
    /\ (jobState = "dead_letter") => (taskState = "failed" /\ leaseToken = 0)
    /\ (jobState \in {"pending", "running"}) <=> (activeJobsForKey = 1)

\* `job_effect_ledger` covers DB effects; un-ledgered effects past renewal error rely on cancellation.
AtMostOneSideEffect ==
    /\ sideEffectCount <= 1
    /\ (sideEffectCount = 1) <=> effectLedgerRecorded
    /\ (jobState = "completed") => (sideEffectCount = 1)

EventualResolution ==
    <>(jobState \in {"completed", "dead_letter"} /\ taskState \in {"completed", "failed"})

\* Non-vacuity witness (refuted by TLC in tlc-non-vacuous):
NotWitnessLeaseRecovered == ~(attempts = MaxAttempts /\ jobState = "completed")
===============================================================================
