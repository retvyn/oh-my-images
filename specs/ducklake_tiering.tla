------------------------- MODULE ducklake_tiering -------------------------
(*
 * PostgreSQL 19 + DuckLake monthly partition tiering, DETACH CONCURRENTLY read
 * visibility, crash recovery, `drop_if_safe` skip/retry, and rehydration
 * (`crates/omi-core/src/tiering.rs`: `Archiver`, `Rehydrator`, `export_commit`,
 * `drop_if_safe`; `migrations/0006_ducklake_detach_visibility.sql`,
 * `migrations/0008_ducklake_vectorized_readers.sql` [CE-F1 range filter], and
 * `migrations/0014_ducklake_fast_readers.sql` [set-based readers & zone-map pruning]).
 *
 * Regression toggles (when FALSE):
 *   - `UseRangeFilter`: reproduces CE-F1 (hot branch omits detaching range filter -> duplicates).
 *   - `SafeRescue`: reproduces CE-F2 (unlocked `rescue_active_rows` triggers EvalPlanQual error).
 *   - `CheckParquetBeforeDrop`: reproduces CE-F3 (drops detached partition without catalog entry).
 *   - `SharedRehydrateLock`: reproduces CE-F4 (rehydrator races `CountDetachedRows` -> `ExportParquet`).
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Readers,                \* e.g. {"rd1", "rd2"}
    Archivers,              \* e.g. {"a1", "a2"}
    ActiveRows,             \* e.g. {"r_active"}
    ColdRowsInit,           \* e.g. {"r_cold"}
    HotRowsInit,            \* e.g. {"r_hot"}
    MaxCrashes,             \* e.g. 1
    MaxDropSkips,           \* e.g. 1 (bounded `drop_if_safe` timeout/error skip budget)
    UseRangeFilter,         \* FALSE reproduces CE-F1
    SafeRescue,             \* FALSE reproduces CE-F2
    CheckParquetBeforeDrop, \* FALSE reproduces CE-F3
    SharedRehydrateLock     \* FALSE reproduces CE-F4

AllRows == ActiveRows \cup ColdRowsInit \cup HotRowsInit

P1States == {"attached", "detach_pending", "detached", "dropped"}
ArchiverPCs == {"idle", "rescued", "marked", "tx1", "tx2", "counted", "exported", "step4a", "done"}
ReaderPhases == {"idle", "reading", "done"}

VARIABLES
    p1Rows,             \* Subset of AllRows physically in p1
    p2Rows,             \* Subset of AllRows physically in p2
    tombstones,         \* Subset of AllRows tombstoned in ducklake_catalog.tombstones
    p1State,            \* State of p1 in pg_inherits / catalog
    detachingPartition, \* tiering_watermarks.detaching_partition ("none" | "p1")
    coldBefore,         \* tiering_watermarks.cold_before (0 | 1, monotonic via GREATEST)
    parquetRows,        \* Subset of AllRows written to Parquet file
    catalogRegistered,  \* TRUE iff ducklake_catalog.parquet_files has p1's Parquet record
    expectedRowCount,   \* 0..Cardinality(AllRows): Archiver Step 3 pre-export count
    advisoryLock,       \* Archivers \cup {"none"} (PG exclusive advisory lock omi_tiering:table)
    archiverPC,         \* Archiver progress state
    crashCount,         \* 0..MaxCrashes
    dropSkips,          \* 0..MaxDropSkips (`drop_if_safe` transient timeout/error skips)
    writerLockedActive, \* {"none", "locked", "done"}: concurrent tx SELECT ... FOR UPDATE on ActiveRows
    epqError,           \* BOOLEAN: TRUE if RescueActiveRows caused EvalPlanQual 0-row failure
    rowCountMismatch,   \* BOOLEAN: TRUE if p1Rows changed between CountDetachedRows and WriteParquet
    unarchivedFaultUsed,\* BOOLEAN: bounds CE-F3 stale coldBefore fault injection to at most once
    readerPhase,        \* [Readers -> ReaderPhases]
    readerSnap,         \* [Readers -> SnapType]: captured MVCC snapshot when reader starts
    readerSeenHot,      \* [Readers -> SUBSET AllRows]
    readerSeenBridge,   \* [Readers -> SUBSET AllRows]
    readerSeenCold,     \* [Readers -> SUBSET AllRows]
    crashRecovered      \* BOOLEAN (non-vacuity witness: crash + recovery actually executed)

vars == <<
    p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore,
    parquetRows, catalogRegistered, expectedRowCount, advisoryLock, archiverPC,
    crashCount, dropSkips, writerLockedActive, epqError, rowCountMismatch,
    unarchivedFaultUsed, readerPhase, readerSnap, readerSeenHot, readerSeenBridge,
    readerSeenCold, crashRecovered
>>

EmptySnap == [
    p1Rows |-> {},
    p2Rows |-> {},
    tombstones |-> {},
    p1State |-> "attached",
    detachingPartition |-> "none",
    coldBefore |-> 0,
    parquetRows |-> {},
    catalogRegistered |-> FALSE
]

SnapOK(s) ==
    /\ DOMAIN s = DOMAIN EmptySnap
    /\ s.p1Rows \subseteq AllRows
    /\ s.p2Rows \subseteq AllRows
    /\ s.tombstones \subseteq AllRows
    /\ s.p1State \in P1States
    /\ s.detachingPartition \in {"none", "p1"}
    /\ s.coldBefore \in {0, 1}
    /\ s.parquetRows \subseteq AllRows
    /\ s.catalogRegistered \in BOOLEAN

TypeOK ==
    /\ p1Rows \subseteq AllRows
    /\ p2Rows \subseteq AllRows
    /\ tombstones \subseteq AllRows
    /\ p1State \in P1States
    /\ detachingPartition \in {"none", "p1"}
    /\ coldBefore \in {0, 1}
    /\ parquetRows \subseteq AllRows
    /\ catalogRegistered \in BOOLEAN
    /\ expectedRowCount \in 0..Cardinality(AllRows)
    /\ advisoryLock \in Archivers \cup {"none"}
    /\ archiverPC \in ArchiverPCs
    /\ crashCount \in 0..MaxCrashes
    /\ dropSkips \in 0..MaxDropSkips
    /\ writerLockedActive \in {"none", "locked", "done"}
    /\ epqError \in BOOLEAN
    /\ rowCountMismatch \in BOOLEAN
    /\ unarchivedFaultUsed \in BOOLEAN
    /\ readerPhase \in [Readers -> ReaderPhases]
    /\ DOMAIN readerSnap = Readers
    /\ \A r \in Readers : SnapOK(readerSnap[r])
    /\ readerSeenHot \in [Readers -> SUBSET AllRows]
    /\ readerSeenBridge \in [Readers -> SUBSET AllRows]
    /\ readerSeenCold \in [Readers -> SUBSET AllRows]
    /\ crashRecovered \in BOOLEAN

Init ==
    /\ p1Rows = ActiveRows \cup ColdRowsInit
    /\ p2Rows = HotRowsInit
    /\ tombstones = {}
    /\ p1State = "attached"
    /\ detachingPartition = "none"
    /\ coldBefore = 0
    /\ parquetRows = {}
    /\ catalogRegistered = FALSE
    /\ expectedRowCount = 0
    /\ advisoryLock = "none"
    /\ archiverPC = "idle"
    /\ crashCount = 0
    /\ dropSkips = 0
    /\ writerLockedActive = "none"
    /\ epqError = FALSE
    /\ rowCountMismatch = FALSE
    /\ unarchivedFaultUsed = FALSE
    /\ readerPhase = [r \in Readers |-> "idle"]
    /\ readerSnap = [r \in Readers |-> EmptySnap]
    /\ readerSeenHot = [r \in Readers |-> {}]
    /\ readerSeenBridge = [r \in Readers |-> {}]
    /\ readerSeenCold = [r \in Readers |-> {}]
    /\ crashRecovered = FALSE

\* Concurrent business tx locks and releases ActiveRows FOR UPDATE (bounded once for liveness).
AcquireActiveRowLock ==
    /\ writerLockedActive = "none"
    /\ ActiveRows \cap p1Rows # {}
    /\ writerLockedActive' = "locked"
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore,
                   parquetRows, catalogRegistered, expectedRowCount, advisoryLock, archiverPC,
                   crashCount, dropSkips, epqError, rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

ReleaseActiveRowLock ==
    /\ writerLockedActive = "locked"
    /\ writerLockedActive' = "done"
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore,
                   parquetRows, catalogRegistered, expectedRowCount, advisoryLock, archiverPC,
                   crashCount, dropSkips, epqError, rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

AcquireArchiverLock(a) ==
    /\ advisoryLock = "none"
    /\ archiverPC # "done"
    /\ advisoryLock' = a
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore,
                   parquetRows, catalogRegistered, expectedRowCount, archiverPC, crashCount,
                   dropSkips, writerLockedActive, epqError, rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Step 1 (CE-F2): Rescue still-active rows from p1 into hot partition p2.
RescueActiveRows(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "idle"
    /\ p1State = "attached"
    /\ coldBefore = 0
    /\ SafeRescue => (writerLockedActive # "locked")
    /\ epqError' = (epqError \/ (writerLockedActive = "locked"))
    /\ p1Rows' = p1Rows \ ActiveRows
    /\ p2Rows' = p2Rows \cup (p1Rows \cap ActiveRows)
    /\ writerLockedActive' = IF writerLockedActive = "locked" THEN "done" ELSE writerLockedActive
    /\ archiverPC' = "rescued"
    /\ UNCHANGED <<tombstones, p1State, detachingPartition, coldBefore, parquetRows, catalogRegistered,
                   expectedRowCount, advisoryLock, crashCount, dropSkips, rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Step 2a: Record detaching_partition in tiering_watermarks before DETACH.
MarkDetaching(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "rescued"
    /\ detachingPartition' = "p1"
    /\ archiverPC' = "marked"
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, coldBefore, parquetRows, catalogRegistered,
                   expectedRowCount, advisoryLock, crashCount, dropSkips, writerLockedActive, epqError,
                   rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Step 2b Tx1: DETACH PARTITION p1 CONCURRENTLY sets inhdetachpending = true.
DetachConcurrentlyTx1(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "marked"
    /\ p1State = "attached"
    /\ p1State' = "detach_pending"
    /\ archiverPC' = "tx1"
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, detachingPartition, coldBefore, parquetRows, catalogRegistered,
                   expectedRowCount, advisoryLock, crashCount, dropSkips, writerLockedActive, epqError,
                   rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Step 2b Tx2: DETACH PARTITION p1 CONCURRENTLY removes pg_inherits row.
DetachConcurrentlyTx2(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "tx1"
    /\ p1State = "detach_pending"
    /\ p1State' = "detached"
    /\ archiverPC' = "tx2"
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, detachingPartition, coldBefore, parquetRows, catalogRegistered,
                   expectedRowCount, advisoryLock, crashCount, dropSkips, writerLockedActive, epqError,
                   rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Step 3a (CE-F4): Count rows in detached partition p1 before Parquet export (`tiering.rs` `export_commit`).
CountDetachedRows(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "tx2"
    /\ p1State = "detached"
    /\ expectedRowCount' = Cardinality(p1Rows)
    /\ archiverPC' = "counted"
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore, parquetRows,
                   catalogRegistered, advisoryLock, crashCount, dropSkips, writerLockedActive, epqError,
                   rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Step 3b (CE-F4): Export detached partition p1 to Parquet and assert row count matches (`export_commit`).
ExportParquet(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "counted"
    /\ p1State = "detached"
    /\ rowCountMismatch' = (rowCountMismatch \/ (Cardinality(p1Rows) # expectedRowCount))
    /\ parquetRows' = p1Rows
    /\ archiverPC' = "exported"
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore, catalogRegistered,
                   expectedRowCount, advisoryLock, crashCount, dropSkips, writerLockedActive, epqError,
                   unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Step 4a: Atomically register Parquet, advance cold_before monotonically (`GREATEST`), clear detaching_partition.
CommitWatermarkStep4a(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "exported"
    /\ catalogRegistered' = TRUE
    /\ coldBefore' = IF coldBefore >= 1 THEN coldBefore ELSE 1
    /\ detachingPartition' = "none"
    /\ archiverPC' = "step4a"
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, parquetRows, expectedRowCount, advisoryLock,
                   crashCount, dropSkips, writerLockedActive, epqError, rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Step 4b (`drop_if_safe`): Wait for readers predating Step 4a, verify Parquet if guarded, then DROP TABLE p1.
DropDetachedTableStep4b(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "step4a"
    /\ p1State = "detached"
    /\ CheckParquetBeforeDrop => catalogRegistered
    /\ ~(\E r \in Readers : readerPhase[r] = "reading" /\ readerSnap[r].coldBefore = 0)
    /\ p1State' = "dropped"
    /\ p1Rows' = {}
    /\ archiverPC' = "done"
    /\ advisoryLock' = "none"
    /\ UNCHANGED <<p2Rows, tombstones, detachingPartition, coldBefore, parquetRows, catalogRegistered,
                   expectedRowCount, crashCount, dropSkips, writerLockedActive, epqError, rowCountMismatch,
                   unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Step 4b transient skip (`drop_if_safe`): 5s reader-wait timeout or WAIT query error skips DROP
\* and releases advisory lock; a subsequent tick retries via `RecoverDropAfterStep4a`.
SkipDropTransient(a) ==
    /\ dropSkips < MaxDropSkips
    /\ advisoryLock = a
    /\ archiverPC = "step4a"
    /\ p1State = "detached"
    /\ dropSkips' = dropSkips + 1
    /\ archiverPC' = "idle"
    /\ advisoryLock' = "none"
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore, parquetRows,
                   catalogRegistered, expectedRowCount, crashCount, writerLockedActive, epqError,
                   rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Crash simulation: archiver crashes at any intermediate step (bounded by MaxCrashes).
ArchiverCrash(a) ==
    /\ crashCount < MaxCrashes
    /\ advisoryLock = a
    /\ archiverPC \in {"rescued", "marked", "tx1", "tx2", "counted", "exported", "step4a"}
    /\ archiverPC' = "idle"
    /\ advisoryLock' = "none"
    /\ crashCount' = crashCount + 1
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore, parquetRows,
                   catalogRegistered, expectedRowCount, dropSkips, writerLockedActive, epqError,
                   rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* CE-F3 fault scenario: stale detached partition exists with `to <= cold_before` while
\* `ducklake_catalog.parquet_files` has NO entry for it (out-of-band watermark/detach mismatch).
StaleDetachedWithoutCatalog ==
    /\ ~unarchivedFaultUsed
    /\ advisoryLock = "none"
    /\ archiverPC = "idle"
    /\ p1State = "detached"
    /\ ~catalogRegistered
    /\ coldBefore = 0
    /\ detachingPartition = "p1"
    /\ coldBefore' = 1
    /\ detachingPartition' = "none"
    /\ unarchivedFaultUsed' = TRUE
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, parquetRows, catalogRegistered,
                   expectedRowCount, advisoryLock, archiverPC, crashCount, dropSkips, writerLockedActive,
                   epqError, rowCountMismatch,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Crash recovery actions mirroring `Archiver` recovery (`tiering.rs`):
RecoverClearStillAttached(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "idle"
    /\ p1State = "attached"
    /\ detachingPartition = "p1"
    /\ detachingPartition' = "none"
    /\ crashRecovered' = (crashRecovered \/ crashCount > 0)
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, coldBefore, parquetRows, catalogRegistered,
                   expectedRowCount, advisoryLock, archiverPC, crashCount, dropSkips, writerLockedActive,
                   epqError, rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold>>

RecoverDetachPending(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "idle"
    /\ p1State = "detach_pending"
    /\ detachingPartition' = "p1"
    /\ p1State' = "detached"
    /\ archiverPC' = "tx2"
    /\ crashRecovered' = (crashRecovered \/ crashCount > 0)
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, coldBefore, parquetRows, catalogRegistered,
                   expectedRowCount, advisoryLock, crashCount, dropSkips, writerLockedActive, epqError,
                   rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold>>

\* Keeps `coldBefore` monotonic (matches `tiering.rs` `GREATEST(cold_before, $2)`; never rewinds to 0).
RecoverDetachedUncommitted(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "idle"
    /\ p1State = "detached"
    /\ (coldBefore = 0 \/ (CheckParquetBeforeDrop /\ ~catalogRegistered))
    /\ detachingPartition' = "p1"
    /\ archiverPC' = "tx2"
    /\ crashRecovered' = (crashRecovered \/ crashCount > 0)
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, coldBefore, parquetRows, catalogRegistered,
                   expectedRowCount, advisoryLock, crashCount, dropSkips, writerLockedActive, epqError,
                   rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold>>

\* CE-F3: when CheckParquetBeforeDrop = FALSE, drops p1 purely on `coldBefore = 1` even if ~catalogRegistered.
RecoverDropAfterStep4a(a) ==
    /\ advisoryLock = a
    /\ archiverPC = "idle"
    /\ p1State = "detached"
    /\ coldBefore = 1
    /\ CheckParquetBeforeDrop => catalogRegistered
    /\ archiverPC' = "step4a"
    /\ crashRecovered' = (crashRecovered \/ crashCount > 0)
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore, parquetRows,
                   catalogRegistered, expectedRowCount, advisoryLock, crashCount, dropSkips,
                   writerLockedActive, epqError, rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold>>

\* CE-F4: Tier-transparent Rehydration (`Rehydrator::begin`).
\* When SharedRehydrateLock = TRUE, acquires `pg_advisory_xact_lock_shared(omi_tiering:table)`.
RehydrateRow(row) ==
    /\ row \in ColdRowsInit
    /\ row \notin p2Rows
    /\ (row \in p1Rows \/ (catalogRegistered /\ row \in parquetRows /\ row \notin tombstones))
    /\ (SharedRehydrateLock /\ row \in p1Rows) => (advisoryLock = "none")
    /\ p1Rows' = p1Rows \ {row}
    /\ p2Rows' = p2Rows \cup {row}
    /\ tombstones' = tombstones \cup {row}
    /\ UNCHANGED <<p1State, detachingPartition, coldBefore, parquetRows, catalogRegistered,
                   expectedRowCount, advisoryLock, archiverPC, crashCount, dropSkips, writerLockedActive,
                   epqError, rowCountMismatch, unarchivedFaultUsed,
                   readerPhase, readerSnap, readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

\* Concurrent Reader MVCC Snapshot evaluation across all 3 v_* UNION ALL branches:
StartRead(r) ==
    /\ readerPhase[r] = "idle"
    /\ readerPhase' = [readerPhase EXCEPT ![r] = "reading"]
    /\ readerSnap' = [readerSnap EXCEPT ![r] = [
           p1Rows |-> p1Rows,
           p2Rows |-> p2Rows,
           tombstones |-> tombstones,
           p1State |-> p1State,
           detachingPartition |-> detachingPartition,
           coldBefore |-> coldBefore,
           parquetRows |-> parquetRows,
           catalogRegistered |-> catalogRegistered
       ]]
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore,
                   parquetRows, catalogRegistered, expectedRowCount, advisoryLock, archiverPC,
                   crashCount, dropSkips, writerLockedActive, epqError, rowCountMismatch, unarchivedFaultUsed,
                   readerSeenHot, readerSeenBridge, readerSeenCold, crashRecovered>>

CompleteRead(r) ==
    /\ readerPhase[r] = "reading"
    /\ \E plannerSeesAttached \in BOOLEAN :
        LET s == readerSnap[r]
            p1ScannedByHot ==
                (s.p1State = "attached") \/ (s.p1State = "detach_pending" /\ plannerSeesAttached)
            \* CE-F1: when UseRangeFilter = FALSE (`0006` without `0008` filter), hotBranch omits
            \* the detaching range exclusion and bridgeBranch fires whenever ~attached.
            hotP1 ==
                IF p1ScannedByHot /\ s.coldBefore = 0 /\ (UseRangeFilter => s.detachingPartition # "p1")
                THEN s.p1Rows
                ELSE {}
            hotBranch == s.p2Rows \cup hotP1
            bridgeBranch ==
                IF s.detachingPartition = "p1" /\ s.coldBefore = 0
                   /\ (UseRangeFilter \/ s.p1State # "attached")
                THEN s.p1Rows
                ELSE {}
            coldBranch ==
                IF s.catalogRegistered /\ s.coldBefore = 1
                THEN s.parquetRows \ s.tombstones
                ELSE {}
        IN /\ readerSeenHot' = [readerSeenHot EXCEPT ![r] = hotBranch]
           /\ readerSeenBridge' = [readerSeenBridge EXCEPT ![r] = bridgeBranch]
           /\ readerSeenCold' = [readerSeenCold EXCEPT ![r] = coldBranch]
           /\ readerPhase' = [readerPhase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore,
                   parquetRows, catalogRegistered, expectedRowCount, advisoryLock, archiverPC,
                   crashCount, dropSkips, writerLockedActive, epqError, rowCountMismatch, unarchivedFaultUsed,
                   readerSnap, crashRecovered>>

ResetReader(r) ==
    /\ readerPhase[r] = "done"
    /\ readerPhase' = [readerPhase EXCEPT ![r] = "idle"]
    /\ readerSnap' = [readerSnap EXCEPT ![r] = EmptySnap]
    /\ readerSeenHot' = [readerSeenHot EXCEPT ![r] = {}]
    /\ readerSeenBridge' = [readerSeenBridge EXCEPT ![r] = {}]
    /\ readerSeenCold' = [readerSeenCold EXCEPT ![r] = {}]
    /\ UNCHANGED <<p1Rows, p2Rows, tombstones, p1State, detachingPartition, coldBefore,
                   parquetRows, catalogRegistered, expectedRowCount, advisoryLock, archiverPC,
                   crashCount, dropSkips, writerLockedActive, epqError, rowCountMismatch, unarchivedFaultUsed,
                   crashRecovered>>

Next ==
    \/ AcquireActiveRowLock
    \/ ReleaseActiveRowLock
    \/ StaleDetachedWithoutCatalog
    \/ \E a \in Archivers :
        \/ AcquireArchiverLock(a)
        \/ RescueActiveRows(a)
        \/ MarkDetaching(a)
        \/ DetachConcurrentlyTx1(a)
        \/ DetachConcurrentlyTx2(a)
        \/ CountDetachedRows(a)
        \/ ExportParquet(a)
        \/ CommitWatermarkStep4a(a)
        \/ DropDetachedTableStep4b(a)
        \/ SkipDropTransient(a)
        \/ ArchiverCrash(a)
        \/ RecoverClearStillAttached(a)
        \/ RecoverDetachPending(a)
        \/ RecoverDetachedUncommitted(a)
        \/ RecoverDropAfterStep4a(a)
    \/ \E row \in ColdRowsInit : RehydrateRow(row)
    \/ \E r \in Readers : StartRead(r) \/ CompleteRead(r) \/ ResetReader(r)

ArchiverProgress ==
    \E a \in Archivers :
        \/ AcquireArchiverLock(a)
        \/ RescueActiveRows(a)
        \/ MarkDetaching(a)
        \/ DetachConcurrentlyTx1(a)
        \/ DetachConcurrentlyTx2(a)
        \/ CountDetachedRows(a)
        \/ ExportParquet(a)
        \/ CommitWatermarkStep4a(a)
        \/ DropDetachedTableStep4b(a)
        \/ RecoverClearStillAttached(a)
        \/ RecoverDetachPending(a)
        \/ RecoverDetachedUncommitted(a)
        \/ RecoverDropAfterStep4a(a)

Fairness ==
    /\ WF_vars(ArchiverProgress)
    /\ WF_vars(ReleaseActiveRowLock)
    /\ \A r \in Readers : WF_vars(CompleteRead(r))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety 1 (CE-F3): No reader misses any logical row (except during unarchivedFault transient before recovery).
NoMissingRows ==
    \A r \in Readers :
        (readerPhase[r] = "done" /\ (readerSnap[r].coldBefore = 0 \/ readerSnap[r].catalogRegistered)) =>
            (readerSeenHot[r] \cup readerSeenBridge[r] \cup readerSeenCold[r]) = AllRows

\* Safety 2 (CE-F3): A detached partition is never dropped without a registered Parquet catalog entry.
ParquetExistsBeforeDrop ==
    (p1State = "dropped") => (catalogRegistered /\ (ColdRowsInit \subseteq (p2Rows \cup parquetRows)))

\* Safety 3 (CE-F1): Zero duplicates across hot, detaching bridge, and cold branches.
NoDuplicateRows ==
    /\ (p1Rows \cap p2Rows) = {}
    /\ \A r \in Readers :
        readerPhase[r] = "done" =>
            /\ readerSeenHot[r] \cap readerSeenBridge[r] = {}
            /\ readerSeenHot[r] \cap readerSeenCold[r] = {}
            /\ readerSeenBridge[r] \cap readerSeenCold[r] = {}

\* Safety 4 (CE-F2): RescueActiveRows never triggers EvalPlanQual errors on locked active rows.
NoRescueEpqError == ~epqError

\* Safety 5 (CE-F4): Rehydration never races with Archiver's Count -> ExportParquet window.
NoArchiverRehydrateMismatch == ~rowCountMismatch

\* Safety 6: Watermark advancement implies no active rows left behind.
WatermarkConsistency ==
    (coldBefore = 1 /\ catalogRegistered) =>
        /\ detachingPartition = "none"
        /\ (p1Rows \cap ActiveRows) = {}
        /\ (parquetRows \cap ActiveRows) = {}

\* Action safety: `coldBefore` is monotonic (`GREATEST`, never rewinds during recovery).
ColdBeforeMonotonic == [][coldBefore' >= coldBefore]_vars

\* Liveness: Recovery always converges to dropped + archived + clean watermark.
EventualArchiveOrCleanRecovery ==
    <>(p1State = "dropped" /\ detachingPartition = "none" /\ coldBefore = 1 /\ catalogRegistered /\ archiverPC = "done")

\* Non-vacuity witness (refuted by TLC in tlc-non-vacuous):
NotWitnessCrashRecovery == ~crashRecovered
=============================================================================
