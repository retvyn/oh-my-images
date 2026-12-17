----------------------- MODULE object_key_lease_gc -----------------------
(*
 * Formal TLA+ specification of deterministic object-key leases and orphan GC
 * (`orphan.rs (delete_orphan_blob)`, `common.rs (purge_orphan, reserve_key,
 * DEL_ORPHAN_Q)`, `upload.rs (upload_staged)`, `worker.rs (cleanup_expired_ledgers)`).
 * Covers D5-03 stale-worker ABA deletion of a live re-uploaded blob and D5-04
 * crash-after-PUT reclamation via `object_key_lease` (`lease_expires_at`).
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,                    \* e.g. {"w1", "w2"}
    MaxGen,                     \* e.g. 3 (1 = initial orphanable blob, 2..3 = re-uploads)
    MaxCrashes,                 \* e.g. 1 (bounded crash-after-reserve/PUT fault budget)
    MaxExpiries,                \* e.g. 1 (bounded live-lease expiry/stall fault budget)
    MaxTok,                     \* e.g. 6 (>= 1 + MaxExpiries + (MaxGen - 1) + MaxCrashes)
    HoldLeaseAcrossPurge,       \* when FALSE: reproduces D5-03 ABA deleting live blob_2
    ReclaimObjectOnLeaseExpiry  \* when FALSE: reproduces D5-04 leaked object on crash-after-PUT

Gens       == 1..MaxGen
BlobStates == {"absent", "active", "orphan"}
Owners     == {"none", "uploader", "sweeper"} \cup Workers
LeaseKinds == {"none", "purge", "upload", "sweep"}

VARIABLES
    blobStatus, physGen, nextGen, leaseOwner, leaseKind, leaseTok, leaseExpired,
    nextTok, wPhase, wTok, upPhase, upGen, sweepPhase, sweepTok,
    crashesUsed, expiriesUsed, abaFenced, crashReclaimed

leaseVars == <<leaseOwner, leaseKind, leaseTok, leaseExpired>>
gcVars    == <<wPhase, wTok>>
upVars    == <<upPhase, upGen>>
swVars    == <<sweepPhase, sweepTok>>
faultVars == <<crashesUsed, expiriesUsed>>
witVars   == <<abaFenced, crashReclaimed>>
vars      == <<blobStatus, physGen, nextGen, leaseOwner, leaseKind, leaseTok,
               leaseExpired, nextTok, wPhase, wTok, upPhase, upGen,
               sweepPhase, sweepTok, crashesUsed, expiriesUsed, abaFenced, crashReclaimed>>

ReleaseLease ==
    /\ leaseOwner' = "none" /\ leaseKind' = "none"
    /\ leaseTok' = 0        /\ leaseExpired' = FALSE

AcquireLease(owner, kind) ==
    /\ nextTok <= MaxTok
    /\ leaseOwner' = owner /\ leaseKind' = kind
    /\ leaseTok' = nextTok /\ leaseExpired' = FALSE
    /\ nextTok' = nextTok + 1

TypeOK ==
    /\ blobStatus \in [Gens -> BlobStates]
    /\ physGen \in 0..MaxGen
    /\ nextGen \in 2..(MaxGen + 1)
    /\ leaseOwner \in Owners /\ leaseKind \in LeaseKinds
    /\ leaseTok \in 0..MaxTok /\ leaseExpired \in BOOLEAN
    /\ nextTok \in 1..(MaxTok + 1)
    /\ wPhase \in [Workers -> {"idle", "purging", "deleted"}]
    /\ wTok \in [Workers -> 0..MaxTok]
    /\ upPhase \in {"idle", "reserved", "put", "done"} /\ upGen \in 0..MaxGen
    /\ sweepPhase \in {"idle", "claimed"} /\ sweepTok \in 0..MaxTok
    /\ crashesUsed \in 0..MaxCrashes /\ expiriesUsed \in 0..MaxExpiries
    /\ abaFenced \in BOOLEAN /\ crashReclaimed \in BOOLEAN

Init ==
    /\ blobStatus = [g \in Gens |-> IF g = 1 THEN "active" ELSE "absent"]
    /\ physGen = 1 /\ nextGen = 2
    /\ leaseOwner = "none" /\ leaseKind = "none" /\ leaseTok = 0 /\ leaseExpired = FALSE
    /\ nextTok = 1
    /\ wPhase = [w \in Workers |-> "idle"] /\ wTok = [w \in Workers |-> 0]
    /\ upPhase = "idle" /\ upGen = 0
    /\ sweepPhase = "idle" /\ sweepTok = 0
    /\ crashesUsed = 0 /\ expiriesUsed = 0
    /\ abaFenced = FALSE /\ crashReclaimed = FALSE

\* `delete_orphan_blob`: mark soft-deleted blob_1 orphan and (when fixed) acquire/renew lease.
GcClaim(w) ==
    /\ wPhase[w] = "idle" /\ blobStatus[1] \in {"active", "orphan"}
    /\ IF HoldLeaseAcrossPurge THEN
          /\ leaseOwner = "none" \/ (leaseExpired /\ leaseKind = "purge")
          /\ AcquireLease(w, "purge")
          /\ wTok' = [wTok EXCEPT ![w] = nextTok]
       ELSE
          /\ leaseOwner = "none"
          /\ UNCHANGED <<leaseVars, nextTok, wTok>>
    /\ blobStatus' = [blobStatus EXCEPT ![1] = "orphan"]
    /\ wPhase' = [wPhase EXCEPT ![w] = "purging"]
    /\ UNCHANGED <<physGen, nextGen, upVars, swVars, faultVars, witVars>>

\* `purge_orphan`: delete physical object K, checking lease owner/token fence when enabled.
GcDelete(w) ==
    /\ wPhase[w] = "purging"
    /\ IF (~HoldLeaseAcrossPurge) \/ (leaseOwner = w /\ leaseTok = wTok[w] /\ ~leaseExpired) THEN
          /\ physGen' = 0
          /\ wPhase' = [wPhase EXCEPT ![w] = "deleted"]
          /\ UNCHANGED <<wTok, abaFenced>>
       ELSE
          /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
          /\ wTok' = [wTok EXCEPT ![w] = 0]
          /\ abaFenced' = (abaFenced \/ \E g \in 2..MaxGen : blobStatus[g] = "active")
          /\ UNCHANGED physGen
    /\ UNCHANGED <<blobStatus, nextGen, leaseVars, nextTok, upVars, swVars, faultVars, crashReclaimed>>

\* `DEL_ORPHAN_Q`: delete blob_1 row and release `object_key_lease` while fence is still valid.
GcCommitDeleteRow(w) ==
    /\ wPhase[w] = "deleted"
    /\ LET owns == HoldLeaseAcrossPurge /\ leaseOwner = w /\ leaseTok = wTok[w] /\ ~leaseExpired IN
       IF (~HoldLeaseAcrossPurge) \/ owns THEN
          /\ blobStatus' = IF blobStatus[1] = "orphan" THEN [blobStatus EXCEPT ![1] = "absent"] ELSE blobStatus
          /\ IF owns THEN ReleaseLease ELSE UNCHANGED leaseVars
       ELSE UNCHANGED <<blobStatus, leaseVars>>
    /\ wPhase' = [wPhase EXCEPT ![w] = "idle"] /\ wTok' = [wTok EXCEPT ![w] = 0]
    /\ UNCHANGED <<physGen, nextGen, nextTok, upVars, swVars, faultVars, witVars>>

\* `reserve_key`: reserve deterministic key K when no DB blob row or active lease exists.
UpReserve ==
    /\ upPhase = "idle" /\ nextGen <= MaxGen
    /\ \A g \in Gens : blobStatus[g] = "absent"
    /\ leaseOwner = "none" \/ (leaseExpired /\ leaseKind = "sweep")
    /\ AcquireLease("uploader", "upload")
    /\ upPhase' = "reserved" /\ upGen' = nextGen /\ nextGen' = nextGen + 1
    /\ UNCHANGED <<blobStatus, physGen, gcVars, swVars, faultVars, witVars>>

\* `drv.put(K, gen)`: write physical object for reserved generation.
UpPut ==
    /\ upPhase = "reserved"
    /\ upPhase' = "put" /\ physGen' = upGen
    /\ UNCHANGED <<blobStatus, nextGen, leaseVars, nextTok, gcVars, upGen, swVars, faultVars, witVars>>

\* Commit `file_blobs` row and release upload lease.
UpCommit ==
    /\ upPhase = "put"
    /\ blobStatus' = [blobStatus EXCEPT ![upGen] = "active"]
    /\ upPhase' = "done" /\ upGen' = 0 /\ ReleaseLease
    /\ UNCHANGED <<physGen, nextGen, nextTok, gcVars, swVars, faultVars, witVars>>

\* Uploader crashes after `reserve_key` (or after `drv.put`) before `tx.commit()`.
UpCrash ==
    /\ upPhase \in {"reserved", "put"} /\ crashesUsed < MaxCrashes
    /\ crashesUsed' = crashesUsed + 1 /\ upPhase' = "idle" /\ upGen' = 0
    /\ UNCHANGED <<blobStatus, physGen, nextGen, leaseVars, nextTok, gcVars, swVars, expiriesUsed, witVars>>

\* Abandoned upload lease eventually passes `idempotency_keys.lease_expires_at`.
ExpireAbandonedUploadLease ==
    /\ leaseOwner = "uploader" /\ upPhase = "idle" /\ ~leaseExpired
    /\ leaseExpired' = TRUE
    /\ UNCHANGED <<blobStatus, physGen, nextGen, leaseOwner, leaseKind, leaseTok,
                   nextTok, gcVars, upVars, swVars, faultVars, witVars>>

\* Bounded fault: live purge or sweep worker stalls past `lease_expires_at`.
ExpireLiveLease ==
    /\ leaseOwner \in (Workers \cup {"sweeper"}) /\ ~leaseExpired /\ expiriesUsed < MaxExpiries
    /\ expiriesUsed' = expiriesUsed + 1 /\ leaseExpired' = TRUE
    /\ UNCHANGED <<blobStatus, physGen, nextGen, leaseOwner, leaseKind, leaseTok,
                   nextTok, gcVars, upVars, swVars, crashesUsed, witVars>>

\* `cleanup_expired_ledgers`: claim an expired upload/sweep lease with a fresh token.
SweepClaim ==
    /\ sweepPhase = "idle" /\ leaseExpired /\ leaseKind \in {"upload", "sweep"}
    /\ AcquireLease("sweeper", "sweep")
    /\ sweepPhase' = "claimed" /\ sweepTok' = nextTok
    /\ UNCHANGED <<blobStatus, physGen, nextGen, gcVars, upVars, faultVars, witVars>>

\* Reclaim uncommitted physical object under valid sweeper fence, then remove lease.
SweepFinish ==
    /\ sweepPhase = "claimed"
    /\ IF leaseOwner = "sweeper" /\ leaseTok = sweepTok /\ ~leaseExpired THEN
          /\ physGen' = IF ReclaimObjectOnLeaseExpiry THEN 0 ELSE physGen
          /\ crashReclaimed' = (crashReclaimed \/ (ReclaimObjectOnLeaseExpiry /\ physGen # 0))
          /\ ReleaseLease
       ELSE UNCHANGED <<physGen, crashReclaimed, leaseVars>>
    /\ sweepPhase' = "idle" /\ sweepTok' = 0
    /\ UNCHANGED <<blobStatus, nextGen, nextTok, gcVars, upVars, faultVars, abaFenced>>

Done ==
    /\ \A w \in Workers : wPhase[w] = "idle"
    /\ upPhase \in {"idle", "done"} /\ sweepPhase = "idle"
    /\ leaseOwner = "none" /\ blobStatus[1] = "absent"
    /\ UNCHANGED vars

Next ==
    \/ \E w \in Workers : GcClaim(w) \/ GcDelete(w) \/ GcCommitDeleteRow(w)
    \/ UpReserve \/ UpPut \/ UpCommit \/ UpCrash
    \/ ExpireAbandonedUploadLease \/ ExpireLiveLease
    \/ SweepClaim \/ SweepFinish \/ Done

Fairness ==
    /\ \A w \in Workers :
        WF_vars(GcClaim(w)) /\ WF_vars(GcDelete(w)) /\ WF_vars(GcCommitDeleteRow(w))
    /\ WF_vars(UpPut) /\ WF_vars(UpCommit)
    /\ WF_vars(ExpireAbandonedUploadLease)
    /\ WF_vars(SweepClaim) /\ WF_vars(SweepFinish)

Spec == Init /\ [][Next]_vars /\ Fairness

NoLiveObjectDeleted == \A g \in Gens : blobStatus[g] = "active" => physGen = g

AtMostOneActiveBlobForKey == Cardinality({g \in Gens : blobStatus[g] = "active"}) <= 1

NoLeakedPhysicalObject ==
    <>[] ((physGen = 0 /\ \A g \in Gens : blobStatus[g] = "absent")
          \/ (\E g \in Gens : blobStatus[g] = "active" /\ physGen = g
              /\ \A g2 \in Gens : g2 # g => blobStatus[g2] = "absent"))

NotWitnessAbaOrCrashReclaimed == ~(abaFenced /\ crashReclaimed)
===============================================================================
