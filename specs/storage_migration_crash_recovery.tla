-------------------- MODULE storage_migration_crash_recovery --------------------
(*
 * Crash recovery, concurrency exclusion, rollback safety, mid-migration upload
 * monotonicity, and terminal-status guarding for `0016` online storage migrations
 * (`crates/omi-svc-admin/src/delivery_ops.rs`: `DeliveryOpsService::step_migration`,
 * `reconcile_migration_changes`, `cleanup_committed_source`, `rollback_staged_blob`,
 * `safe_delete_unreferenced_key`, and `crates/omi-core/src/db.rs`:
 * `storage_migrations_progress_bounds`).
 *
 * Regression fault toggles (when FALSE, TLC MUST find a counterexample):
 *   - `EnforceMigrationLock`: disables per-migration advisory lock
 *     `omi:storage_migration:{id}` -> concurrent workers double-step & conflict.
 *   - `CheckDstRefBeforeRollbackDelete`: disables `safe_delete_unreferenced_key`
 *     reference check on target storage -> rollback deletes a live dst blob.
 *   - `MonotonicTotalBlobs`: disables `GREATEST(total_blobs, ...)` -> mid-migration
 *     upload violates `migrated_blobs + failed_blobs <= total_blobs`.
 *   - `ReconcileStagedOnResume`: disables `reconcile_migration_changes` -> crash
 *     after commit leaves `photo_file_changes` uncleaned / source object leaked,
 *     or pre-commit crash leaves stale `'staged'` rows on terminal migration.
 *   - `GuardTerminalStatusRunning`: drops `AND status = 'running'` on terminal
 *     UPDATE -> empty-batch finalizer overwrites `'cancelled'` / `'paused'`.
 *   - `GuardCleanBeforeComplete`: drops the `uncleaned_committed == 0` guard on
 *     empty-batch finalization -> transient source-delete failure during
 *     reconciliation allows premature `'completed'` with leaked source objects.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,                         \* e.g. {"w1", "w2"}
    InitBlob,                        \* e.g. "b1" (present before migration starts)
    MidBlob,                         \* e.g. "b2" (uploaded mid-migration)
    MaxFaults,                       \* e.g. 2 (allows pre-commit + post-commit crashes)
    EnforceMigrationLock,            \* FALSE -> concurrent step_migration race
    CheckDstRefBeforeRollbackDelete, \* FALSE -> rollback deletes live dst object
    MonotonicTotalBlobs,             \* FALSE -> migrated + failed exceeds total_blobs
    ReconcileStagedOnResume,         \* FALSE -> post-crash stale staged/uncleaned rows
    GuardTerminalStatusRunning,      \* FALSE -> empty-batch finish overwrites cancelled
    GuardCleanBeforeComplete         \* FALSE -> empty-batch finish ignores uncleaned committed rows

Blobs        == {InitBlob, MidBlob}
Storages     == {"src", "dst"}
MigStates    == {"running", "paused", "cancelled", "completed", "failed"}
ChangeStates == {"none", "staged", "committed", "cleaned", "rolled_back"}
WPhases      == {"idle", "reconciled", "staged_copied", "committed_tx", "finishing"}

VARIABLES
    presentBlobs,          \* SUBSET Blobs (InitBlob initially; MidBlob may arrive online)
    blobStorage,           \* [Blobs -> Storages]
    srcHas,                \* [Blobs -> BOOLEAN]
    dstHas,                \* [Blobs -> BOOLEAN]
    changeState,           \* [Blobs -> ChangeStates] (latest photo_file_changes state)
    migStatus,             \* MigStates
    wasCancelled,          \* BOOLEAN (latches once admin cancels)
    totalBlobs,            \* 0..3
    migratedBlobs,         \* 0..3
    failedBlobs,           \* 0..3
    lockHolder,            \* Workers \cup {"none"}
    wPhase,                \* [Workers -> WPhases]
    wBlob,                 \* [Workers -> Blobs \cup {"none"}]
    faultsUsed,            \* 0..MaxFaults
    pausesUsed,            \* 0..1 (bounds admin pause disturbances for liveness)
    extMoved,              \* BOOLEAN (bounds external concurrent move to 1)
    crashRecoveredWitness, \* BOOLEAN (non-vacuity: crashed & recovered to completed)
    midUploadWitness       \* BOOLEAN (non-vacuity: MidBlob uploaded & migrated)

vars == <<
    presentBlobs, blobStorage, srcHas, dstHas, changeState, migStatus,
    wasCancelled, totalBlobs, migratedBlobs, failedBlobs, lockHolder,
    wPhase, wBlob, faultsUsed, pausesUsed, extMoved, crashRecoveredWitness, midUploadWitness
>>

TypeOK ==
    /\ presentBlobs \subseteq Blobs
    /\ InitBlob \in presentBlobs
    /\ blobStorage \in [Blobs -> Storages]
    /\ srcHas \in [Blobs -> BOOLEAN]
    /\ dstHas \in [Blobs -> BOOLEAN]
    /\ changeState \in [Blobs -> ChangeStates]
    /\ migStatus \in MigStates
    /\ wasCancelled \in BOOLEAN
    /\ totalBlobs \in 0..4
    /\ migratedBlobs \in 0..4
    /\ failedBlobs \in 0..4
    /\ lockHolder \in Workers \cup {"none"}
    /\ wPhase \in [Workers -> WPhases]
    /\ wBlob \in [Workers -> Blobs \cup {"none"}]
    /\ faultsUsed \in 0..MaxFaults
    /\ pausesUsed \in 0..1
    /\ extMoved \in BOOLEAN
    /\ crashRecoveredWitness \in BOOLEAN
    /\ midUploadWitness \in BOOLEAN

Init ==
    /\ presentBlobs = {InitBlob}
    /\ blobStorage = [b \in Blobs |-> "src"]
    /\ srcHas = [b \in Blobs |-> (b = InitBlob)]
    /\ dstHas = [b \in Blobs |-> FALSE]
    /\ changeState = [b \in Blobs |-> "none"]
    /\ migStatus = "running"
    /\ wasCancelled = FALSE
    /\ totalBlobs = 1
    /\ migratedBlobs = 0
    /\ failedBlobs = 0
    /\ lockHolder = "none"
    /\ wPhase = [w \in Workers |-> "idle"]
    /\ wBlob = [w \in Workers |-> "none"]
    /\ faultsUsed = 0
    /\ pausesUsed = 0
    /\ extMoved = FALSE
    /\ crashRecoveredWitness = FALSE
    /\ midUploadWitness = FALSE

\* Helper: next total_blobs value matching `GREATEST(total_blobs, migrated + failed)`.
NextTotal(t, m, f) ==
    IF MonotonicTotalBlobs /\ (m + f > t) THEN m + f ELSE t

\* Online upload arrives on source storage while migration is still running.
MidMigrationUpload ==
    /\ MidBlob \notin presentBlobs
    /\ migStatus = "running"
    /\ presentBlobs' = presentBlobs \cup {MidBlob}
    /\ srcHas' = [srcHas EXCEPT ![MidBlob] = TRUE]
    /\ UNCHANGED <<blobStorage, dstHas, changeState, migStatus, wasCancelled,
                   totalBlobs, migratedBlobs, failedBlobs, lockHolder,
                   wPhase, wBlob, faultsUsed, pausesUsed, extMoved,
                   crashRecoveredWitness, midUploadWitness>>

\* External concurrent operation moves a blob onto dst (e.g. direct admin re-location)
\* while a migration worker has staged it, exercising the CAS conflict + rollback check.
ExternalMoveToDst(b) ==
    /\ ~extMoved
    /\ b \in presentBlobs
    /\ blobStorage[b] = "src"
    /\ \E w \in Workers : wPhase[w] = "staged_copied" /\ wBlob[w] = b
    /\ extMoved' = TRUE
    /\ dstHas' = [dstHas EXCEPT ![b] = TRUE]
    /\ blobStorage' = [blobStorage EXCEPT ![b] = "dst"]
    /\ UNCHANGED <<presentBlobs, srcHas, changeState, migStatus, wasCancelled,
                   totalBlobs, migratedBlobs, failedBlobs, lockHolder,
                   wPhase, wBlob, faultsUsed, pausesUsed, crashRecoveredWitness, midUploadWitness>>

\* Admin pauses or resumes or cancels migration (`set_migration_status`).
AdminPause ==
    /\ migStatus = "running"
    /\ pausesUsed < 1
    /\ pausesUsed' = pausesUsed + 1
    /\ migStatus' = "paused"
    /\ UNCHANGED <<presentBlobs, blobStorage, srcHas, dstHas, changeState,
                   wasCancelled, totalBlobs, migratedBlobs, failedBlobs,
                   lockHolder, wPhase, wBlob, faultsUsed, extMoved,
                   crashRecoveredWitness, midUploadWitness>>

AdminResume ==
    /\ migStatus = "paused"
    /\ migStatus' = "running"
    /\ UNCHANGED <<presentBlobs, blobStorage, srcHas, dstHas, changeState,
                   wasCancelled, totalBlobs, migratedBlobs, failedBlobs,
                   lockHolder, wPhase, wBlob, faultsUsed, pausesUsed, extMoved,
                   crashRecoveredWitness, midUploadWitness>>

AdminCancel ==
    /\ migStatus \in {"running", "paused"}
    /\ migStatus' = "cancelled"
    /\ wasCancelled' = TRUE
    /\ UNCHANGED <<presentBlobs, blobStorage, srcHas, dstHas, changeState,
                   totalBlobs, migratedBlobs, failedBlobs, lockHolder,
                   wPhase, wBlob, faultsUsed, pausesUsed, extMoved,
                   crashRecoveredWitness, midUploadWitness>>

\* Worker enters `step_migration`, acquiring `omi:storage_migration:{id}` (when enabled),
\* checking `status == "running"`, and reconciling any stale `'staged'` / `'committed'`
\* rows left behind by a prior crash (`reconcile_migration_changes`).
BeginStepAndReconcile(w) ==
    /\ wPhase[w] = "idle"
    /\ migStatus = "running"
    /\ (EnforceMigrationLock => lockHolder = "none")
    /\ lockHolder' = IF EnforceMigrationLock THEN w ELSE lockHolder
    /\ wPhase' = [wPhase EXCEPT ![w] = "reconciled"]
    /\ wBlob' = [wBlob EXCEPT ![w] = "none"]
    /\ IF ReconcileStagedOnResume THEN
          \* Reconcile all stale rows left by prior crash:
          \*   - `staged` + `blobStorage="src"` -> safe rollback (`dstHas=FALSE`, `"rolled_back"`)
          \*   - `staged` + `blobStorage="dst"` -> commit + clean source (`srcHas=FALSE`, `"cleaned"`, count migrated)
          \*   - `committed` + `blobStorage="dst"` -> finish source cleanup (`srcHas=FALSE`, `"cleaned"`)
          LET recCommit == {b \in presentBlobs : changeState[b] = "staged" /\ blobStorage[b] = "dst"}
              addM      == Cardinality(recCommit)
              m2        == IF migratedBlobs + addM <= 4 THEN migratedBlobs + addM ELSE 4
          IN
          /\ dstHas' = [b \in Blobs |->
                IF changeState[b] = "staged" /\ blobStorage[b] = "src"
                THEN FALSE
                ELSE dstHas[b]]
          /\ srcHas' = [b \in Blobs |->
                IF (changeState[b] \in {"staged", "committed"}) /\ blobStorage[b] = "dst"
                THEN FALSE
                ELSE srcHas[b]]
          /\ changeState' = [b \in Blobs |->
                IF changeState[b] = "staged" /\ blobStorage[b] = "src" THEN "rolled_back"
                ELSE IF (changeState[b] \in {"staged", "committed"}) /\ blobStorage[b] = "dst" THEN "cleaned"
                ELSE changeState[b]]
          /\ migratedBlobs' = m2
          /\ totalBlobs' = NextTotal(totalBlobs, m2, failedBlobs)
       ELSE
          UNCHANGED <<dstHas, srcHas, changeState, migratedBlobs, totalBlobs>>
    /\ UNCHANGED <<presentBlobs, blobStorage, migStatus, wasCancelled,
                   failedBlobs, faultsUsed, pausesUsed, extMoved,
                   crashRecoveredWitness, midUploadWitness>>

\* Worker enters `step_migration` and reconciles stale `'staged'` rows, but transient
\* `src_drv.delete` failure leaves existing `'committed'` rows uncleaned (`uncleaned_committed > 0`).
BeginStepReconcileDeleteFails(w) ==
    /\ wPhase[w] = "idle"
    /\ migStatus = "running"
    /\ ReconcileStagedOnResume
    /\ faultsUsed < MaxFaults
    /\ \E b \in presentBlobs : changeState[b] = "committed" /\ blobStorage[b] = "dst"
    /\ (EnforceMigrationLock => lockHolder = "none")
    /\ lockHolder' = IF EnforceMigrationLock THEN w ELSE lockHolder
    /\ wPhase' = [wPhase EXCEPT ![w] = "reconciled"]
    /\ wBlob' = [wBlob EXCEPT ![w] = "none"]
    /\ faultsUsed' = faultsUsed + 1
    /\ UNCHANGED <<presentBlobs, blobStorage, srcHas, dstHas, changeState, migStatus,
                   wasCancelled, totalBlobs, migratedBlobs, failedBlobs, pausesUsed,
                   extMoved, crashRecoveredWitness, midUploadWitness>>

\* Worker selects an unmigrated blob on `src`, inserts `photo_file_changes('staged')`,
\* and copies object + sidecars from `src` to `dst`.
StageAndCopyBlob(w, b) ==
    /\ wPhase[w] = "reconciled"
    /\ b \in presentBlobs
    /\ blobStorage[b] = "src"
    /\ srcHas[b]
    /\ changeState' = [changeState EXCEPT ![b] = "staged"]
    /\ dstHas' = [dstHas EXCEPT ![b] = TRUE]
    /\ wPhase' = [wPhase EXCEPT ![w] = "staged_copied"]
    /\ wBlob' = [wBlob EXCEPT ![w] = b]
    /\ UNCHANGED <<presentBlobs, blobStorage, srcHas, migStatus, wasCancelled,
                   totalBlobs, migratedBlobs, failedBlobs, lockHolder,
                   faultsUsed, pausesUsed, extMoved, crashRecoveredWitness, midUploadWitness>>

\* Worker runs the atomic Commit TX (`file_blobs` CAS + `photo_file_changes='committed'`
\* + `storage_migrations` counters). On CAS conflict, rolls back target copy safely.
CommitOrRollbackBlob(w) ==
    /\ wPhase[w] = "staged_copied"
    /\ LET b == wBlob[w] IN
       /\ b \in presentBlobs
       /\ IF blobStorage[b] = "src" THEN
             \* Atomic Commit TX succeeds.
             LET m2 == IF migratedBlobs < 4 THEN migratedBlobs + 1 ELSE 4 IN
             /\ blobStorage' = [blobStorage EXCEPT ![b] = "dst"]
             /\ changeState' = [changeState EXCEPT ![b] = "committed"]
             /\ migratedBlobs' = m2
             /\ totalBlobs' = NextTotal(totalBlobs, m2, failedBlobs)
             /\ wPhase' = [wPhase EXCEPT ![w] = "committed_tx"]
             /\ midUploadWitness' = (midUploadWitness \/ (b = MidBlob))
             /\ UNCHANGED <<dstHas, failedBlobs, lockHolder, wBlob>>
          ELSE
             \* CAS saw blobStorage[b] = "dst" (concurrent move or lock-disabled race):
             \* rollback staged copy, checking dst reference before deleting!
             LET f2 == IF failedBlobs < 4 THEN failedBlobs + 1 ELSE 4 IN
             /\ dstHas' = [dstHas EXCEPT ![b] =
                   IF CheckDstRefBeforeRollbackDelete THEN dstHas[b] ELSE FALSE]
             /\ changeState' = [changeState EXCEPT ![b] = "rolled_back"]
             /\ failedBlobs' = f2
             /\ totalBlobs' = NextTotal(totalBlobs, migratedBlobs, f2)
             /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
             /\ wBlob' = [wBlob EXCEPT ![w] = "none"]
             /\ lockHolder' = IF lockHolder = w THEN "none" ELSE lockHolder
             /\ UNCHANGED <<blobStorage, migratedBlobs, midUploadWitness>>
    /\ UNCHANGED <<presentBlobs, srcHas, migStatus, wasCancelled,
                   faultsUsed, pausesUsed, extMoved, crashRecoveredWitness>>

\* Post-commit source cleanup (`delete_source = true`): deletes unreferenced source key
\* and transitions `photo_file_changes` from `'committed'` -> `'cleaned'`, then releases lock.
CleanupSourceAndRelease(w) ==
    /\ wPhase[w] = "committed_tx"
    /\ LET b == wBlob[w] IN
       /\ b \in presentBlobs
       /\ srcHas' = [srcHas EXCEPT ![b] = IF blobStorage[b] = "dst" THEN FALSE ELSE srcHas[b]]
       /\ changeState' = [changeState EXCEPT ![b] = "cleaned"]
       /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
       /\ wBlob' = [wBlob EXCEPT ![w] = "none"]
       /\ lockHolder' = IF lockHolder = w THEN "none" ELSE lockHolder
    /\ UNCHANGED <<presentBlobs, blobStorage, dstHas, migStatus, wasCancelled,
                   totalBlobs, migratedBlobs, failedBlobs, faultsUsed, pausesUsed, extMoved,
                   crashRecoveredWitness, midUploadWitness>>

\* Worker observes no remaining `src` blobs and prepares to finalize the migration.
\* When `GuardCleanBeforeComplete` is TRUE, finalization is gated on zero uncleaned `'committed'` rows.
DetectEmptyBatch(w) ==
    /\ wPhase[w] = "reconciled"
    /\ \A b \in presentBlobs : blobStorage[b] = "dst"
    /\ (GuardCleanBeforeComplete => \A b \in presentBlobs : changeState[b] # "committed")
    /\ wPhase' = [wPhase EXCEPT ![w] = "finishing"]
    /\ UNCHANGED <<presentBlobs, blobStorage, srcHas, dstHas, changeState,
                   migStatus, wasCancelled, totalBlobs, migratedBlobs,
                   failedBlobs, lockHolder, wBlob, faultsUsed, pausesUsed, extMoved,
                   crashRecoveredWitness, midUploadWitness>>

\* Empty batch with uncleaned `'committed'` rows (when `delete_source = true`):
\* keep status `'running'` and release lock so a subsequent step retries source cleanup.
DeferEmptyBatchUncleaned(w) ==
    /\ wPhase[w] = "reconciled"
    /\ GuardCleanBeforeComplete
    /\ \A b \in presentBlobs : blobStorage[b] = "dst"
    /\ \E b \in presentBlobs : changeState[b] = "committed"
    /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
    /\ wBlob' = [wBlob EXCEPT ![w] = "none"]
    /\ lockHolder' = IF lockHolder = w THEN "none" ELSE lockHolder
    /\ UNCHANGED <<presentBlobs, blobStorage, srcHas, dstHas, changeState,
                   migStatus, wasCancelled, totalBlobs, migratedBlobs,
                   failedBlobs, faultsUsed, pausesUsed, extMoved,
                   crashRecoveredWitness, midUploadWitness>>

\* Finalize empty-batch migration: guarded by `AND status = 'running'` when enabled.
FinalizeMigration(w) ==
    /\ wPhase[w] = "finishing"
    /\ LET targetSt == IF failedBlobs > 0 THEN "failed" ELSE "completed" IN
       /\ migStatus' =
             IF ~GuardTerminalStatusRunning \/ migStatus = "running"
             THEN targetSt
             ELSE migStatus
       /\ crashRecoveredWitness' =
             (crashRecoveredWitness \/ (faultsUsed > 0 /\ migStatus' = "completed"))
    /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
    /\ wBlob' = [wBlob EXCEPT ![w] = "none"]
    /\ lockHolder' = IF lockHolder = w THEN "none" ELSE lockHolder
    /\ UNCHANGED <<presentBlobs, blobStorage, srcHas, dstHas, changeState,
                   wasCancelled, totalBlobs, migratedBlobs, failedBlobs,
                   faultsUsed, pausesUsed, extMoved, midUploadWitness>>

\* Hard worker crash after staging+copying (before Commit TX) OR after Commit TX
\* (before source cleanup). Session advisory lock drops automatically on PG disconnect.
CrashWorker(w) ==
    /\ wPhase[w] \in {"staged_copied", "committed_tx"}
    /\ faultsUsed < MaxFaults
    /\ faultsUsed' = faultsUsed + 1
    /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
    /\ wBlob' = [wBlob EXCEPT ![w] = "none"]
    /\ lockHolder' = IF lockHolder = w THEN "none" ELSE lockHolder
    /\ UNCHANGED <<presentBlobs, blobStorage, srcHas, dstHas, changeState,
                   migStatus, wasCancelled, totalBlobs, migratedBlobs,
                   failedBlobs, pausesUsed, extMoved, crashRecoveredWitness, midUploadWitness>>

TerminalDone ==
    /\ migStatus \in {"completed", "failed", "cancelled"}
    /\ \A w \in Workers : wPhase[w] = "idle"
    /\ lockHolder = "none"
    /\ UNCHANGED vars

Next ==
    \/ MidMigrationUpload
    \/ \E b \in Blobs : ExternalMoveToDst(b)
    \/ AdminPause
    \/ AdminResume
    \/ AdminCancel
    \/ \E w \in Workers :
        \/ BeginStepAndReconcile(w)
        \/ BeginStepReconcileDeleteFails(w)
        \/ \E b \in Blobs : StageAndCopyBlob(w, b)
        \/ CommitOrRollbackBlob(w)
        \/ CleanupSourceAndRelease(w)
        \/ DetectEmptyBatch(w)
        \/ DeferEmptyBatchUncleaned(w)
        \/ FinalizeMigration(w)
        \/ CrashWorker(w)
    \/ TerminalDone

Fairness ==
    /\ WF_vars(AdminResume)
    /\ \A w \in Workers :
        /\ WF_vars(BeginStepAndReconcile(w))
        /\ \A b \in Blobs : WF_vars(StageAndCopyBlob(w, b))
        /\ WF_vars(CommitOrRollbackBlob(w))
        /\ WF_vars(CleanupSourceAndRelease(w))
        /\ WF_vars(DetectEmptyBatch(w))
        /\ WF_vars(DeferEmptyBatchUncleaned(w))
        /\ WF_vars(FinalizeMigration(w))

Spec == Init /\ [][Next]_vars /\ Fairness

\* ---- Safety Invariants ----

\* 1. Zero data loss / zero dangling blob pointer: wherever `file_blobs.storage_id`
\*    points, the underlying storage driver MUST hold the object bytes.
LiveBlobAlwaysReadable ==
    \A b \in presentBlobs :
        /\ (blobStorage[b] = "src") => srcHas[b]
        /\ (blobStorage[b] = "dst") => dstHas[b]

\* 2. Matches `db.rs::storage_migrations_progress_bounds`: progress counters stay in bounds.
ProgressBoundsInvariant ==
    /\ migratedBlobs >= 0
    /\ failedBlobs >= 0
    /\ totalBlobs >= 0
    /\ migratedBlobs + failedBlobs <= totalBlobs

\* 3. At most one worker actively steps a migration at a time (`omi:storage_migration:{id}`).
SingleActiveStepper ==
    Cardinality({w \in Workers : wPhase[w] # "idle"}) <= 1

\* 4. When migration reaches completed/failed, no `photo_file_changes` row remains
\*    `'staged'` and every committed blob has had its source object cleaned.
CleanTerminalState ==
    (migStatus \in {"completed", "failed"}) =>
        \A b \in presentBlobs :
            /\ changeState[b] # "staged"
            /\ (changeState[b] = "committed") => FALSE
            /\ (changeState[b] = "cleaned") => (~srcHas[b] /\ dstHas[b] /\ blobStorage[b] = "dst")

\* 5. Cancelled is strictly terminal — an in-flight empty-batch finalizer never resurrects it.
CancelledIsTerminal ==
    wasCancelled => (migStatus = "cancelled")

\* ---- Liveness ----

\* Every running/paused migration eventually completes, fails, or is cancelled.
EventualTerminal ==
    <>(migStatus \in {"completed", "failed", "cancelled"})

\* ---- Non-Vacuity Witnesses (refuted by TLC in `make tlc-non-vacuous`) ----

NotWitnessCrashRecovered == ~crashRecoveredWitness
NotWitnessMidUploadMigrated == ~midUploadWitness
===============================================================================
