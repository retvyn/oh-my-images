---------------------- MODULE delivery_cache_coherence ----------------------
(*
 * Multi-tier delivery cache coherence across `PhotoService::delivery_cache`
 * (`crates/omi-svc-media/src/photo.rs`), `CloudCache` (`crates/omi-media/src/cloud_cache.rs`,
 * `crates/omi-server/src/handler/delivery.rs`), and cross-node `pg_notify` +
 * `ListenHub` reconnect flush (`crates/omi-core/src/db.rs`).
 *
 * Regression toggles (each yields a TLC counterexample when FALSE):
 *   - `EpochFenceEnabled`: when FALSE, stale read overwrites invalidated cache.
 *   - `EvictDeliveryFirst` (CE-G1): when FALSE, evicting `CloudCache` before
 *     `delivery_cache` lets a reader poison `CloudCache` at the new epoch.
 *   - `DiskEpochFence` (CE-G2): when FALSE, concurrent reader promotes stale
 *     disk entry without checking `.meta` epoch against `cloudEpoch`.
 *   - `RejectForeignBootNonce` (F-07): when FALSE, `Disk::read` accepts a disk
 *     entry from a prior boot nonce at epoch 0 after restart.
 *   - `ReconnectFlushAll` (CE-G3): when FALSE, reconnect flush skips `CloudCache`.
 *   - `AlwaysInvalidateOnFlip` (CE-G4): when FALSE, downstream error after
 *     visibility flip skips invalidation.
 *   - `SingleflightAndPrivateFence` (CE-G7): when FALSE, stale singleflight leader
 *     shares `cloudEpoch` key with fresh followers and private transforms write
 *     into shared `CloudCache`.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Nodes,                       \* e.g. {"n1", "n2"}
    Readers,                     \* e.g. {"r1"}
    EpochFenceEnabled,           \* FALSE reproduces stale read write-back
    EvictDeliveryFirst,          \* FALSE reproduces CE-G1 (wrong eviction order)
    DiskEpochFence,              \* FALSE reproduces CE-G2 (disk write-back TOCTOU promotion)
    RejectForeignBootNonce,      \* FALSE reproduces F-07 (foreign boot nonce accepted at epoch 0)
    ReconnectFlushAll,           \* FALSE reproduces CE-G3 (reconnect skips CloudCache)
    AlwaysInvalidateOnFlip,      \* FALSE reproduces CE-G4 (error skips invalidation)
    SingleflightAndPrivateFence  \* FALSE reproduces CE-G7 (epochless SF key + shared private cache)

DbStates     == {"public", "private", "blocked"}
CacheStates  == {"empty", "public", "private_leaked"}
ReaderPhases == {"idle", "fetched_db", "fetched_cloud", "disk_written"}
MaxEpoch     == 6

VARIABLES
    dbState,            \* DbStates
    delivEpoch,         \* [Nodes -> 0..MaxEpoch]
    cloudEpoch,         \* [Nodes -> 0..MaxEpoch]
    delivCache,         \* [Nodes -> CacheStates]
    cloudMem,           \* [Nodes -> CacheStates]
    cloudDisk,          \* [Nodes -> CacheStates]
    cloudDiskEpoch,     \* [Nodes -> 0..MaxEpoch]
    diskForeignNonce,   \* [Nodes -> BOOLEAN]: TRUE when disk file belongs to a prior process boot
    pendingNotify,      \* [Nodes -> BOOLEAN]
    pendingCloudEvict,  \* [Nodes -> BOOLEAN]
    pendingDelivEvict,  \* [Nodes -> BOOLEAN]
    listenDropped,      \* [Nodes -> BOOLEAN]
    dropsUsed,          \* 0..1 (shared fault budget for ListenDisconnect / NodeReboot)
    rPhase,             \* [Readers -> ReaderPhases]
    rNode,              \* [Readers -> Nodes]
    rSnap,              \* [Readers -> DbStates]
    rDelivEpoch,        \* [Readers -> 0..MaxEpoch]
    rCloudEpoch,        \* [Readers -> 0..MaxEpoch]
    mutated,            \* BOOLEAN
    privateBypassed,    \* BOOLEAN (private transform served via bypass buffer)
    maxObservedVer,     \* [Nodes -> 0..2]
    monotonicViolation, \* BOOLEAN
    staleWritesFenced   \* BOOLEAN (non-vacuity witness)

vars == <<
    dbState, delivEpoch, cloudEpoch, delivCache, cloudMem, cloudDisk, cloudDiskEpoch,
    diskForeignNonce, pendingNotify, pendingCloudEvict, pendingDelivEvict, listenDropped,
    dropsUsed, rPhase, rNode, rSnap, rDelivEpoch, rCloudEpoch, mutated, privateBypassed,
    maxObservedVer, monotonicViolation, staleWritesFenced
>>

Bump(e) == IF e < MaxEpoch THEN e + 1 ELSE e

DiskEntryValid(n) ==
    /\ cloudDisk[n] = "public"
    /\ (~DiskEpochFence \/ cloudDiskEpoch[n] >= cloudEpoch[n])
    /\ (~RejectForeignBootNonce \/ ~diskForeignNonce[n])

TypeOK ==
    /\ dbState \in DbStates
    /\ delivEpoch \in [Nodes -> 0..MaxEpoch]
    /\ cloudEpoch \in [Nodes -> 0..MaxEpoch]
    /\ delivCache \in [Nodes -> CacheStates]
    /\ cloudMem \in [Nodes -> CacheStates]
    /\ cloudDisk \in [Nodes -> CacheStates]
    /\ cloudDiskEpoch \in [Nodes -> 0..MaxEpoch]
    /\ diskForeignNonce \in [Nodes -> BOOLEAN]
    /\ pendingNotify \in [Nodes -> BOOLEAN]
    /\ pendingCloudEvict \in [Nodes -> BOOLEAN]
    /\ pendingDelivEvict \in [Nodes -> BOOLEAN]
    /\ listenDropped \in [Nodes -> BOOLEAN]
    /\ dropsUsed \in 0..1
    /\ rPhase \in [Readers -> ReaderPhases]
    /\ rNode \in [Readers -> Nodes]
    /\ rSnap \in [Readers -> DbStates]
    /\ rDelivEpoch \in [Readers -> 0..MaxEpoch]
    /\ rCloudEpoch \in [Readers -> 0..MaxEpoch]
    /\ mutated \in BOOLEAN
    /\ privateBypassed \in BOOLEAN
    /\ maxObservedVer \in [Nodes -> 0..2]
    /\ monotonicViolation \in BOOLEAN
    /\ staleWritesFenced \in BOOLEAN

Init ==
    /\ dbState = "public"
    /\ delivEpoch = [n \in Nodes |-> 0]
    /\ cloudEpoch = [n \in Nodes |-> 0]
    /\ delivCache = [n \in Nodes |-> "empty"]
    /\ cloudMem = [n \in Nodes |-> "empty"]
    /\ cloudDisk = [n \in Nodes |-> "empty"]
    /\ cloudDiskEpoch = [n \in Nodes |-> 0]
    /\ diskForeignNonce = [n \in Nodes |-> FALSE]
    /\ pendingNotify = [n \in Nodes |-> FALSE]
    /\ pendingCloudEvict = [n \in Nodes |-> FALSE]
    /\ pendingDelivEvict = [n \in Nodes |-> FALSE]
    /\ listenDropped = [n \in Nodes |-> FALSE]
    /\ dropsUsed = 0
    /\ rPhase = [r \in Readers |-> "idle"]
    /\ rNode = [r \in Readers |-> CHOOSE n \in Nodes : TRUE]
    /\ rSnap = [r \in Readers |-> "public"]
    /\ rDelivEpoch = [r \in Readers |-> 0]
    /\ rCloudEpoch = [r \in Readers |-> 0]
    /\ mutated = FALSE
    /\ privateBypassed = FALSE
    /\ maxObservedVer = [n \in Nodes |-> 0]
    /\ monotonicViolation = FALSE
    /\ staleWritesFenced = FALSE

ReaderStartDbLookup(r, n) ==
    /\ rPhase[r] = "idle"
    /\ (r = "r2" => rPhase["r1"] /= "idle") \* canonical activation symmetry breaking
    /\ delivCache[n] = "empty"
    /\ rPhase' = [rPhase EXCEPT ![r] = "fetched_db"]
    /\ rNode' = [rNode EXCEPT ![r] = n]
    /\ rSnap' = [rSnap EXCEPT ![r] = dbState]
    /\ rDelivEpoch' = [rDelivEpoch EXCEPT ![r] = delivEpoch[n]]
    /\ UNCHANGED <<dbState, delivEpoch, cloudEpoch, delivCache, cloudMem, cloudDisk, cloudDiskEpoch,
                   diskForeignNonce, pendingNotify, pendingCloudEvict, pendingDelivEvict, listenDropped,
                   dropsUsed, rCloudEpoch, mutated, privateBypassed, maxObservedVer, monotonicViolation,
                   staleWritesFenced>>

ReaderCommitDbCache(r) ==
    /\ rPhase[r] = "fetched_db"
    /\ LET n == rNode[r]
           fenced == EpochFenceEnabled /\ (delivEpoch[n] /= rDelivEpoch[r])
       IN
        /\ delivCache' = IF rSnap[r] = "public" /\ ~fenced
                         THEN [delivCache EXCEPT ![n] = "public"]
                         ELSE delivCache
        /\ staleWritesFenced' = (staleWritesFenced \/ (rSnap[r] = "public" /\ fenced))
        /\ rPhase' = [rPhase EXCEPT ![r] = "idle"]
        /\ UNCHANGED <<dbState, delivEpoch, cloudEpoch, cloudMem, cloudDisk, cloudDiskEpoch,
                       diskForeignNonce, pendingNotify, pendingCloudEvict, pendingDelivEvict, listenDropped,
                       dropsUsed, rNode, rSnap, rDelivEpoch, rCloudEpoch, mutated, privateBypassed,
                       maxObservedVer, monotonicViolation>>

ReaderStartCloudFill(r, n) ==
    /\ rPhase[r] = "idle"
    /\ (r = "r2" => rPhase["r1"] /= "idle") \* canonical activation symmetry breaking
    /\ (delivCache[n] = "public" \/ dbState = "public")
    /\ cloudMem[n] = "empty"
    /\ rPhase' = [rPhase EXCEPT ![r] = "fetched_cloud"]
    /\ rNode' = [rNode EXCEPT ![r] = n]
    /\ rSnap' = [rSnap EXCEPT ![r] = "public"]
    /\ rCloudEpoch' = [rCloudEpoch EXCEPT ![r] = cloudEpoch[n]]
    /\ UNCHANGED <<dbState, delivEpoch, cloudEpoch, delivCache, cloudMem, cloudDisk, cloudDiskEpoch,
                   diskForeignNonce, pendingNotify, pendingCloudEvict, pendingDelivEvict, listenDropped,
                   dropsUsed, rDelivEpoch, mutated, privateBypassed, maxObservedVer, monotonicViolation,
                   staleWritesFenced>>

\* Step A: Transform writes file to disk cache outside write_mu with current boot nonce.
ReaderWriteDisk(r) ==
    /\ rPhase[r] = "fetched_cloud"
    /\ LET n == rNode[r] IN
        /\ cloudDisk' = [cloudDisk EXCEPT ![n] = "public"]
        /\ cloudDiskEpoch' = [cloudDiskEpoch EXCEPT ![n] = rCloudEpoch[r]]
        /\ diskForeignNonce' = [diskForeignNonce EXCEPT ![n] = FALSE]
        /\ rPhase' = [rPhase EXCEPT ![r] = "disk_written"]
    /\ UNCHANGED <<dbState, delivEpoch, cloudEpoch, delivCache, cloudMem,
                   pendingNotify, pendingCloudEvict, pendingDelivEvict, listenDropped, dropsUsed,
                   rNode, rSnap, rDelivEpoch, rCloudEpoch, mutated, privateBypassed,
                   maxObservedVer, monotonicViolation, staleWritesFenced>>

\* Step B: Under write_mu, insert_fenced checks `rCloudEpoch[r] < cloudEpoch[n]`.
ReaderCommitCloudMem(r) ==
    /\ rPhase[r] \in {"fetched_cloud", "disk_written"}
    /\ LET n == rNode[r]
           fenced == EpochFenceEnabled /\ (rCloudEpoch[r] < cloudEpoch[n])
       IN
        /\ cloudMem' = IF ~fenced THEN [cloudMem EXCEPT ![n] = "public"] ELSE cloudMem
        /\ cloudDisk' = IF rPhase[r] = "disk_written" /\ fenced
                        THEN [cloudDisk EXCEPT ![n] = "empty"]
                        ELSE cloudDisk
        /\ staleWritesFenced' = (staleWritesFenced \/ fenced)
        /\ rPhase' = [rPhase EXCEPT ![r] = "idle"]
        /\ UNCHANGED <<dbState, delivEpoch, cloudEpoch, delivCache, cloudDiskEpoch, diskForeignNonce,
                       pendingNotify, pendingCloudEvict, pendingDelivEvict, listenDropped, dropsUsed,
                       rNode, rSnap, rDelivEpoch, rCloudEpoch, mutated, privateBypassed,
                       maxObservedVer, monotonicViolation>>

\* Concurrent reader hits cloudDisk and promotes to cloudMem (rejects & unlinks stale epoch or foreign nonce).
ReaderPromoteFromDisk(n) ==
    /\ cloudDisk[n] = "public"
    /\ cloudMem[n] = "empty"
    /\ IF ~DiskEntryValid(n) THEN
          /\ cloudDisk' = [cloudDisk EXCEPT ![n] = "empty"]
          /\ diskForeignNonce' = [diskForeignNonce EXCEPT ![n] = FALSE]
          /\ staleWritesFenced' = TRUE
          /\ UNCHANGED <<cloudMem>>
       ELSE
          /\ cloudMem' = [cloudMem EXCEPT ![n] = "public"]
          /\ UNCHANGED <<cloudDisk, diskForeignNonce, staleWritesFenced>>
    /\ UNCHANGED <<dbState, delivEpoch, cloudEpoch, delivCache, cloudDiskEpoch,
                   pendingNotify, pendingCloudEvict, pendingDelivEvict, listenDropped, dropsUsed,
                   rPhase, rNode, rSnap, rDelivEpoch, rCloudEpoch, mutated, privateBypassed,
                   maxObservedVer, monotonicViolation>>

\* CE-G7a: Fresh post-invalidation follower looks up singleflight entry at `cloudEpoch[n]`.
\* When SingleflightAndPrivateFence = TRUE, leader's key includes `rCloudEpoch[r]`, so follower misses.
\* When FALSE, leader's key is `cloudEpoch[n]`, so follower joins and receives stale v1 bytes.
SingleflightFollowerJoin(r) ==
    /\ rPhase[r] \in {"fetched_cloud", "disk_written"}
    /\ LET n == rNode[r]
           leaderKeyEpoch == IF SingleflightAndPrivateFence THEN rCloudEpoch[r] ELSE cloudEpoch[n]
           followerJoined == (leaderKeyEpoch = cloudEpoch[n])
       IN
        /\ rCloudEpoch[r] < cloudEpoch[n]
        /\ maxObservedVer[n] = 2
        /\ IF followerJoined THEN
              /\ ~monotonicViolation
              /\ monotonicViolation' = TRUE
              /\ UNCHANGED staleWritesFenced
           ELSE
              /\ ~staleWritesFenced
              /\ staleWritesFenced' = TRUE
              /\ UNCHANGED monotonicViolation
    /\ UNCHANGED <<dbState, delivEpoch, cloudEpoch, delivCache, cloudMem, cloudDisk, cloudDiskEpoch,
                   diskForeignNonce, pendingNotify, pendingCloudEvict, pendingDelivEvict, listenDropped,
                   dropsUsed, rPhase, rNode, rSnap, rDelivEpoch, rCloudEpoch, mutated, privateBypassed,
                   maxObservedVer>>

\* CE-G7b: Authorized owner transforms a `private` photo.
\* When SingleflightAndPrivateFence = TRUE, bypasses shared CloudCache; when FALSE, leaks into it.
PrivateCloudTransform(n) ==
    /\ dbState = "private"
    /\ cloudMem[n] = "empty"
    /\ ~privateBypassed
    /\ IF SingleflightAndPrivateFence THEN
          /\ privateBypassed' = TRUE
          /\ UNCHANGED <<cloudMem, cloudDisk, cloudDiskEpoch>>
       ELSE
          /\ cloudMem' = [cloudMem EXCEPT ![n] = "private_leaked"]
          /\ cloudDisk' = [cloudDisk EXCEPT ![n] = "private_leaked"]
          /\ cloudDiskEpoch' = [cloudDiskEpoch EXCEPT ![n] = cloudEpoch[n]]
          /\ UNCHANGED privateBypassed
    /\ UNCHANGED <<dbState, delivEpoch, cloudEpoch, delivCache, diskForeignNonce,
                   pendingNotify, pendingCloudEvict, pendingDelivEvict, listenDropped, dropsUsed,
                   rPhase, rNode, rSnap, rDelivEpoch, rCloudEpoch, mutated,
                   maxObservedVer, monotonicViolation, staleWritesFenced>>

\* Client HTTP GET /i/{short_key}
ClientServe(n) ==
    /\ LET servedVer == IF delivCache[n] = "public" \/ cloudMem[n] = "public" \/ DiskEntryValid(n)
                        THEN 1
                        ELSE IF dbState = "public" THEN 1 ELSE 2
           observedRevokeFromDb == (servedVer = 2 /\ maxObservedVer[n] < 2)
       IN
        /\ (maxObservedVer[n] /= servedVer \/ (servedVer < maxObservedVer[n] /\ ~monotonicViolation))
        /\ monotonicViolation' = (monotonicViolation \/ (servedVer < maxObservedVer[n]))
        /\ maxObservedVer' = [maxObservedVer EXCEPT ![n] = IF servedVer > @ THEN servedVer ELSE @]
        /\ delivEpoch' = IF EpochFenceEnabled /\ observedRevokeFromDb THEN [delivEpoch EXCEPT ![n] = Bump(@)] ELSE delivEpoch
        /\ cloudEpoch' = IF EpochFenceEnabled /\ observedRevokeFromDb THEN [cloudEpoch EXCEPT ![n] = Bump(@)] ELSE cloudEpoch
        /\ UNCHANGED <<dbState, delivCache, cloudMem, cloudDisk, cloudDiskEpoch, diskForeignNonce,
                       pendingNotify, pendingCloudEvict, pendingDelivEvict, listenDropped, dropsUsed,
                       rPhase, rNode, rSnap, rDelivEpoch, rCloudEpoch, mutated, privateBypassed,
                       staleWritesFenced>>

\* Mutation commits DB visibility='private'|'blocked', then runs 2-step local invalidation.
MutateStep1(n, targetState, downstreamErr) ==
    /\ ~mutated
    /\ dbState = "public"
    /\ targetState \in {"private", "blocked"}
    /\ downstreamErr \in (IF AlwaysInvalidateOnFlip THEN {FALSE} ELSE {FALSE, TRUE})
    /\ dbState' = targetState
    /\ mutated' = TRUE
    /\ IF downstreamErr THEN
          /\ UNCHANGED <<delivEpoch, cloudEpoch, delivCache, cloudMem, cloudDisk,
                         pendingNotify, pendingCloudEvict, pendingDelivEvict, maxObservedVer>>
       ELSE IF EvictDeliveryFirst THEN
          /\ delivEpoch' = [delivEpoch EXCEPT ![n] = Bump(@)]
          /\ delivCache' = [delivCache EXCEPT ![n] = "empty"]
          /\ pendingCloudEvict' = [pendingCloudEvict EXCEPT ![n] = TRUE]
          /\ pendingNotify' = [m \in Nodes |-> IF m = n THEN FALSE ELSE ~listenDropped[m]]
          /\ UNCHANGED <<cloudEpoch, cloudMem, cloudDisk, pendingDelivEvict, maxObservedVer>>
       ELSE
          /\ cloudEpoch' = [cloudEpoch EXCEPT ![n] = Bump(@)]
          /\ cloudMem' = [cloudMem EXCEPT ![n] = "empty"]
          /\ cloudDisk' = [cloudDisk EXCEPT ![n] = "empty"]
          /\ pendingDelivEvict' = [pendingDelivEvict EXCEPT ![n] = TRUE]
          /\ pendingNotify' = [m \in Nodes |-> IF m = n THEN FALSE ELSE ~listenDropped[m]]
          /\ UNCHANGED <<delivEpoch, delivCache, pendingCloudEvict, maxObservedVer>>
    /\ UNCHANGED <<cloudDiskEpoch, diskForeignNonce, listenDropped, dropsUsed,
                   rPhase, rNode, rSnap, rDelivEpoch, rCloudEpoch, privateBypassed,
                   monotonicViolation, staleWritesFenced>>

FinishLocalCloudEvict(n) ==
    /\ pendingCloudEvict[n]
    /\ pendingCloudEvict' = [pendingCloudEvict EXCEPT ![n] = FALSE]
    /\ cloudEpoch' = [cloudEpoch EXCEPT ![n] = Bump(@)]
    /\ cloudMem' = [cloudMem EXCEPT ![n] = "empty"]
    /\ cloudDisk' = [cloudDisk EXCEPT ![n] = "empty"]
    /\ maxObservedVer' = [maxObservedVer EXCEPT ![n] = 2]
    /\ UNCHANGED <<dbState, delivEpoch, delivCache, cloudDiskEpoch, diskForeignNonce, pendingNotify,
                   pendingDelivEvict, listenDropped, dropsUsed, rPhase, rNode, rSnap, rDelivEpoch,
                   rCloudEpoch, mutated, privateBypassed, monotonicViolation, staleWritesFenced>>

FinishLocalDelivEvict(n) ==
    /\ pendingDelivEvict[n]
    /\ pendingDelivEvict' = [pendingDelivEvict EXCEPT ![n] = FALSE]
    /\ delivEpoch' = [delivEpoch EXCEPT ![n] = Bump(@)]
    /\ delivCache' = [delivCache EXCEPT ![n] = "empty"]
    /\ maxObservedVer' = [maxObservedVer EXCEPT ![n] = 2]
    /\ UNCHANGED <<dbState, cloudEpoch, cloudMem, cloudDisk, cloudDiskEpoch, diskForeignNonce,
                   pendingNotify, pendingCloudEvict, listenDropped, dropsUsed, rPhase, rNode, rSnap,
                   rDelivEpoch, rCloudEpoch, mutated, privateBypassed, monotonicViolation,
                   staleWritesFenced>>

DeliverNotify(n) ==
    /\ pendingNotify[n]
    /\ ~listenDropped[n]
    /\ pendingNotify' = [pendingNotify EXCEPT ![n] = FALSE]
    /\ delivEpoch' = [delivEpoch EXCEPT ![n] = Bump(@)]
    /\ delivCache' = [delivCache EXCEPT ![n] = "empty"]
    /\ cloudEpoch' = [cloudEpoch EXCEPT ![n] = Bump(@)]
    /\ cloudMem' = [cloudMem EXCEPT ![n] = "empty"]
    /\ cloudDisk' = [cloudDisk EXCEPT ![n] = "empty"]
    /\ maxObservedVer' = [maxObservedVer EXCEPT ![n] = 2]
    /\ UNCHANGED <<dbState, cloudDiskEpoch, diskForeignNonce, pendingCloudEvict, pendingDelivEvict,
                   listenDropped, dropsUsed, rPhase, rNode, rSnap, rDelivEpoch, rCloudEpoch,
                   mutated, privateBypassed, monotonicViolation, staleWritesFenced>>

\* Pre- or post-mutation ListenHub disconnect (drops any in-flight pendingNotify).
ListenDisconnect(n) ==
    /\ dropsUsed < 1
    /\ ~listenDropped[n]
    /\ (~mutated \/ pendingNotify[n])
    /\ dropsUsed' = dropsUsed + 1
    /\ listenDropped' = [listenDropped EXCEPT ![n] = TRUE]
    /\ pendingNotify' = [pendingNotify EXCEPT ![n] = FALSE]
    /\ UNCHANGED <<dbState, delivEpoch, cloudEpoch, delivCache, cloudMem, cloudDisk, cloudDiskEpoch,
                   diskForeignNonce, pendingCloudEvict, pendingDelivEvict,
                   rPhase, rNode, rSnap, rDelivEpoch, rCloudEpoch, mutated, privateBypassed,
                   maxObservedVer, monotonicViolation, staleWritesFenced>>

\* F-07: Node restarts with fresh epochs (0), empty RAM caches, and a new boot nonce while
\* an un-evicted disk cache file from the prior boot persists on disk.
NodeReboot(n) ==
    /\ dropsUsed < 1
    /\ dbState /= "public"
    /\ cloudDisk[n] = "public"
    /\ ~diskForeignNonce[n]
    /\ dropsUsed' = dropsUsed + 1
    /\ delivEpoch' = [delivEpoch EXCEPT ![n] = 0]
    /\ cloudEpoch' = [cloudEpoch EXCEPT ![n] = 0]
    /\ delivCache' = [delivCache EXCEPT ![n] = "empty"]
    /\ cloudMem' = [cloudMem EXCEPT ![n] = "empty"]
    /\ cloudDiskEpoch' = [cloudDiskEpoch EXCEPT ![n] = 0]
    /\ diskForeignNonce' = [diskForeignNonce EXCEPT ![n] = TRUE]
    /\ pendingNotify' = [pendingNotify EXCEPT ![n] = FALSE]
    /\ pendingCloudEvict' = [pendingCloudEvict EXCEPT ![n] = FALSE]
    /\ pendingDelivEvict' = [pendingDelivEvict EXCEPT ![n] = FALSE]
    /\ listenDropped' = [listenDropped EXCEPT ![n] = FALSE]
    /\ rPhase' = [r \in Readers |-> IF rNode[r] = n THEN "idle" ELSE rPhase[r]]
    /\ UNCHANGED <<dbState, cloudDisk, rNode, rSnap, rDelivEpoch, rCloudEpoch, mutated,
                   privateBypassed, maxObservedVer, monotonicViolation, staleWritesFenced>>

ListenReconnect(n) ==
    /\ listenDropped[n]
    /\ listenDropped' = [listenDropped EXCEPT ![n] = FALSE]
    /\ IF ReconnectFlushAll THEN
          /\ delivEpoch' = [delivEpoch EXCEPT ![n] = Bump(@)]
          /\ delivCache' = [delivCache EXCEPT ![n] = "empty"]
          /\ cloudEpoch' = [cloudEpoch EXCEPT ![n] = Bump(@)]
          /\ cloudMem' = [cloudMem EXCEPT ![n] = "empty"]
          /\ cloudDisk' = [cloudDisk EXCEPT ![n] = "empty"]
       ELSE
          /\ delivEpoch' = [delivEpoch EXCEPT ![n] = Bump(@)]
          /\ delivCache' = [delivCache EXCEPT ![n] = "empty"]
          /\ UNCHANGED <<cloudEpoch, cloudMem, cloudDisk>>
    /\ UNCHANGED <<dbState, cloudDiskEpoch, diskForeignNonce, pendingNotify, pendingCloudEvict,
                   pendingDelivEvict, dropsUsed, rPhase, rNode, rSnap, rDelivEpoch, rCloudEpoch,
                   mutated, privateBypassed, maxObservedVer, monotonicViolation, staleWritesFenced>>

Done ==
    /\ mutated
    /\ \A n \in Nodes : ~pendingNotify[n] /\ ~pendingCloudEvict[n] /\ ~pendingDelivEvict[n] /\ ~listenDropped[n]
    /\ \A r \in Readers : rPhase[r] = "idle"
    /\ UNCHANGED vars

Next ==
    \/ \E r \in Readers, n \in Nodes : ReaderStartDbLookup(r, n) \/ ReaderStartCloudFill(r, n)
    \/ \E r \in Readers : ReaderCommitDbCache(r) \/ ReaderWriteDisk(r) \/ ReaderCommitCloudMem(r) \/ SingleflightFollowerJoin(r)
    \/ \E n \in Nodes : ReaderPromoteFromDisk(n) \/ ClientServe(n) \/ PrivateCloudTransform(n)
    \/ \E n \in Nodes, s \in {"private", "blocked"}, e \in BOOLEAN : MutateStep1(n, s, e)
    \/ \E n \in Nodes : FinishLocalCloudEvict(n) \/ FinishLocalDelivEvict(n) \/ DeliverNotify(n)
    \/ \E n \in Nodes : ListenDisconnect(n) \/ ListenReconnect(n) \/ NodeReboot(n)
    \/ Done

Fairness ==
    /\ \A n \in Nodes :
        /\ WF_vars(FinishLocalCloudEvict(n))
        /\ WF_vars(FinishLocalDelivEvict(n))
        /\ WF_vars(DeliverNotify(n))
        /\ WF_vars(ListenReconnect(n))
    /\ \A r \in Readers :
        /\ WF_vars(ReaderCommitDbCache(r))
        /\ WF_vars(ReaderCommitCloudMem(r))

Spec == Init /\ [][Next]_vars /\ Fairness

NodeClean(n) ==
    /\ delivCache[n] = "empty"
    /\ cloudMem[n] = "empty"
    /\ (cloudDisk[n] = "empty" \/ (cloudDisk[n] = "public" /\ ~DiskEntryValid(n)))

\* Safety 1 (CE-G1, CE-G2): Synchronized nodes never retain stale public cache once non-public.
NoStalePrivateOrBlockedCache ==
    dbState /= "public" =>
        \A n \in Nodes :
            (~pendingNotify[n] /\ ~pendingCloudEvict[n] /\ ~pendingDelivEvict[n] /\ ~listenDropped[n] /\ maxObservedVer[n] = 2) =>
                NodeClean(n)

\* Safety 2 (CE-G7b): Private photos are never persisted into shared RAM/disk CloudCache.
NoPrivateInSharedCache ==
    \A n \in Nodes : cloudMem[n] /= "private_leaked" /\ cloudDisk[n] /= "private_leaked"

\* Safety 3 (CE-G1, CE-G2, CE-G7a): Once a node sees v2, no later read regresses to v1.
PerNodeMonotonicDelivery == ~monotonicViolation

\* Liveness (CE-G3, CE-G4, F-07): Every mutation eventually cleans all nodes' caches.
EventualCrossNodeClean ==
    (dbState /= "public") ~> (\A n \in Nodes : NodeClean(n))

\* Non-vacuity witness (refuted by TLC):
NotWitnessStaleRace == ~staleWritesFenced
=============================================================================
