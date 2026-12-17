------------------------- MODULE idempotent_job_effects -------------------------
(*
 * At-least-once `FOR UPDATE SKIP LOCKED` job delivery with DB-transactional
 * crash-window fencing (`job_effect_ledger`, 30-day TTL via `cleanup_expired_ledgers`)
 * and active-queue deduplication (`idx_jobs_active_idempotency_key`), covering
 * `worker.rs` (`QueueClient::{claim_next, complete_with_token, recover_stale}`)
 * and internal DB effects (e.g. `ai_task.rs` `ai_enhance` photo row, `moderation.rs`
 * violations, `rehandle.rs`).
 * Scope note: `job_effect_ledger` guards internal DB effects only. Non-atomic external
 * email/SMS delivery (`verify_codes`) is modeled in `specs/verify_code_dispatch.tla`
 * and is at-least-once across crash-after-provider-accept (`providerAccepts <= MaxAttempts`),
 * not at-most-once; external AI API calls and `tags`/`description` jobs are also unledgered.
 * Toggle (when FALSE): `FencingEnabled` reproduces duplicate DB side effects (`AtMostOnceEffect`).
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,        \* e.g. {"w1", "w2"}
    MaxAttempts,    \* e.g. 2
    MaxEnqueues,    \* e.g. 2 (initial enqueue + 1 duplicate enqueue(idempotency_key))
    FencingEnabled  \* FALSE reproduces unfenced duplicate DB effect

JobStatuses  == {"pending", "running", "completed", "dead_letter"}
WorkerPhases == {"idle", "claimed", "effect_applied"}

VARIABLES
    jobStatus,      \* JobStatuses
    attempts,       \* 0..MaxAttempts
    leaseToken,     \* 0..(MaxAttempts * MaxEnqueues + 1)
    leaseExpired,   \* BOOLEAN
    nextToken,      \* 1..(MaxAttempts * MaxEnqueues + 2)
    workerPhase,    \* [Workers -> WorkerPhases]
    workerToken,    \* [Workers -> 0..(MaxAttempts * MaxEnqueues + 1)]
    ledgerRecorded, \* BOOLEAN (`job_effect_ledger` unique row present)
    effect_count,   \* 0..(MaxAttempts * MaxEnqueues + 1) (internal DB side effects committed)
    enqueueCount    \* 1..MaxEnqueues

vars == <<
    jobStatus, attempts, leaseToken, leaseExpired, nextToken,
    workerPhase, workerToken, ledgerRecorded, effect_count, enqueueCount
>>

MaxToken == MaxAttempts * MaxEnqueues + 1

TypeOK ==
    /\ jobStatus \in JobStatuses
    /\ attempts \in 0..MaxAttempts
    /\ leaseToken \in 0..MaxToken
    /\ leaseExpired \in BOOLEAN
    /\ nextToken \in 1..(MaxToken + 1)
    /\ workerPhase \in [Workers -> WorkerPhases]
    /\ workerToken \in [Workers -> 0..MaxToken]
    /\ ledgerRecorded \in BOOLEAN
    /\ effect_count \in 0..MaxToken
    /\ enqueueCount \in 1..MaxEnqueues

Init ==
    /\ jobStatus = "pending"
    /\ attempts = 0
    /\ leaseToken = 0
    /\ leaseExpired = FALSE
    /\ nextToken = 1
    /\ workerPhase = [w \in Workers |-> "idle"]
    /\ workerToken = [w \in Workers |-> 0]
    /\ ledgerRecorded = FALSE
    /\ effect_count = 0
    /\ enqueueCount = 1

\* Duplicate enqueue(idempotency_key):
\* - While active (pending/running): `idx_jobs_active_idempotency_key` hits ON CONFLICT DO NOTHING.
\* - After completion (row deleted): late retry inserts a fresh pending row; `job_effect_ledger`
\*   suppresses a second internal DB effect (within the 30-day ledger TTL).
DuplicateEnqueue ==
    /\ enqueueCount < MaxEnqueues
    /\ enqueueCount' = enqueueCount + 1
    /\ IF jobStatus \in {"pending", "running"}
       THEN UNCHANGED <<jobStatus, attempts, leaseToken, leaseExpired, nextToken,
                        workerPhase, workerToken, ledgerRecorded, effect_count>>
       ELSE /\ jobStatus = "completed"
            /\ jobStatus' = "pending"
            /\ attempts' = 0
            /\ leaseToken' = 0
            /\ leaseExpired' = FALSE
            /\ UNCHANGED <<nextToken, workerPhase, workerToken, ledgerRecorded, effect_count>>

\* `FOR UPDATE SKIP LOCKED` claim by an idle worker.
ClaimNext(w) ==
    /\ workerPhase[w] = "idle"
    /\ jobStatus = "pending"
    /\ attempts < MaxAttempts
    /\ nextToken <= MaxToken
    /\ jobStatus' = "running"
    /\ attempts' = attempts + 1
    /\ leaseToken' = nextToken
    /\ leaseExpired' = FALSE
    /\ nextToken' = nextToken + 1
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "claimed"]
    /\ workerToken' = [workerToken EXCEPT ![w] = nextToken]
    /\ UNCHANGED <<ledgerRecorded, effect_count, enqueueCount>>

\* Execute internal DB side effect (e.g. insert violation or `ai_enhance` photo row).
\* When `FencingEnabled = TRUE`, atomically inserts into `job_effect_ledger` in the same tx.
\* When `FencingEnabled = FALSE`, executes unconditionally without ledger check.
ApplySideEffect(w) ==
    /\ workerPhase[w] = "claimed"
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "effect_applied"]
    /\ IF FencingEnabled
       THEN IF ~ledgerRecorded
            THEN /\ ledgerRecorded' = TRUE
                 /\ effect_count' = effect_count + 1
            ELSE UNCHANGED <<ledgerRecorded, effect_count>>
       ELSE /\ effect_count < MaxToken
            /\ effect_count' = effect_count + 1
            /\ UNCHANGED ledgerRecorded
    /\ UNCHANGED <<jobStatus, attempts, leaseToken, leaseExpired, nextToken,
                   workerToken, enqueueCount>>

\* Worker crashes before or right after `ApplySideEffect` prior to `complete_with_token`.
CrashWorker(w) ==
    /\ workerPhase[w] \in {"claimed", "effect_applied"}
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
    /\ workerToken' = [workerToken EXCEPT ![w] = 0]
    /\ UNCHANGED <<jobStatus, attempts, leaseToken, leaseExpired, nextToken,
                   ledgerRecorded, effect_count, enqueueCount>>

\* Running job's lease expires while worker is crashed or stalled.
LeaseExpires ==
    /\ jobStatus = "running"
    /\ ~leaseExpired
    /\ leaseExpired' = TRUE
    /\ UNCHANGED <<jobStatus, attempts, leaseToken, nextToken, workerPhase,
                   workerToken, ledgerRecorded, effect_count, enqueueCount>>

\* Background `recover_stale` dead-letters exhausted jobs or resets to pending.
RecoverStale ==
    /\ jobStatus = "running"
    /\ leaseExpired
    /\ IF attempts >= MaxAttempts
       THEN jobStatus' = "dead_letter"
       ELSE jobStatus' = "pending"
    /\ leaseToken' = 0
    /\ leaseExpired' = FALSE
    /\ UNCHANGED <<attempts, nextToken, workerPhase, workerToken,
                   ledgerRecorded, effect_count, enqueueCount>>

\* Fenced `complete_with_token`: completes iff `leaseToken` still matches `workerToken[w]`.
CompleteWithToken(w) ==
    /\ workerPhase[w] = "effect_applied"
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
    /\ workerToken' = [workerToken EXCEPT ![w] = 0]
    /\ IF jobStatus = "running" /\ leaseToken = workerToken[w]
       THEN /\ jobStatus' = "completed"
            /\ leaseToken' = 0
            /\ leaseExpired' = FALSE
       ELSE UNCHANGED <<jobStatus, leaseToken, leaseExpired>>
    /\ UNCHANGED <<attempts, nextToken, ledgerRecorded, effect_count, enqueueCount>>

TerminalDone ==
    /\ jobStatus \in {"completed", "dead_letter"}
    /\ \A w \in Workers : workerPhase[w] = "idle"
    /\ UNCHANGED vars

Next ==
    \/ DuplicateEnqueue
    \/ LeaseExpires
    \/ RecoverStale
    \/ \E w \in Workers :
        \/ ClaimNext(w)
        \/ ApplySideEffect(w)
        \/ CrashWorker(w)
        \/ CompleteWithToken(w)
    \/ TerminalDone

Fairness ==
    /\ WF_vars(LeaseExpires)
    /\ WF_vars(RecoverStale)
    /\ \A w \in Workers :
        /\ WF_vars(ClaimNext(w))
        /\ WF_vars(ApplySideEffect(w))
        /\ WF_vars(CompleteWithToken(w))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety 1: Ledgered internal DB side effect executes at most once within the ledger TTL.
AtMostOnceEffect == effect_count <= 1

\* Safety 2: Ledger parity — whenever fencing is enabled, `effect_count = 1` iff `ledgerRecorded`.
LedgerParity ==
    FencingEnabled => (
        /\ (effect_count = 1) <=> ledgerRecorded
        /\ (jobStatus = "completed") => (effect_count = 1)
    )

\* Safety 3: At most one worker holds the active matching lease token.
AtMostOneLeaseHolder ==
    Cardinality({w \in Workers : workerToken[w] # 0 /\ workerToken[w] = leaseToken}) <= 1

\* Safety 4: Attempts never exceed MaxAttempts.
AttemptsBounded == attempts <= MaxAttempts

\* Liveness: Every enqueued job eventually resolves with all workers idle.
EventualCompletion ==
    <>(jobStatus \in {"completed", "dead_letter"} /\ \A w \in Workers : workerPhase[w] = "idle")

\* Non-vacuity witness (refuted by TLC in tlc-non-vacuous):
NotWitnessDuplicateFenced == ~(ledgerRecorded /\ enqueueCount = MaxEnqueues /\ jobStatus = "completed")
===============================================================================
