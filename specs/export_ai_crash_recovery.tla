----------------------- MODULE export_ai_crash_recovery -----------------------
(*
 * Crash-while-running, graceful-shutdown, and dead-letter recovery for
 * `PhotoExporter` (`photo_exporter.rs`: `EXP_CLAIM_Q`), `AdminExporter`
 * (`admin_exporter.rs`), `AITaskService` (`ai_task.rs`), and `QueueClient`
 * (`worker.rs`: `recover_stale`, `release_on_shutdown`).
 *
 * Regression toggles (when FALSE):
 *   - `AllowRunningReclaim`: reproduces CE-E1 (claim omits `'running'`/`'uploading'` -> stuck row).
 *   - `SafeShutdownAttempts`: reproduces CE-E1 (`release_on_shutdown` decrements `attempts` to 0).
 *   - `FailDomainRowOnDeadLetter`: reproduces F-01 (`recover_stale` dead-letters job without
 *     marking `photo_exports_hot` / `admin_exports_hot` / `ai_tasks_hot` row `'failed'`).
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,                  \* e.g. {"w1", "w2"}
    MaxAttempts,              \* e.g. 2 (initial per-job limit before shutdown bumps)
    MaxFaults,                \* e.g. 2 (allows crash-crash dead-letter AND shutdown recovery)
    AllowRunningReclaim,      \* FALSE reproduces CE-E1 export reclaim bug
    SafeShutdownAttempts,     \* FALSE reproduces CE-E1 release_on_shutdown attempts bug
    FailDomainRowOnDeadLetter \* FALSE reproduces F-01 stuck running/uploading row on dead-letter

JobStates         == {"pending", "running", "completed", "dead_letter"}
RowStates         == {"pending", "running", "uploading", "completed", "failed"}
InFlightRowStates == {"running", "uploading"}
WPhases           == {"idle", "claimed_job", "claimed_row", "skipped_row", "work_done"}
MaxAttemptsCap    == MaxAttempts + MaxFaults \* abstracts `LEAST(max_attempts + 1, 32767)` in worker.rs

VARIABLES
    jobState,         \* JobStates
    attempts,         \* 0..MaxAttemptsCap
    maxAttempts,      \* MaxAttempts..MaxAttemptsCap (bumped on graceful shutdown)
    leaseExpired,     \* BOOLEAN
    rowStatus,        \* RowStates (photo_exports_hot / admin_exports_hot / ai_tasks_hot)
    faultsUsed,       \* 0..MaxFaults
    wPhase,           \* [Workers -> WPhases]
    wAttemptsSnap,    \* [Workers -> 0..MaxAttemptsCap]
    recoveredWitness  \* BOOLEAN (non-vacuity witness: crash/shutdown recovery completed cleanly)

vars == <<
    jobState, attempts, maxAttempts, leaseExpired, rowStatus, faultsUsed,
    wPhase, wAttemptsSnap, recoveredWitness
>>

TypeOK ==
    /\ jobState \in JobStates
    /\ attempts \in 0..MaxAttemptsCap
    /\ maxAttempts \in MaxAttempts..MaxAttemptsCap
    /\ leaseExpired \in BOOLEAN
    /\ rowStatus \in RowStates
    /\ faultsUsed \in 0..MaxFaults
    /\ wPhase \in [Workers -> WPhases]
    /\ wAttemptsSnap \in [Workers -> 0..MaxAttemptsCap]
    /\ recoveredWitness \in BOOLEAN

Init ==
    /\ jobState = "pending"
    /\ attempts = 0
    /\ maxAttempts = MaxAttempts
    /\ leaseExpired = FALSE
    /\ rowStatus = "pending"
    /\ faultsUsed = 0
    /\ wPhase = [w \in Workers |-> "idle"]
    /\ wAttemptsSnap = [w \in Workers |-> 0]
    /\ recoveredWitness = FALSE

ClaimJob(w) ==
    /\ wPhase[w] = "idle"
    /\ jobState = "pending"
    /\ attempts < maxAttempts
    /\ jobState' = "running"
    /\ attempts' = attempts + 1
    /\ leaseExpired' = FALSE
    /\ wPhase' = [wPhase EXCEPT ![w] = "claimed_job"]
    /\ wAttemptsSnap' = [wAttemptsSnap EXCEPT ![w] = attempts + 1]
    /\ UNCHANGED <<maxAttempts, rowStatus, faultsUsed, recoveredWitness>>

\* Handler tries to claim the domain row (`EXP_CLAIM_Q` includes `'running'` and `'uploading'`).
ClaimDomainRow(w) ==
    /\ wPhase[w] = "claimed_job"
    /\ LET canReclaimRunning ==
               AllowRunningReclaim /\ (SafeShutdownAttempts \/ wAttemptsSnap[w] > 1)
           claimable ==
               rowStatus \in {"pending", "failed"} \/ (rowStatus \in InFlightRowStates /\ canReclaimRunning)
       IN
       IF claimable THEN
          /\ rowStatus' = "running"
          /\ wPhase' = [wPhase EXCEPT ![w] = "claimed_row"]
          /\ UNCHANGED <<jobState, attempts, maxAttempts, leaseExpired, faultsUsed, wAttemptsSnap, recoveredWitness>>
       ELSE
          \* Handler observed `claimed == 0` and returned Ok(()).
          /\ wPhase' = [wPhase EXCEPT ![w] = "skipped_row"]
          /\ UNCHANGED <<jobState, attempts, maxAttempts, leaseExpired, rowStatus, faultsUsed, wAttemptsSnap, recoveredWitness>>

\* `photo_exports_hot` transitions from `'running'` to `'uploading'` while streaming archive (`0002`).
BeginUpload(w) ==
    /\ wPhase[w] = "claimed_row"
    /\ rowStatus = "running"
    /\ rowStatus' = "uploading"
    /\ UNCHANGED <<jobState, attempts, maxAttempts, leaseExpired, faultsUsed,
                   wPhase, wAttemptsSnap, recoveredWitness>>

\* Worker finishes export/AI work and marks domain row completed.
FinishDomainWork(w) ==
    /\ wPhase[w] = "claimed_row"
    /\ rowStatus' = "completed"
    /\ wPhase' = [wPhase EXCEPT ![w] = "work_done"]
    /\ recoveredWitness' = (recoveredWitness \/ (faultsUsed > 0))
    /\ UNCHANGED <<jobState, attempts, maxAttempts, leaseExpired, faultsUsed, wAttemptsSnap>>

\* Worker calls `complete_with_token` (after real work or after skipped_row Ok(())).
CompleteJob(w) ==
    /\ wPhase[w] \in {"work_done", "skipped_row"}
    /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
    /\ wAttemptsSnap' = [wAttemptsSnap EXCEPT ![w] = 0]
    /\ IF jobState = "running" /\ ~leaseExpired THEN
          /\ jobState' = "completed"
          /\ leaseExpired' = FALSE
       ELSE UNCHANGED <<jobState, leaseExpired>>
    /\ UNCHANGED <<attempts, maxAttempts, rowStatus, faultsUsed, recoveredWitness>>

\* Hard crash while `rowStatus \in {"running", "uploading"}` -> lease expires -> RecoverStale.
CrashWhileRunning(w) ==
    /\ wPhase[w] = "claimed_row"
    /\ faultsUsed < MaxFaults
    /\ faultsUsed' = faultsUsed + 1
    /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
    /\ wAttemptsSnap' = [wAttemptsSnap EXCEPT ![w] = 0]
    /\ leaseExpired' = TRUE
    /\ UNCHANGED <<jobState, attempts, maxAttempts, rowStatus, recoveredWitness>>

\* Graceful shutdown (`worker.rs` `release_on_shutdown`) while `rowStatus \in {"running", "uploading"}`:
\* When `SafeShutdownAttempts = TRUE`, keeps `attempts` monotonic and bumps `maxAttempts`
\* (capped at 32767 in `worker.rs`, abstracted by `MaxAttemptsCap`).
ReleaseOnShutdown(w) ==
    /\ wPhase[w] = "claimed_row"
    /\ faultsUsed < MaxFaults
    /\ faultsUsed' = faultsUsed + 1
    /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
    /\ wAttemptsSnap' = [wAttemptsSnap EXCEPT ![w] = 0]
    /\ jobState' = "pending"
    /\ leaseExpired' = FALSE
    /\ IF SafeShutdownAttempts THEN
          /\ attempts' = attempts
          /\ maxAttempts' = IF maxAttempts < MaxAttemptsCap THEN maxAttempts + 1 ELSE maxAttempts
       ELSE
          /\ attempts' = IF attempts > 0 THEN attempts - 1 ELSE 0
          /\ maxAttempts' = maxAttempts
    /\ UNCHANGED <<rowStatus, recoveredWitness>>

RecoverStale ==
    /\ jobState = "running"
    /\ leaseExpired
    /\ \A w \in Workers : wPhase[w] = "idle"
    /\ IF attempts >= maxAttempts THEN
          /\ jobState' = "dead_letter"
          /\ rowStatus' = IF FailDomainRowOnDeadLetter /\ rowStatus \in InFlightRowStates
                          THEN "failed"
                          ELSE rowStatus
       ELSE
          /\ jobState' = "pending"
          /\ UNCHANGED rowStatus
    /\ leaseExpired' = FALSE
    /\ UNCHANGED <<attempts, maxAttempts, faultsUsed, wPhase, wAttemptsSnap, recoveredWitness>>

TerminalDone ==
    /\ jobState \in {"completed", "dead_letter"}
    /\ \A w \in Workers : wPhase[w] = "idle"
    /\ UNCHANGED vars

Next ==
    \/ RecoverStale
    \/ \E w \in Workers :
        \/ ClaimJob(w)
        \/ ClaimDomainRow(w)
        \/ BeginUpload(w)
        \/ FinishDomainWork(w)
        \/ CompleteJob(w)
        \/ CrashWhileRunning(w)
        \/ ReleaseOnShutdown(w)
    \/ TerminalDone

Fairness ==
    /\ WF_vars(RecoverStale)
    /\ \A w \in Workers :
        /\ WF_vars(ClaimJob(w))
        /\ WF_vars(ClaimDomainRow(w))
        /\ WF_vars(FinishDomainWork(w))
        /\ WF_vars(CompleteJob(w))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety (CE-E1 & F-01): Terminal job never leaves domain row stuck in running/uploading.
NoCompletedJobWithStuckRunningRow ==
    /\ (jobState = "completed") => (rowStatus = "completed")
    /\ (jobState = "dead_letter") => (rowStatus \in {"completed", "failed"})

\* Liveness (CE-E1 & F-01): Every export/AI row eventually reaches a terminal state.
EventualRowTerminal ==
    <>(rowStatus \in {"completed", "failed"} /\ jobState \in {"completed", "dead_letter"})

\* Non-vacuity witness (refuted by TLC in tlc-non-vacuous):
NotWitnessCrashRecovered == ~recoveredWitness
===============================================================================
