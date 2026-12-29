------------------------- MODULE blob_refcount_gc -------------------------
(*
 * Blob reference-counting, deduplication, re-upload after deletion, and orphan GC
 * (`crates/omi-svc-media/src/{upload,photo,orphan,common}.rs`: `delete_orphan_blob`,
 * `ORPH_CTE_Q`, `common::purge_orphan`, `scan_and_enqueue_orphans`).
 * Note: `orphan.rs` (`ORPH_CTE_Q`) deletes soft-deleted `photo_routes` +
 * `photo_details_hot` under `L5 -> L6` lock before `purge_orphan` deletes the
 * physical object and `file_blobs` row (and `scan_and_enqueue_orphans` passes
 * `older_than = 0`, so `ElapseGracePeriod` may fire immediately). Here route
 * purging is folded into `GCReclaimDBRows`; object-key ABA and crash-after-PUT
 * are modeled separately in `specs/object_key_lease_gc.tla`.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Blobs,        \* Set of blob IDs
    Routes,       \* Set of photo_route IDs
    Workers,      \* Set of concurrent upload / GC workers
    MaxGCCrashes  \* Bounded crash budget between physical delete and DB reclaim (e.g. 1)

BlobStatuses == {"absent", "active", "orphan", "deleted"}
RouteStates == {"free", "active", "soft_deleted", "purged"}
GCPhases == {"idle", "physical_deleted"}

NoLock == [op |-> "none", blob |-> "none", route |-> "none"]

VARIABLES
    blobStatus,         \* [Blobs -> BlobStatuses]
    refCount,           \* [Blobs -> 0..Cardinality(Routes)]
    physicalExists,     \* [Blobs -> BOOLEAN]
    graceElapsed,       \* [Blobs -> BOOLEAN]
    gcJobPending,       \* [Blobs -> BOOLEAN]
    routeState,         \* [Routes -> RouteStates]
    routeBlob,          \* [Routes -> Blobs \cup {"none"}]
    activeUploadLock,   \* [Workers -> {NoLock} \cup [op: {"fresh","dedup"}, blob: Blobs, route: Routes]]
    gcPhase,            \* [Workers -> GCPhases]
    gcTarget,           \* [Workers -> Blobs \cup {"none"}]
    gcCrashes           \* 0..MaxGCCrashes

vars == <<
    blobStatus, refCount, physicalExists, graceElapsed, gcJobPending,
    routeState, routeBlob, activeUploadLock, gcPhase, gcTarget, gcCrashes
>>

ActiveRoutesFor(b) ==
    {r \in Routes : routeState[r] = "active" /\ routeBlob[r] = b}

RouteReservedByWorker(r) ==
    \E w \in Workers : activeUploadLock[w].op /= "none" /\ activeUploadLock[w].route = r

BlobReservedForFreshUpload(b) ==
    \E w \in Workers :
        activeUploadLock[w].op = "fresh" /\ activeUploadLock[w].blob = b

TypeOK ==
    /\ blobStatus \in [Blobs -> BlobStatuses]
    /\ refCount \in [Blobs -> 0..Cardinality(Routes)]
    /\ physicalExists \in [Blobs -> BOOLEAN]
    /\ graceElapsed \in [Blobs -> BOOLEAN]
    /\ gcJobPending \in [Blobs -> BOOLEAN]
    /\ routeState \in [Routes -> RouteStates]
    /\ routeBlob \in [Routes -> Blobs \cup {"none"}]
    /\ DOMAIN activeUploadLock = Workers
    /\ \A w \in Workers :
        activeUploadLock[w] = NoLock
        \/ activeUploadLock[w] \in [op: {"fresh", "dedup"}, blob: Blobs, route: Routes]
    /\ gcPhase \in [Workers -> GCPhases]
    /\ gcTarget \in [Workers -> Blobs \cup {"none"}]
    /\ gcCrashes \in 0..MaxGCCrashes

Init ==
    /\ blobStatus = [b \in Blobs |-> "absent"]
    /\ refCount = [b \in Blobs |-> 0]
    /\ physicalExists = [b \in Blobs |-> FALSE]
    /\ graceElapsed = [b \in Blobs |-> FALSE]
    /\ gcJobPending = [b \in Blobs |-> FALSE]
    /\ routeState = [r \in Routes |-> "free"]
    /\ routeBlob = [r \in Routes |-> "none"]
    /\ activeUploadLock = [w \in Workers |-> NoLock]
    /\ gcPhase = [w \in Workers |-> "idle"]
    /\ gcTarget = [w \in Workers |-> "none"]
    /\ gcCrashes = 0

\* Worker acquires upload lock for a new or previously deleted blob & free route.
StartFreshUpload(w, b, r) ==
    /\ activeUploadLock[w].op = "none"
    /\ gcPhase[w] = "idle"
    /\ blobStatus[b] \in {"absent", "deleted"}
    /\ ~BlobReservedForFreshUpload(b)
    /\ routeState[r] = "free"
    /\ ~RouteReservedByWorker(r)
    /\ activeUploadLock' = [activeUploadLock EXCEPT ![w] = [op |-> "fresh", blob |-> b, route |-> r]]
    /\ UNCHANGED <<blobStatus, refCount, physicalExists, graceElapsed, gcJobPending,
                   routeState, routeBlob, gcPhase, gcTarget, gcCrashes>>

\* Upload commits physical object + file_blobs(ref_count=1, active) + photo_routes(active).
CommitFreshUpload(w) ==
    /\ activeUploadLock[w].op = "fresh"
    /\ LET b == activeUploadLock[w].blob
           r == activeUploadLock[w].route
       IN /\ physicalExists' = [physicalExists EXCEPT ![b] = TRUE]
          /\ blobStatus' = [blobStatus EXCEPT ![b] = "active"]
          /\ refCount' = [refCount EXCEPT ![b] = 1]
          /\ graceElapsed' = [graceElapsed EXCEPT ![b] = FALSE]
          /\ routeState' = [routeState EXCEPT ![r] = "active"]
          /\ routeBlob' = [routeBlob EXCEPT ![r] = b]
          /\ activeUploadLock' = [activeUploadLock EXCEPT ![w] = NoLock]
    /\ UNCHANGED <<gcJobPending, gcPhase, gcTarget, gcCrashes>>

\* Worker finds an active blob for dedup preflight before entering commit transaction.
StartDedupUpload(w, b, r) ==
    /\ activeUploadLock[w].op = "none"
    /\ gcPhase[w] = "idle"
    /\ blobStatus[b] = "active"
    /\ routeState[r] = "free"
    /\ ~RouteReservedByWorker(r)
    /\ activeUploadLock' = [activeUploadLock EXCEPT ![w] = [op |-> "dedup", blob |-> b, route |-> r]]
    /\ UNCHANGED <<blobStatus, refCount, physicalExists, graceElapsed, gcJobPending,
                   routeState, routeBlob, gcPhase, gcTarget, gcCrashes>>

\* Dedup commit executes UPDATE file_blobs SET ref_count = ref_count + 1 WHERE status = 'active'.
\* If the blob became orphan/deleted concurrently, the SQL WHERE guard rejects attachment cleanly.
CommitDedupUpload(w) ==
    /\ activeUploadLock[w].op = "dedup"
    /\ LET b == activeUploadLock[w].blob
           r == activeUploadLock[w].route
       IN IF blobStatus[b] = "active"
          THEN /\ refCount' = [refCount EXCEPT ![b] = refCount[b] + 1]
               /\ routeState' = [routeState EXCEPT ![r] = "active"]
               /\ routeBlob' = [routeBlob EXCEPT ![r] = b]
               /\ activeUploadLock' = [activeUploadLock EXCEPT ![w] = NoLock]
               /\ UNCHANGED <<blobStatus, physicalExists, graceElapsed, gcJobPending, gcPhase, gcTarget, gcCrashes>>
          ELSE /\ activeUploadLock' = [activeUploadLock EXCEPT ![w] = NoLock]
               /\ UNCHANGED <<blobStatus, refCount, physicalExists, graceElapsed, gcJobPending,
                              routeState, routeBlob, gcPhase, gcTarget, gcCrashes>>

\* Soft-delete an active photo_route; mark blob orphan when ref_count reaches 0.
SoftDeleteRoute(r) ==
    /\ routeState[r] = "active"
    /\ LET b == routeBlob[r]
           newRef == refCount[b] - 1
       IN /\ routeState' = [routeState EXCEPT ![r] = "soft_deleted"]
          /\ refCount' = [refCount EXCEPT ![b] = newRef]
          /\ IF newRef = 0
             THEN /\ blobStatus' = [blobStatus EXCEPT ![b] = "orphan"]
                  /\ graceElapsed' = [graceElapsed EXCEPT ![b] = FALSE]
             ELSE /\ UNCHANGED <<blobStatus, graceElapsed>>
    /\ UNCHANGED <<physicalExists, gcJobPending, routeBlob, activeUploadLock, gcPhase, gcTarget, gcCrashes>>

\* Grace period elapses for an orphan blob.
ElapseGracePeriod(b) ==
    /\ blobStatus[b] = "orphan"
    /\ ~graceElapsed[b]
    /\ graceElapsed' = [graceElapsed EXCEPT ![b] = TRUE]
    /\ UNCHANGED <<blobStatus, refCount, physicalExists, gcJobPending,
                   routeState, routeBlob, activeUploadLock, gcPhase, gcTarget, gcCrashes>>

\* Sweep (`scan_and_enqueue_orphans`) enqueues delete_orphan_blob after grace period.
SweepOrphans(b) ==
    /\ blobStatus[b] = "orphan"
    /\ refCount[b] = 0
    /\ graceElapsed[b]
    /\ ~gcJobPending[b]
    /\ gcJobPending' = [gcJobPending EXCEPT ![b] = TRUE]
    /\ UNCHANGED <<blobStatus, refCount, physicalExists, graceElapsed,
                   routeState, routeBlob, activeUploadLock, gcPhase, gcTarget, gcCrashes>>

\* GC step 1 (`delete_orphan_blob` / `purge_orphan`): verify ref_count = 0 & activeRoutes = 0,
\* idempotently delete physical object (tolerates already-absent object on retry after crash).
GCDeletePhysical(w, b) ==
    /\ activeUploadLock[w].op = "none"
    /\ gcPhase[w] = "idle"
    /\ gcJobPending[b]
    /\ blobStatus[b] = "orphan"
    /\ refCount[b] = 0
    /\ ActiveRoutesFor(b) = {}
    /\ ~(\E w2 \in Workers : gcTarget[w2] = b)
    /\ physicalExists' = [physicalExists EXCEPT ![b] = FALSE]
    /\ gcPhase' = [gcPhase EXCEPT ![w] = "physical_deleted"]
    /\ gcTarget' = [gcTarget EXCEPT ![w] = b]
    /\ UNCHANGED <<blobStatus, refCount, graceElapsed, gcJobPending,
                   routeState, routeBlob, activeUploadLock, gcCrashes>>

\* Crash between physical delete and DB row reclaim: worker resets while gcJobPending stays TRUE
\* so a retry worker re-runs idempotent `purge_orphan` and finishes deleting the DB rows.
GCCrashBeforeReclaim(w) ==
    /\ gcPhase[w] = "physical_deleted"
    /\ gcCrashes < MaxGCCrashes
    /\ gcCrashes' = gcCrashes + 1
    /\ gcPhase' = [gcPhase EXCEPT ![w] = "idle"]
    /\ gcTarget' = [gcTarget EXCEPT ![w] = "none"]
    /\ UNCHANGED <<blobStatus, refCount, physicalExists, graceElapsed, gcJobPending,
                   routeState, routeBlob, activeUploadLock>>

\* GC step 2: under FOR UPDATE re-verify ref_count = 0, purge soft-deleted routes, delete file_blobs row.
GCReclaimDBRows(w) ==
    /\ gcPhase[w] = "physical_deleted"
    /\ LET b == gcTarget[w]
       IN /\ b /= "none"
          /\ refCount[b] = 0
          /\ blobStatus' = [blobStatus EXCEPT ![b] = "deleted"]
          /\ gcJobPending' = [gcJobPending EXCEPT ![b] = FALSE]
          /\ routeState' = [r \in Routes |->
                IF routeBlob[r] = b /\ routeState[r] = "soft_deleted"
                THEN "purged"
                ELSE routeState[r]]
          /\ routeBlob' = [r \in Routes |->
                IF routeBlob[r] = b /\ routeState[r] = "soft_deleted"
                THEN "none"
                ELSE routeBlob[r]]
          /\ gcPhase' = [gcPhase EXCEPT ![w] = "idle"]
          /\ gcTarget' = [gcTarget EXCEPT ![w] = "none"]
    /\ UNCHANGED <<refCount, physicalExists, graceElapsed, activeUploadLock, gcCrashes>>

TerminalIdle ==
    /\ \A r \in Routes : routeState[r] = "purged"
    /\ \A b \in Blobs : blobStatus[b] \in {"absent", "deleted"}
    /\ \A w \in Workers : activeUploadLock[w].op = "none" /\ gcPhase[w] = "idle"
    /\ UNCHANGED vars

Next ==
    \/ \E w \in Workers, b \in Blobs, r \in Routes :
        StartFreshUpload(w, b, r) \/ StartDedupUpload(w, b, r)
    \/ \E w \in Workers :
        CommitFreshUpload(w) \/ CommitDedupUpload(w) \/ GCCrashBeforeReclaim(w) \/ GCReclaimDBRows(w)
    \/ \E r \in Routes : SoftDeleteRoute(r)
    \/ \E b \in Blobs : ElapseGracePeriod(b) \/ SweepOrphans(b)
    \/ \E w \in Workers, b \in Blobs : GCDeletePhysical(w, b)
    \/ TerminalIdle

Spec == Init /\ [][Next]_vars

FairSpec ==
    Spec
    /\ \A wf1 \in Workers : WF_vars(CommitFreshUpload(wf1))
    /\ \A wf2 \in Workers : WF_vars(CommitDedupUpload(wf2))
    /\ \A bf1 \in Blobs : WF_vars(ElapseGracePeriod(bf1))
    /\ \A bf2 \in Blobs : WF_vars(SweepOrphans(bf2))
    /\ \A wf3 \in Workers, bf3 \in Blobs : WF_vars(GCDeletePhysical(wf3, bf3))
    /\ \A wf4 \in Workers : WF_vars(GCReclaimDBRows(wf4))

\* Safety Invariant 1: Physical blob is never deleted while any active route or active blob exists.
NoUseAfterFree ==
    \A b \in Blobs :
        (ActiveRoutesFor(b) /= {} \/ blobStatus[b] = "active") => physicalExists[b]

\* Safety Invariant 2: file_blobs.ref_count always equals exact count of active photo_routes.
RefCountConsistent ==
    \A b \in Blobs : refCount[b] = Cardinality(ActiveRoutesFor(b))

\* Liveness Property: Once all routes are soft-deleted (blob becomes orphan), GC eventually reclaims it.
NoLeakedBlob ==
    \A b \in Blobs :
        (blobStatus[b] = "orphan") ~> (blobStatus[b] = "deleted" /\ ~physicalExists[b])

\* Non-vacuity witness (refuted by TLC in tlc-non-vacuous): proves GC reclamation actually runs.
NotWitnessGcReclaimed == \A b \in Blobs : blobStatus[b] # "deleted"
=============================================================================
