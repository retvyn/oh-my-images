------------------------- MODULE quota_blob_lifecycle -------------------------
(*
 * Quota, blob refcount, moderation quarantine/restore, rehandle, and orphan GC lifecycle
 * (`crates/omi-svc-media/src/{upload,photo,moderation,rehandle,orphan,common}.rs`).
 * Note: non-moderation writers (`DeleteRoute`, `UploadDedup`, `PrecheckDedup`,
 * `RehandleRoute`, `GCClaimOrphan`) do not acquire `omi:blob-mod:{blob_id}`.
 *
 * Canonical slot allocation on `Routes`/`Blobs`/`Users`/`Workers` breaks pure symmetry without losing coverage.
 *
 * Regression toggles (when FALSE):
 *   - `SerializeModeration`: reproduces CE-B2 (unlocked quarantine Phase 2 move deletes live main).
 *   - `GuardRehandleStatus`: reproduces CE-B3 (`rehandle_inner` omits `fb.status`/`scan_status` guard).
 *   - `CheckUserActiveOnDebit`: reproduces CE-B8 (`debit_quota_tx` omits `users.status` active check).
 *   - `GuardPendingViolationUniq`: reproduces CE-B9 (`insert_violation_tx` omits pending uniqueness).
 *   - `UseLockedBlobIdForModeration`: reproduces F-02 (`run_blob_transition` updates stale `t.blob_id`
 *     instead of aborting/retrying when locked `bid` from `photo_routes` changed via `rehandle`).
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Users,                        \* e.g. {"u1", "u2"}
    Blobs,                        \* e.g. {"b1", "b2"}
    Routes,                       \* e.g. {"r1", "r2"}
    Workers,                      \* e.g. {"w1", "w2"}
    MaxQuota,                     \* e.g. 3
    Sizes,                        \* e.g. {1, 2}
    SerializeModeration,          \* FALSE reproduces CE-B2
    GuardRehandleStatus,          \* FALSE reproduces CE-B3
    CheckUserActiveOnDebit,       \* FALSE reproduces CE-B8
    GuardPendingViolationUniq,    \* FALSE reproduces CE-B9
    UseLockedBlobIdForModeration  \* FALSE reproduces F-02

BlobStatuses == {"absent", "active", "quarantined", "orphan", "deleted"}
RouteStates  == {"free", "active", "deleted"}
GCPhases     == {"idle", "claimed", "deleted_phys"}
ModLocks     == {"none", "quar_copied", "quar_committed", "rest_committed"}

VARIABLES
    blobStatus,         \* [Blobs -> BlobStatuses]
    blobSize,           \* [Blobs -> {0} \cup Sizes]
    refCount,           \* [Blobs -> 0..Cardinality(Routes)]
    physMain,           \* [Blobs -> BOOLEAN]
    physQuarantine,     \* [Blobs -> BOOLEAN]
    modLock,            \* [Blobs -> ModLocks] (per-blob omi:blob-mod advisory lock / phase)
    modSnapRoute,       \* [Blobs -> Routes \cup {"none"}] (route snapshotted in quar_copied phase)
    pendingQuarMove,    \* [Blobs -> BOOLEAN] (models unlocked Phase 2 move when ~SerializeModeration)
    routeState,         \* [Routes -> RouteStates]
    routeBlob,          \* [Routes -> Blobs \cup {"none"}]
    routeUser,          \* [Routes -> Users \cup {"none"}]
    routeBlocked,       \* [Routes -> BOOLEAN] (photo_routes.scan_status = 'blocked')
    usedCapacity,       \* [Users -> 0..MaxQuota]
    userFrozen,         \* [Users -> BOOLEAN] (CE-B8: admin freezes/deletes user)
    uploadAfterFreeze,  \* BOOLEAN (CE-B8 violation flag)
    pendingViolations,  \* [Routes -> 0..2] (CE-B9: DB Inv #18 pending violation count per photo)
    gcPhase,            \* [Workers -> GCPhases]
    gcTarget,           \* [Workers -> Blobs \cup {"none"}]
    quarRestoredDone,   \* BOOLEAN (non-vacuity witness: quarantine -> restore path reached)
    rehandleDone        \* BOOLEAN (non-vacuity witness: rehandle path reached)

vars == <<
    blobStatus, blobSize, refCount, physMain, physQuarantine, modLock, modSnapRoute,
    pendingQuarMove, routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
    userFrozen, uploadAfterFreeze, pendingViolations,
    gcPhase, gcTarget, quarRestoredDone, rehandleDone
>>

ActiveRoutesFor(b) == {r \in Routes : routeState[r] = "active" /\ routeBlob[r] = b}
ActiveRoutesOfUser(u) == {r \in Routes : routeState[r] = "active" /\ routeUser[r] = u}

RECURSIVE SumRouteSizes(_)
SumRouteSizes(R) ==
    IF R = {} THEN 0
    ELSE LET r == CHOOSE x \in R : TRUE
         IN  blobSize[routeBlob[r]] + SumRouteSizes(R \ {r})

TypeOK ==
    /\ blobStatus \in [Blobs -> BlobStatuses]
    /\ blobSize \in [Blobs -> {0} \cup Sizes]
    /\ refCount \in [Blobs -> 0..Cardinality(Routes)]
    /\ physMain \in [Blobs -> BOOLEAN]
    /\ physQuarantine \in [Blobs -> BOOLEAN]
    /\ modLock \in [Blobs -> ModLocks]
    /\ modSnapRoute \in [Blobs -> Routes \cup {"none"}]
    /\ pendingQuarMove \in [Blobs -> BOOLEAN]
    /\ routeState \in [Routes -> RouteStates]
    /\ routeBlob \in [Routes -> Blobs \cup {"none"}]
    /\ routeUser \in [Routes -> Users \cup {"none"}]
    /\ routeBlocked \in [Routes -> BOOLEAN]
    /\ usedCapacity \in [Users -> 0..MaxQuota]
    /\ userFrozen \in [Users -> BOOLEAN]
    /\ uploadAfterFreeze \in BOOLEAN
    /\ pendingViolations \in [Routes -> 0..2]
    /\ gcPhase \in [Workers -> GCPhases]
    /\ gcTarget \in [Workers -> Blobs \cup {"none"}]
    /\ quarRestoredDone \in BOOLEAN
    /\ rehandleDone \in BOOLEAN

Init ==
    /\ blobStatus = [b \in Blobs |-> "absent"]
    /\ blobSize = [b \in Blobs |-> 0]
    /\ refCount = [b \in Blobs |-> 0]
    /\ physMain = [b \in Blobs |-> FALSE]
    /\ physQuarantine = [b \in Blobs |-> FALSE]
    /\ modLock = [b \in Blobs |-> "none"]
    /\ modSnapRoute = [b \in Blobs |-> "none"]
    /\ pendingQuarMove = [b \in Blobs |-> FALSE]
    /\ routeState = [r \in Routes |-> "free"]
    /\ routeBlob = [r \in Routes |-> "none"]
    /\ routeUser = [r \in Routes |-> "none"]
    /\ routeBlocked = [r \in Routes |-> FALSE]
    /\ usedCapacity = [u \in Users |-> 0]
    /\ userFrozen = [u \in Users |-> FALSE]
    /\ uploadAfterFreeze = FALSE
    /\ pendingViolations = [r \in Routes |-> 0]
    /\ gcPhase = [w \in Workers |-> "idle"]
    /\ gcTarget = [w \in Workers |-> "none"]
    /\ quarRestoredDone = FALSE
    /\ rehandleDone = FALSE

\* Fresh upload locks user FOR UPDATE (`debit_quota_tx`), checks active status + quota, inserts blob & route.
UploadNew(u, b, r, sz) ==
    /\ routeState[r] = "free"
    /\ (r = "r2" => routeState["r1"] # "free")
    /\ blobStatus[b] = "absent"
    /\ (b = "b2" => blobStatus["b1"] # "absent")
    /\ (u = "u2" => (userFrozen["u1"] \/ \E rx \in Routes : routeUser[rx] = "u1"))
    /\ sz \in Sizes
    /\ (~CheckUserActiveOnDebit \/ ~userFrozen[u])
    /\ usedCapacity[u] + sz <= MaxQuota
    /\ blobStatus' = [blobStatus EXCEPT ![b] = "active"]
    /\ blobSize' = [blobSize EXCEPT ![b] = sz]
    /\ refCount' = [refCount EXCEPT ![b] = 1]
    /\ physMain' = [physMain EXCEPT ![b] = TRUE]
    /\ routeState' = [routeState EXCEPT ![r] = "active"]
    /\ routeBlob' = [routeBlob EXCEPT ![r] = b]
    /\ routeUser' = [routeUser EXCEPT ![r] = u]
    /\ routeBlocked' = [routeBlocked EXCEPT ![r] = FALSE]
    /\ usedCapacity' = [usedCapacity EXCEPT ![u] = @ + sz]
    /\ uploadAfterFreeze' = (uploadAfterFreeze \/ userFrozen[u])
    /\ UNCHANGED <<physQuarantine, modLock, modSnapRoute, pendingQuarMove, userFrozen, pendingViolations,
                   gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

\* Full-byte dedup upload attaches to existing active blob (does not acquire `omi:blob-mod`).
UploadDedup(u, b, r) ==
    /\ routeState[r] = "free"
    /\ blobStatus[b] = "active"
    /\ refCount[b] > 0
    /\ (~CheckUserActiveOnDebit \/ ~userFrozen[u])
    /\ usedCapacity[u] + blobSize[b] <= MaxQuota
    /\ refCount' = [refCount EXCEPT ![b] = @ + 1]
    /\ routeState' = [routeState EXCEPT ![r] = "active"]
    /\ routeBlob' = [routeBlob EXCEPT ![r] = b]
    /\ routeUser' = [routeUser EXCEPT ![r] = u]
    /\ routeBlocked' = [routeBlocked EXCEPT ![r] = FALSE]
    /\ usedCapacity' = [usedCapacity EXCEPT ![u] = @ + blobSize[b]]
    /\ uploadAfterFreeze' = (uploadAfterFreeze \/ userFrozen[u])
    /\ UNCHANGED <<blobStatus, blobSize, physMain, physQuarantine, modLock, modSnapRoute, pendingQuarMove,
                   userFrozen, pendingViolations, gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

\* Owner-only 0-byte precheck dedup (S03; does not acquire `omi:blob-mod`).
PrecheckDedup(u, b, r) ==
    /\ routeState[r] = "free"
    /\ blobStatus[b] = "active"
    /\ (~CheckUserActiveOnDebit \/ ~userFrozen[u])
    /\ \E own \in Routes : routeState[own] = "active" /\ routeUser[own] = u /\ routeBlob[own] = b
    /\ usedCapacity[u] + blobSize[b] <= MaxQuota
    /\ refCount' = [refCount EXCEPT ![b] = @ + 1]
    /\ routeState' = [routeState EXCEPT ![r] = "active"]
    /\ routeBlob' = [routeBlob EXCEPT ![r] = b]
    /\ routeUser' = [routeUser EXCEPT ![r] = u]
    /\ routeBlocked' = [routeBlocked EXCEPT ![r] = FALSE]
    /\ usedCapacity' = [usedCapacity EXCEPT ![u] = @ + blobSize[b]]
    /\ uploadAfterFreeze' = (uploadAfterFreeze \/ userFrozen[u])
    /\ UNCHANGED <<blobStatus, blobSize, physMain, physQuarantine, modLock, modSnapRoute, pendingQuarMove,
                   userFrozen, pendingViolations, gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

\* CE-B8: Admin freezes a user (bounded to at most 1 user frozen to keep state space compact).
AdminFreezeUser(u) ==
    /\ \A x \in Users : ~userFrozen[x]
    /\ (u = "u2" => \E rx \in Routes : routeUser[rx] = "u1")
    /\ userFrozen' = [userFrozen EXCEPT ![u] = TRUE]
    /\ UNCHANGED <<blobStatus, blobSize, refCount, physMain, physQuarantine, modLock, modSnapRoute,
                   pendingQuarMove, routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
                   uploadAfterFreeze, pendingViolations, gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

\* CE-B9: Admin manually flags a live route (`admin_update_scan_status`) vs async moderation `apply_verdict`.
AdminFlagViolation(r) ==
    /\ routeState[r] = "active"
    /\ pendingViolations[r] = 0
    /\ pendingViolations' = [pendingViolations EXCEPT ![r] = 1]
    /\ UNCHANGED <<blobStatus, blobSize, refCount, physMain, physQuarantine, modLock, modSnapRoute,
                   pendingQuarMove, routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
                   userFrozen, uploadAfterFreeze, gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

ModerationFlagViolation(r) ==
    /\ routeState[r] = "active"
    /\ pendingViolations[r] < 2
    /\ IF GuardPendingViolationUniq THEN
          /\ pendingViolations[r] = 0
          /\ pendingViolations' = [pendingViolations EXCEPT ![r] = 1]
       ELSE
          \* CE-B9: when FALSE, `insert_violation_tx` omits `NOT EXISTS (... review_status = 'pending')`.
          /\ pendingViolations' = [pendingViolations EXCEPT ![r] = @ + 1]
    /\ UNCHANGED <<blobStatus, blobSize, refCount, physMain, physQuarantine, modLock, modSnapRoute,
                   pendingQuarMove, routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
                   userFrozen, uploadAfterFreeze, gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

\* Delete active route atomically refunds user quota, decrements ref_count, marks orphan if 0
\* (`delete_photos_tx` does not acquire `omi:blob-mod`).
DeleteRoute(r) ==
    /\ routeState[r] = "active"
    /\ LET b == routeBlob[r]
           u == routeUser[r]
           newRef == refCount[b] - 1
       IN /\ routeState' = [routeState EXCEPT ![r] = "deleted"]
          /\ routeBlocked' = [routeBlocked EXCEPT ![r] = FALSE]
          /\ pendingViolations' = [pendingViolations EXCEPT ![r] = 0]
          /\ usedCapacity' = [usedCapacity EXCEPT ![u] = @ - blobSize[b]]
          /\ refCount' = [refCount EXCEPT ![b] = newRef]
          /\ blobStatus' = [blobStatus EXCEPT ![b] = IF newRef = 0 THEN "orphan" ELSE @]
    /\ UNCHANGED <<blobSize, physMain, physQuarantine, modLock, modSnapRoute, pendingQuarMove,
                   routeBlob, routeUser, userFrozen, uploadAfterFreeze,
                   gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

\* --- CE-B2 / F-02 Quarantine Path (`moderation.rs` `run_blob_transition` / `CONF_VIOL_Q`) ---
\* `SerializeModeration = TRUE`: copy main -> quarantine under `omi:blob-mod:{t.blob_id}`,
\* commit DB while locking `photo_routes` (`bid`) and `file_blobs`, then delete main and release lock.
\* `SerializeModeration = FALSE`: commits DB and releases lock before moving physical object.

QuarantineCopy(r) ==
    /\ SerializeModeration
    /\ routeState[r] = "active"
    /\ pendingViolations[r] >= 1
    /\ LET b == routeBlob[r] IN
       /\ modLock[b] = "none"
       /\ blobStatus[b] = "active"
       /\ refCount[b] = 1
       /\ physMain[b]
       /\ physQuarantine' = [physQuarantine EXCEPT ![b] = TRUE]
       /\ modLock' = [modLock EXCEPT ![b] = "quar_copied"]
       /\ modSnapRoute' = [modSnapRoute EXCEPT ![b] = r]
    /\ UNCHANGED <<blobStatus, blobSize, refCount, physMain, pendingQuarMove,
                   routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
                   userFrozen, uploadAfterFreeze, pendingViolations,
                   gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

QuarantineCommitDb(b) ==
    /\ SerializeModeration
    /\ modLock[b] = "quar_copied"
    /\ LET r == modSnapRoute[b] IN
       /\ r # "none"
       /\ IF routeState[r] = "active" /\ routeBlob[r] = b
             /\ blobStatus[b] = "active" /\ refCount[b] = 1 /\ pendingViolations[r] >= 1
          THEN \* Normal confirm: locked `bid` matches snapshotted `t.blob_id` and violation is pending.
               /\ blobStatus' = [blobStatus EXCEPT ![b] = "quarantined"]
               /\ routeBlocked' = [routeBlocked EXCEPT ![r] = TRUE]
               /\ modLock' = [modLock EXCEPT ![b] = "quar_committed"]
               /\ modSnapRoute' = [modSnapRoute EXCEPT ![b] = "none"]
               /\ UNCHANGED physQuarantine
          ELSE IF ~UseLockedBlobIdForModeration
                  /\ routeState[r] = "active" /\ routeBlob[r] # b
                  /\ blobStatus[b] # "deleted"
                  /\ blobStatus[routeBlob[r]] = "active" /\ refCount[routeBlob[r]] = 1
                  /\ pendingViolations[r] >= 1
               THEN \* F-02: locks new `bid` = routeBlob[r] but updates stale `t.blob_id` = b.
                    /\ blobStatus' = [blobStatus EXCEPT ![b] = "quarantined"]
                    /\ routeBlocked' = [routeBlocked EXCEPT ![r] = TRUE]
                    /\ modLock' = [modLock EXCEPT ![b] = "quar_committed"]
                    /\ modSnapRoute' = [modSnapRoute EXCEPT ![b] = "none"]
                    /\ UNCHANGED physQuarantine
               ELSE \* Route deleted/rehandled, deduped (rc > 1), or violation cleared: abort & clean up copy.
                    /\ modLock' = [modLock EXCEPT ![b] = "none"]
                    /\ modSnapRoute' = [modSnapRoute EXCEPT ![b] = "none"]
                    /\ physQuarantine' = [physQuarantine EXCEPT ![b] = FALSE]
                    /\ UNCHANGED <<blobStatus, routeBlocked>>
    /\ UNCHANGED <<blobSize, refCount, physMain, pendingQuarMove,
                   routeState, routeBlob, routeUser, usedCapacity,
                   userFrozen, uploadAfterFreeze, pendingViolations,
                   gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

QuarantineDeleteMain(b) ==
    /\ SerializeModeration
    /\ modLock[b] = "quar_committed"
    /\ physMain' = [physMain EXCEPT ![b] = FALSE]
    /\ modLock' = [modLock EXCEPT ![b] = "none"]
    /\ UNCHANGED <<blobStatus, blobSize, refCount, physQuarantine, modSnapRoute, pendingQuarMove,
                   routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
                   userFrozen, uploadAfterFreeze, pendingViolations,
                   gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

BuggyQuarantinePhase1Db(r) ==
    /\ ~SerializeModeration
    /\ routeState[r] = "active"
    /\ pendingViolations[r] >= 1
    /\ LET b == routeBlob[r] IN
       /\ blobStatus[b] = "active"
       /\ refCount[b] = 1
       /\ physMain[b]
       /\ ~pendingQuarMove[b]
       /\ blobStatus' = [blobStatus EXCEPT ![b] = "quarantined"]
       /\ routeBlocked' = [routeBlocked EXCEPT ![r] = TRUE]
       /\ pendingQuarMove' = [pendingQuarMove EXCEPT ![b] = TRUE]
    /\ UNCHANGED <<blobSize, refCount, physMain, physQuarantine, modLock, modSnapRoute,
                   routeState, routeBlob, routeUser, usedCapacity,
                   userFrozen, uploadAfterFreeze, pendingViolations,
                   gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

BuggyQuarantinePhase2Move(b) ==
    /\ ~SerializeModeration
    /\ pendingQuarMove[b]
    /\ physMain' = [physMain EXCEPT ![b] = FALSE]
    /\ physQuarantine' = [physQuarantine EXCEPT ![b] = TRUE]
    /\ pendingQuarMove' = [pendingQuarMove EXCEPT ![b] = FALSE]
    /\ UNCHANGED <<blobStatus, blobSize, refCount, modLock, modSnapRoute,
                   routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
                   userFrozen, uploadAfterFreeze, pendingViolations,
                   gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

\* --- RestoreViolation (`moderation.rs` `review_violation` / `BlobOp::Restore`) ---
\* Guarded by pending violation check and `omi:blob-mod` lock when `SerializeModeration = TRUE`.
RestoreCopyAndCommit(r) ==
    /\ routeState[r] = "active"
    /\ pendingViolations[r] >= 1
    /\ LET b == routeBlob[r] IN
       /\ blobStatus[b] = "quarantined"
       /\ refCount[b] > 0
       /\ IF SerializeModeration
          THEN modLock[b] = "none" /\ physQuarantine[b]
          ELSE (physQuarantine[b] \/ physMain[b]) \* `ign_miss = true` when unlocked
       /\ physMain' = [physMain EXCEPT ![b] = TRUE]
       /\ physQuarantine' = [physQuarantine EXCEPT ![b] = IF SerializeModeration THEN @ ELSE FALSE]
       /\ blobStatus' = [blobStatus EXCEPT ![b] = "active"]
       /\ routeBlocked' = [routeBlocked EXCEPT ![r] = FALSE]
       /\ pendingViolations' = [pendingViolations EXCEPT ![r] = 0]
       /\ modLock' = [modLock EXCEPT ![b] = IF SerializeModeration THEN "rest_committed" ELSE "none"]
       /\ quarRestoredDone' = TRUE
    /\ UNCHANGED <<blobSize, refCount, modSnapRoute, pendingQuarMove, routeState, routeBlob, routeUser,
                   usedCapacity, userFrozen, uploadAfterFreeze, gcPhase, gcTarget, rehandleDone>>

RestoreDeleteQuar(b) ==
    /\ SerializeModeration
    /\ modLock[b] = "rest_committed"
    /\ physQuarantine' = [physQuarantine EXCEPT ![b] = FALSE]
    /\ modLock' = [modLock EXCEPT ![b] = "none"]
    /\ UNCHANGED <<blobStatus, blobSize, refCount, physMain, modSnapRoute, pendingQuarMove,
                   routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
                   userFrozen, uploadAfterFreeze, pendingViolations,
                   gcPhase, gcTarget, quarRestoredDone, rehandleDone>>

\* --- CE-B3 RehandlePhoto (`rehandle.rs` `rehandle_inner`; does not acquire `omi:blob-mod`) ---
RehandleRoute(r, newB, newSz) ==
    /\ routeState[r] = "active"
    /\ blobStatus[newB] = "absent"
    /\ (newB = "b2" => blobStatus["b1"] # "absent")
    /\ newSz \in Sizes
    /\ LET oldB == routeBlob[r]
           u == routeUser[r]
           oldSz == blobSize[oldB]
           newOldRef == refCount[oldB] - 1
       IN /\ (~CheckUserActiveOnDebit \/ ~userFrozen[u]) \* `debit_quota_tx` rejects frozen users even if delta <= 0
          /\ IF GuardRehandleStatus
             THEN blobStatus[oldB] = "active" /\ ~routeBlocked[r]
             ELSE blobStatus[oldB] \in {"active", "quarantined"} \* CE-B3: omits `fb.status` / `scan_status` check
          /\ usedCapacity[u] - oldSz + newSz <= MaxQuota
          /\ blobSize' = [blobSize EXCEPT ![newB] = newSz]
          /\ physMain' = [physMain EXCEPT ![newB] = TRUE]
          /\ refCount' = [refCount EXCEPT ![oldB] = newOldRef, ![newB] = 1]
          /\ blobStatus' = [blobStatus EXCEPT
                                ![oldB] = IF newOldRef = 0 THEN "orphan" ELSE @,
                                ![newB] = "active"]
          /\ routeBlob' = [routeBlob EXCEPT ![r] = newB]
          /\ usedCapacity' = [usedCapacity EXCEPT ![u] = @ - oldSz + newSz]
          /\ uploadAfterFreeze' = (uploadAfterFreeze \/ userFrozen[u])
          /\ rehandleDone' = TRUE
    /\ UNCHANGED <<physQuarantine, modLock, modSnapRoute, pendingQuarMove, routeState, routeUser,
                   routeBlocked, userFrozen, pendingViolations,
                   gcPhase, gcTarget, quarRestoredDone>>

\* --- Orphan GC (`orphan.rs` `delete_orphan_blob`; does not acquire `omi:blob-mod`) ---
GCClaimOrphan(w, b) ==
    /\ gcPhase[w] = "idle"
    /\ (w = "w2" => gcPhase["w1"] # "idle")
    /\ blobStatus[b] = "orphan"
    /\ refCount[b] = 0
    /\ ~pendingQuarMove[b]
    /\ ~(\E w2 \in Workers : gcTarget[w2] = b)
    /\ gcPhase' = [gcPhase EXCEPT ![w] = "claimed"]
    /\ gcTarget' = [gcTarget EXCEPT ![w] = b]
    /\ UNCHANGED <<blobStatus, blobSize, refCount, physMain, physQuarantine, modLock, modSnapRoute,
                   pendingQuarMove, routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
                   userFrozen, uploadAfterFreeze, pendingViolations,
                   quarRestoredDone, rehandleDone>>

GCDeletePhysical(w) ==
    /\ gcPhase[w] = "claimed"
    /\ LET b == gcTarget[w] IN
       /\ blobStatus[b] = "orphan"
       /\ refCount[b] = 0
       /\ physMain' = [physMain EXCEPT ![b] = FALSE]
       /\ physQuarantine' = [physQuarantine EXCEPT ![b] = FALSE]
       /\ gcPhase' = [gcPhase EXCEPT ![w] = "deleted_phys"]
    /\ UNCHANGED <<blobStatus, blobSize, refCount, modLock, modSnapRoute, pendingQuarMove,
                   routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
                   userFrozen, uploadAfterFreeze, pendingViolations,
                   gcTarget, quarRestoredDone, rehandleDone>>

GCDeleteDBRow(w) ==
    /\ gcPhase[w] = "deleted_phys"
    /\ LET b == gcTarget[w] IN
       /\ blobStatus' = [blobStatus EXCEPT ![b] = "deleted"]
       /\ gcPhase' = [gcPhase EXCEPT ![w] = "idle"]
       /\ gcTarget' = [gcTarget EXCEPT ![w] = "none"]
    /\ UNCHANGED <<blobSize, refCount, physMain, physQuarantine, modLock, modSnapRoute, pendingQuarMove,
                   routeState, routeBlob, routeUser, routeBlocked, usedCapacity,
                   userFrozen, uploadAfterFreeze, pendingViolations,
                   quarRestoredDone, rehandleDone>>

TerminalDone ==
    /\ \A b \in Blobs : blobStatus[b] \in {"absent", "deleted"} /\ modLock[b] = "none" /\ ~pendingQuarMove[b]
    /\ (\A r \in Routes : routeState[r] = "deleted") \/ (\A b \in Blobs : blobStatus[b] = "deleted")
    /\ UNCHANGED vars

Next ==
    \/ \E u \in Users, b \in Blobs, r \in Routes, sz \in Sizes : UploadNew(u, b, r, sz)
    \/ \E u \in Users, b \in Blobs, r \in Routes : UploadDedup(u, b, r) \/ PrecheckDedup(u, b, r)
    \/ \E u \in Users : AdminFreezeUser(u)
    \/ \E r \in Routes : DeleteRoute(r) \/ QuarantineCopy(r)
                         \/ BuggyQuarantinePhase1Db(r) \/ RestoreCopyAndCommit(r)
                         \/ AdminFlagViolation(r) \/ ModerationFlagViolation(r)
    \/ \E b \in Blobs : QuarantineCommitDb(b) \/ QuarantineDeleteMain(b)
                        \/ BuggyQuarantinePhase2Move(b) \/ RestoreDeleteQuar(b)
    \/ \E r \in Routes, newB \in Blobs, sz \in Sizes : RehandleRoute(r, newB, sz)
    \/ \E w \in Workers, b \in Blobs : GCClaimOrphan(w, b)
    \/ \E w \in Workers : GCDeletePhysical(w) \/ GCDeleteDBRow(w)
    \/ TerminalDone

Fairness ==
    /\ \A b \in Blobs : WF_vars(QuarantineCommitDb(b)) /\ WF_vars(QuarantineDeleteMain(b))
                        /\ WF_vars(RestoreDeleteQuar(b)) /\ WF_vars(BuggyQuarantinePhase2Move(b))
    /\ \A w \in Workers, b \in Blobs : WF_vars(GCClaimOrphan(w, b))
    /\ \A w \in Workers : WF_vars(GCDeletePhysical(w)) /\ WF_vars(GCDeleteDBRow(w))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety 1 (CE-B2 & I2.1): Active blobs always have physMain; quarantined blobs always have physQuarantine.
NoUseAfterFree ==
    \A b \in Blobs :
        /\ (ActiveRoutesFor(b) # {}) =>
            ((blobStatus[b] = "active" /\ physMain[b]) \/ (blobStatus[b] = "quarantined" /\ physQuarantine[b]))
        /\ (blobStatus[b] = "active") => physMain[b]
        /\ (blobStatus[b] = "quarantined") => physQuarantine[b]

\* Safety 2 (CE-B3): A blocked route is never swapped onto an active blob by rehandle.
BlockedRouteNeverRehandledToActive ==
    \A r \in Routes :
        (routeState[r] = "active" /\ routeBlocked[r]) => (blobStatus[routeBlob[r]] = "quarantined")

\* Safety 3 (I2.2 & F-02): ref_count equals active route count and status matches ref_count = 0.
RefCountAndStatusParity ==
    \A b \in Blobs :
        /\ refCount[b] = Cardinality(ActiveRoutesFor(b))
        /\ (blobStatus[b] = "orphan") <=> (blobStatus[b] \notin {"absent", "deleted"} /\ refCount[b] = 0)

\* Safety 4 (I1.1 & I1.2): Every user's used_capacity matches exact live bytes and never exceeds MaxQuota.
QuotaAndLedgerExact ==
    \A u \in Users :
        /\ usedCapacity[u] = SumRouteSizes(ActiveRoutesOfUser(u))
        /\ usedCapacity[u] <= MaxQuota

\* Safety 5 (CE-B8): A frozen/banned user never commits an upload or rehandle after freeze.
NoUploadAfterUserFreeze == ~uploadAfterFreeze

\* Safety 6 (CE-B9 / DB Inv #18): At most one pending violation row exists per photo.
AtMostOnePendingViolationPerPhoto ==
    \A r \in Routes : pendingViolations[r] <= 1

\* Liveness (I2.4): Every orphaned blob (main and quarantine objects) is eventually reclaimed.
NoLeakedBlob ==
    \A b \in Blobs :
        (blobStatus[b] = "orphan") ~> (~physMain[b] /\ ~physQuarantine[b] /\ blobStatus[b] = "deleted")

\* Non-vacuity witness (refuted by TLC in tlc-non-vacuous):
NotWitnessLifecycleExercised == ~(quarRestoredDone /\ rehandleDone)
===============================================================================
