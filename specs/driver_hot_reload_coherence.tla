---------------------- MODULE driver_hot_reload_coherence ----------------------
(*
 * Multi-node driver / process-config / storage hot-reload and secret rotation
 * cache coherence:
 *   - `crates/omi-svc-media/src/factory.rs` (`StorageFactory`, `DriverFactory::process_cfg`)
 *   - `crates/omi-core/src/db.rs` (`ListenHub` reconnect `"*"` flush)
 *
 * Regression toggles (each yields a TLC counterexample when FALSE):
 *   - `EpochFenceProcessConfig` (CE-D1): when FALSE, stale DB reader overwrites
 *     invalidated cache or `DriverFactory::invalidate(id)` omits unified clear.
 *   - `BumpEpochOnInstall` (F-07): when FALSE, installing `v2_hmac_required`
 *     does not bump `cfgEpoch`, letting an earlier `v1_unsecured` reader overwrite it.
 *   - `FailClosedOnConfigErr` (F-09): when FALSE, DB/decrypt error in
 *     `load_process_cfg` falls back to caching `v1_unsecured` instead of failing closed.
 *   - `ReconnectFlushAll` (CE-G3): when FALSE, missed `pg_notify` during a
 *     `ListenHub` disconnect leaves a node stale after reconnect.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Nodes,                   \* e.g. {"n1", "n2"}
    Readers,                 \* e.g. {"r1", "r2"}
    EpochFenceProcessConfig, \* FALSE reproduces CE-D1 stale write-back & missed invalidate
    BumpEpochOnInstall,      \* FALSE reproduces F-07 missing epoch bump on v2 install
    FailClosedOnConfigErr,   \* FALSE reproduces F-09 fail-open v1 cache on load error
    ReconnectFlushAll        \* FALSE reproduces CE-G3 ListenHub drop gap

CacheVals    == {"empty", "v1_unsecured", "v2_hmac_required"}
ReaderPhases == {"idle", "db_read"}
MaxEpoch     == 6

VARIABLES
    dbPolicy,           \* {"v1_unsecured", "v2_hmac_required"}
    cfgCache,           \* [Nodes -> CacheVals] (mirrors DriverFactory::process_cfg / StorageFactory)
    cfgEpoch,           \* [Nodes -> 0..MaxEpoch]
    pendingNotify,      \* [Nodes -> BOOLEAN]
    listenDropped,      \* [Nodes -> BOOLEAN]
    dropsUsed,          \* 0..1
    rPhase,             \* [Readers -> ReaderPhases]
    rNode,              \* [Readers -> Nodes]
    rSnap,              \* [Readers -> {"v1_unsecured", "v2_hmac_required"}]
    rEpoch,             \* [Readers -> 0..MaxEpoch]
    mutated,            \* BOOLEAN
    maxObservedVer,     \* [Nodes -> 0..2]
    monotonicViolation, \* BOOLEAN
    staleConfigFenced   \* BOOLEAN (non-vacuity witness)

vars == <<
    dbPolicy, cfgCache, cfgEpoch, pendingNotify, listenDropped, dropsUsed,
    rPhase, rNode, rSnap, rEpoch, mutated, maxObservedVer, monotonicViolation,
    staleConfigFenced
>>

Bump(e) == IF e < MaxEpoch THEN e + 1 ELSE e

TypeOK ==
    /\ dbPolicy \in {"v1_unsecured", "v2_hmac_required"}
    /\ cfgCache \in [Nodes -> CacheVals]
    /\ cfgEpoch \in [Nodes -> 0..MaxEpoch]
    /\ pendingNotify \in [Nodes -> BOOLEAN]
    /\ listenDropped \in [Nodes -> BOOLEAN]
    /\ dropsUsed \in 0..1
    /\ rPhase \in [Readers -> ReaderPhases]
    /\ rNode \in [Readers -> Nodes]
    /\ rSnap \in [Readers -> {"v1_unsecured", "v2_hmac_required"}]
    /\ rEpoch \in [Readers -> 0..MaxEpoch]
    /\ mutated \in BOOLEAN
    /\ maxObservedVer \in [Nodes -> 0..2]
    /\ monotonicViolation \in BOOLEAN
    /\ staleConfigFenced \in BOOLEAN

Init ==
    /\ dbPolicy = "v1_unsecured"
    /\ cfgCache = [n \in Nodes |-> "empty"]
    /\ cfgEpoch = [n \in Nodes |-> 0]
    /\ pendingNotify = [n \in Nodes |-> FALSE]
    /\ listenDropped = [n \in Nodes |-> FALSE]
    /\ dropsUsed = 0
    /\ rPhase = [r \in Readers |-> "idle"]
    /\ rNode = [r \in Readers |-> CHOOSE n \in Nodes : TRUE]
    /\ rSnap = [r \in Readers |-> "v1_unsecured"]
    /\ rEpoch = [r \in Readers |-> 0]
    /\ mutated = FALSE
    /\ maxObservedVer = [n \in Nodes |-> 0]
    /\ monotonicViolation = FALSE
    /\ staleConfigFenced = FALSE

ReaderStartRead(r, n) ==
    /\ rPhase[r] = "idle"
    /\ cfgCache[n] = "empty"
    /\ rPhase' = [rPhase EXCEPT ![r] = "db_read"]
    /\ rNode' = [rNode EXCEPT ![r] = n]
    /\ rSnap' = [rSnap EXCEPT ![r] = dbPolicy]
    /\ rEpoch' = [rEpoch EXCEPT ![r] = cfgEpoch[n]]
    /\ UNCHANGED <<dbPolicy, cfgCache, cfgEpoch, pendingNotify, listenDropped, dropsUsed,
                   mutated, maxObservedVer, monotonicViolation, staleConfigFenced>>

ReaderCommitCache(r) ==
    /\ rPhase[r] = "db_read"
    /\ LET n == rNode[r]
           fenced == EpochFenceProcessConfig /\ (cfgEpoch[n] /= rEpoch[r])
           bumpOnInstall == ~fenced /\ BumpEpochOnInstall /\ rSnap[r] = "v2_hmac_required"
       IN
        /\ cfgCache' = IF ~fenced THEN [cfgCache EXCEPT ![n] = rSnap[r]] ELSE cfgCache
        /\ cfgEpoch' = IF bumpOnInstall THEN [cfgEpoch EXCEPT ![n] = Bump(@)] ELSE cfgEpoch
        /\ staleConfigFenced' = (staleConfigFenced \/ (fenced /\ rSnap[r] = "v1_unsecured"))
        /\ rPhase' = [rPhase EXCEPT ![r] = "idle"]
    /\ UNCHANGED <<dbPolicy, pendingNotify, listenDropped, dropsUsed,
                   rNode, rSnap, rEpoch, mutated, maxObservedVer, monotonicViolation>>

\* F-09: DB or decrypt error inside `load_process_cfg`.
\* When FailClosedOnConfigErr = TRUE, returns Err without populating cache.
\* When FALSE, falls back to caching `v1_unsecured`.
ReaderConfigLoadError(r) ==
    /\ rPhase[r] = "db_read"
    /\ LET n == rNode[r] IN
        /\ cfgCache' = IF FailClosedOnConfigErr THEN cfgCache
                       ELSE [cfgCache EXCEPT ![n] = "v1_unsecured"]
        /\ rPhase' = [rPhase EXCEPT ![r] = "idle"]
    /\ UNCHANGED <<dbPolicy, cfgEpoch, pendingNotify, listenDropped, dropsUsed,
                   rNode, rSnap, rEpoch, mutated, maxObservedVer, monotonicViolation,
                   staleConfigFenced>>

\* Client/delivery handler evaluates effective policy from populated cache
\* (cache misses populate through ReaderStartRead -> ReaderCommitCache).
ClientEvaluatePolicy(n) ==
    /\ cfgCache[n] /= "empty"
    /\ LET ver == IF cfgCache[n] = "v2_hmac_required" THEN 2 ELSE 1 IN
        /\ (maxObservedVer[n] /= ver \/ (ver < maxObservedVer[n] /\ ~monotonicViolation))
        /\ monotonicViolation' = (monotonicViolation \/ (ver < maxObservedVer[n]))
        /\ maxObservedVer' = [maxObservedVer EXCEPT ![n] = IF ver > @ THEN ver ELSE @]
    /\ UNCHANGED <<dbPolicy, cfgCache, cfgEpoch, pendingNotify, listenDropped, dropsUsed,
                   rPhase, rNode, rSnap, rEpoch, mutated, staleConfigFenced>>

\* Admin updates driver (rotates secret or enables require_hmac_signature = true).
AdminRotateDriver(n, byIdOnly) ==
    /\ ~mutated
    /\ byIdOnly \in (IF EpochFenceProcessConfig THEN {FALSE} ELSE BOOLEAN)
    /\ dbPolicy' = "v2_hmac_required"
    /\ mutated' = TRUE
    /\ maxObservedVer' = [maxObservedVer EXCEPT ![n] = 2]
    /\ IF EpochFenceProcessConfig \/ ~byIdOnly THEN
          /\ cfgEpoch' = [cfgEpoch EXCEPT ![n] = Bump(@)]
          /\ cfgCache' = [cfgCache EXCEPT ![n] = "empty"]
       ELSE
          /\ UNCHANGED <<cfgEpoch, cfgCache>>
    /\ pendingNotify' = [m \in Nodes |-> IF m = n THEN FALSE ELSE ~listenDropped[m]]
    /\ UNCHANGED <<listenDropped, dropsUsed, rPhase, rNode, rSnap, rEpoch,
                   monotonicViolation, staleConfigFenced>>

DeliverNotify(n) ==
    /\ pendingNotify[n]
    /\ ~listenDropped[n]
    /\ pendingNotify' = [pendingNotify EXCEPT ![n] = FALSE]
    /\ cfgEpoch' = [cfgEpoch EXCEPT ![n] = Bump(@)]
    /\ cfgCache' = [cfgCache EXCEPT ![n] = "empty"]
    /\ maxObservedVer' = [maxObservedVer EXCEPT ![n] = 2]
    /\ UNCHANGED <<dbPolicy, listenDropped, dropsUsed, rPhase, rNode, rSnap, rEpoch,
                   mutated, monotonicViolation, staleConfigFenced>>

\* Pre- or post-mutation ListenHub disconnect (drops any in-flight pendingNotify).
ListenDisconnect(n) ==
    /\ dropsUsed < 1
    /\ ~listenDropped[n]
    /\ (~mutated \/ pendingNotify[n])
    /\ dropsUsed' = dropsUsed + 1
    /\ listenDropped' = [listenDropped EXCEPT ![n] = TRUE]
    /\ pendingNotify' = [pendingNotify EXCEPT ![n] = FALSE]
    /\ UNCHANGED <<dbPolicy, cfgCache, cfgEpoch, rPhase, rNode, rSnap, rEpoch,
                   mutated, maxObservedVer, monotonicViolation, staleConfigFenced>>

ListenReconnect(n) ==
    /\ listenDropped[n]
    /\ listenDropped' = [listenDropped EXCEPT ![n] = FALSE]
    /\ IF ReconnectFlushAll THEN
          /\ cfgEpoch' = [cfgEpoch EXCEPT ![n] = Bump(@)]
          /\ cfgCache' = [cfgCache EXCEPT ![n] = "empty"]
       ELSE
          UNCHANGED <<cfgEpoch, cfgCache>>
    /\ UNCHANGED <<dbPolicy, pendingNotify, dropsUsed, rPhase, rNode, rSnap, rEpoch,
                   mutated, maxObservedVer, monotonicViolation, staleConfigFenced>>

Done ==
    /\ mutated
    /\ \A n \in Nodes : ~pendingNotify[n] /\ ~listenDropped[n]
    /\ \A r \in Readers : rPhase[r] = "idle"
    /\ UNCHANGED vars

Next ==
    \/ \E r \in Readers, n \in Nodes : ReaderStartRead(r, n)
    \/ \E r \in Readers : ReaderCommitCache(r) \/ ReaderConfigLoadError(r)
    \/ \E n \in Nodes : ClientEvaluatePolicy(n)
    \/ \E n \in Nodes, b \in BOOLEAN : AdminRotateDriver(n, b)
    \/ \E n \in Nodes : DeliverNotify(n) \/ ListenDisconnect(n) \/ ListenReconnect(n)
    \/ Done

Fairness ==
    /\ \A n \in Nodes : WF_vars(DeliverNotify(n)) /\ WF_vars(ListenReconnect(n))
    /\ \A r \in Readers : WF_vars(ReaderCommitCache(r))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety 1 (CE-D1, F-07, F-09): Once a node observes v2_hmac_required, it never regresses to v1_unsecured.
PerNodeMonotonicDriverPolicy == ~monotonicViolation

\* Safety 2 (CE-D1, F-09): Synced nodes never hold stale v1_unsecured cache after admin rotation.
NoStalePolicyOnSyncedNode ==
    mutated =>
        \A n \in Nodes :
            (~pendingNotify[n] /\ ~listenDropped[n] /\ maxObservedVer[n] = 2) =>
                cfgCache[n] /= "v1_unsecured"

\* Liveness (CE-G3): Every node eventually stops holding stale v1_unsecured policy.
EventualDriverConvergence ==
    mutated ~> (\A n \in Nodes : cfgCache[n] /= "v1_unsecured")

\* Non-vacuity witness (refuted by TLC):
NotWitnessStaleConfigFenced == ~staleConfigFenced
===============================================================================
