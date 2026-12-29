---------------------- MODULE settings_listen_coherence ----------------------
(*
 * `SnapCache<T>` snapshot cache, `Policy::Evaluator` group/storage cache,
 * `DriverFactory` cache, and `ListenHub` startup/reconnect `"*"` invalidation
 * (`crates/omi-core/src/{config,db,policy}.rs`).
 *
 * Regression toggles (each yields a TLC counterexample when FALSE):
 *   - `EpochLockSerialized` (CE-G5): when FALSE, epoch check runs outside the
 *     snapshot write lock so an in-flight v1 read overwrites an invalidation.
 *   - `BumpEpochOnInstall` (F-07): when FALSE, installing v2 does not bump
 *     `snapEpoch`, allowing an older in-flight v1 read to overwrite it.
 *   - `FlushOnEveryConnect` (CE-G3): when FALSE, pre-LISTEN loads or missed
 *     notifies during disconnect stay permanently stale.
 *   - `UnknownGroupDbFallback` (#23): when FALSE, a newly created `group_id`
 *     missing from a stale v1 snapshot is silently dropped instead of reloaded.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Nodes,                  \* e.g. {"n1", "n2"}
    Readers,                \* e.g. {"r1", "r2"}
    EpochLockSerialized,    \* FALSE reproduces CE-G5 stale write-back
    BumpEpochOnInstall,     \* FALSE reproduces F-07 missing epoch bump on v2 install
    FlushOnEveryConnect,    \* FALSE reproduces CE-G3 startup/reconnect gap
    UnknownGroupDbFallback  \* FALSE reproduces #23 Evaluator unknown group_id drop

ListenStates == {"booting", "listening", "dropped"}
ReaderPhases == {"idle", "db_read", "checked_epoch"}
MaxEpoch     == 7

VARIABLES
    dbVer,              \* 1..2 (1 = old setting / group absent; 2 = updated / new group exists)
    snapEpoch,          \* [Nodes -> 0..MaxEpoch]
    snapCache,          \* [Nodes -> 0..2] (0 = empty, 1 = stale v1, 2 = fresh v2)
    listenState,        \* [Nodes -> ListenStates]
    pendingNotify,      \* [Nodes -> BOOLEAN]
    dropsUsed,          \* 0..1
    rPhase,             \* [Readers -> ReaderPhases]
    rNode,              \* [Readers -> Nodes]
    rSnapVer,           \* [Readers -> 1..2]
    rStartEpoch,        \* [Readers -> 0..MaxEpoch]
    maxObserved,        \* [Nodes -> 0..2]
    monotonicViolation, \* BOOLEAN
    droppedNewGroup,    \* BOOLEAN (Evaluator silently ignored a newly created v2 group_id)
    staleSnapFenced     \* BOOLEAN (non-vacuity witness)

vars == <<
    dbVer, snapEpoch, snapCache, listenState, pendingNotify, dropsUsed,
    rPhase, rNode, rSnapVer, rStartEpoch, maxObserved,
    monotonicViolation, droppedNewGroup, staleSnapFenced
>>

Bump(e) == IF e < MaxEpoch THEN e + 1 ELSE e

TypeOK ==
    /\ dbVer \in 1..2
    /\ snapEpoch \in [Nodes -> 0..MaxEpoch]
    /\ snapCache \in [Nodes -> 0..2]
    /\ listenState \in [Nodes -> ListenStates]
    /\ pendingNotify \in [Nodes -> BOOLEAN]
    /\ dropsUsed \in 0..1
    /\ rPhase \in [Readers -> ReaderPhases]
    /\ rNode \in [Readers -> Nodes]
    /\ rSnapVer \in [Readers -> 1..2]
    /\ rStartEpoch \in [Readers -> 0..MaxEpoch]
    /\ maxObserved \in [Nodes -> 0..2]
    /\ monotonicViolation \in BOOLEAN
    /\ droppedNewGroup \in BOOLEAN
    /\ staleSnapFenced \in BOOLEAN

Init ==
    /\ dbVer = 1
    /\ snapEpoch = [n \in Nodes |-> 0]
    /\ snapCache = [n \in Nodes |-> 0]
    /\ listenState = [n \in Nodes |-> "booting"]
    /\ pendingNotify = [n \in Nodes |-> FALSE]
    /\ dropsUsed = 0
    /\ rPhase = [r \in Readers |-> "idle"]
    /\ rNode = [r \in Readers |-> CHOOSE n \in Nodes : TRUE]
    /\ rSnapVer = [r \in Readers |-> 1]
    /\ rStartEpoch = [r \in Readers |-> 0]
    /\ maxObserved = [n \in Nodes |-> 0]
    /\ monotonicViolation = FALSE
    /\ droppedNewGroup = FALSE
    /\ staleSnapFenced = FALSE

StartSnapshotLoad(r, n) ==
    /\ rPhase[r] = "idle"
    /\ (r = "r2" => rPhase["r1"] /= "idle") \* canonical activation symmetry breaking
    /\ snapCache[n] = 0
    /\ rPhase' = [rPhase EXCEPT ![r] = "db_read"]
    /\ rNode' = [rNode EXCEPT ![r] = n]
    /\ rSnapVer' = [rSnapVer EXCEPT ![r] = dbVer]
    /\ rStartEpoch' = [rStartEpoch EXCEPT ![r] = snapEpoch[n]]
    /\ UNCHANGED <<dbVer, snapEpoch, snapCache, listenState, pendingNotify, dropsUsed,
                   maxObserved, monotonicViolation, droppedNewGroup, staleSnapFenced>>

\* Buggy path when EpochLockSerialized = FALSE: checks epoch outside write lock.
CheckEpochOutsideLock(r) ==
    /\ ~EpochLockSerialized
    /\ rPhase[r] = "db_read"
    /\ rPhase' = [rPhase EXCEPT ![r] = "checked_epoch"]
    /\ UNCHANGED <<dbVer, snapEpoch, snapCache, listenState, pendingNotify, dropsUsed,
                   rNode, rSnapVer, rStartEpoch, maxObserved, monotonicViolation, droppedNewGroup, staleSnapFenced>>

InstallSnapshot(r) ==
    /\ (EpochLockSerialized /\ rPhase[r] = "db_read") \/ (~EpochLockSerialized /\ rPhase[r] = "checked_epoch")
    /\ LET n == rNode[r]
           fenced == EpochLockSerialized /\ (snapEpoch[n] # rStartEpoch[r])
           bumpOnInstall == ~fenced /\ BumpEpochOnInstall /\ rSnapVer[r] = 2
       IN
        /\ snapCache' = IF ~fenced THEN [snapCache EXCEPT ![n] = rSnapVer[r]] ELSE snapCache
        /\ snapEpoch' = IF bumpOnInstall THEN [snapEpoch EXCEPT ![n] = Bump(@)] ELSE snapEpoch
        /\ staleSnapFenced' = (staleSnapFenced \/ (fenced /\ rSnapVer[r] = 1))
        /\ rPhase' = [rPhase EXCEPT ![r] = "idle"]
    /\ UNCHANGED <<dbVer, listenState, pendingNotify, dropsUsed,
                   rNode, rSnapVer, rStartEpoch, maxObserved, monotonicViolation, droppedNewGroup>>

\* Admin updates setting / creates new group on node n (DB tx + pg_notify + local invalidate).
MutateSettingOrGroup(n) ==
    /\ dbVer = 1
    /\ dbVer' = 2
    /\ snapEpoch' = [snapEpoch EXCEPT ![n] = Bump(@)]
    /\ snapCache' = [snapCache EXCEPT ![n] = 0]
    /\ maxObserved' = [maxObserved EXCEPT ![n] = 2]
    /\ pendingNotify' = [m \in Nodes |-> IF m = n THEN FALSE ELSE (listenState[m] = "listening")]
    /\ UNCHANGED <<listenState, dropsUsed, rPhase, rNode, rSnapVer, rStartEpoch,
                   monotonicViolation, droppedNewGroup, staleSnapFenced>>

DeliverNotify(n) ==
    /\ pendingNotify[n]
    /\ listenState[n] = "listening"
    /\ pendingNotify' = [pendingNotify EXCEPT ![n] = FALSE]
    /\ snapEpoch' = [snapEpoch EXCEPT ![n] = Bump(@)]
    /\ snapCache' = [snapCache EXCEPT ![n] = 0]
    /\ maxObserved' = [maxObserved EXCEPT ![n] = 2]
    /\ UNCHANGED <<dbVer, listenState, dropsUsed, rPhase, rNode, rSnapVer, rStartEpoch,
                   monotonicViolation, droppedNewGroup, staleSnapFenced>>

\* ListenHub completes initial LISTEN (`booting -> listening`) or reconnects (`dropped -> listening`).
ListenConnectOrReconnect(n) ==
    /\ listenState[n] \in {"booting", "dropped"}
    /\ listenState' = [listenState EXCEPT ![n] = "listening"]
    /\ IF FlushOnEveryConnect THEN
          /\ snapEpoch' = [snapEpoch EXCEPT ![n] = Bump(@)]
          /\ snapCache' = [snapCache EXCEPT ![n] = 0]
       ELSE
          UNCHANGED <<snapEpoch, snapCache>>
    /\ UNCHANGED <<dbVer, pendingNotify, dropsUsed, rPhase, rNode, rSnapVer, rStartEpoch,
                   maxObserved, monotonicViolation, droppedNewGroup, staleSnapFenced>>

\* Pre- or post-mutation ListenHub disconnect (drops any in-flight pendingNotify).
ListenDisconnect(n) ==
    /\ listenState[n] = "listening"
    /\ dropsUsed < 1
    /\ (dbVer = 1 \/ pendingNotify[n])
    /\ dropsUsed' = dropsUsed + 1
    /\ listenState' = [listenState EXCEPT ![n] = "dropped"]
    /\ pendingNotify' = [pendingNotify EXCEPT ![n] = FALSE]
    /\ UNCHANGED <<dbVer, snapEpoch, snapCache, rPhase, rNode, rSnapVer, rStartEpoch,
                   maxObserved, monotonicViolation, droppedNewGroup, staleSnapFenced>>

\* Read setting from populated snapshot cache (misses populate via StartSnapshotLoad).
ReadSetting(n) ==
    /\ snapCache[n] # 0
    /\ LET v == snapCache[n] IN
        /\ (maxObserved[n] # v \/ (v < maxObserved[n] /\ ~monotonicViolation))
        /\ monotonicViolation' = (monotonicViolation \/ (v < maxObserved[n]))
        /\ maxObserved' = [maxObserved EXCEPT ![n] = IF v > @ THEN v ELSE @]
    /\ UNCHANGED <<dbVer, snapEpoch, snapCache, listenState, pendingNotify, dropsUsed,
                   rPhase, rNode, rSnapVer, rStartEpoch, droppedNewGroup, staleSnapFenced>>

\* Policy::Evaluator resolves fresh DB `user_groups` referencing newly created group (dbVer = 2)
\* against node n's cached `groups` snapshot.
ResolveUserWithNewGroup(n) ==
    /\ dbVer = 2
    /\ snapCache[n] = 1
    /\ IF UnknownGroupDbFallback THEN
          /\ snapCache' = [snapCache EXCEPT ![n] = 2]
          /\ snapEpoch' = [snapEpoch EXCEPT ![n] = Bump(@)]
          /\ UNCHANGED <<droppedNewGroup>>
       ELSE
          /\ ~droppedNewGroup
          /\ droppedNewGroup' = TRUE
          /\ UNCHANGED <<snapCache, snapEpoch>>
    /\ UNCHANGED <<dbVer, listenState, pendingNotify, dropsUsed, rPhase, rNode, rSnapVer, rStartEpoch,
                   maxObserved, monotonicViolation, staleSnapFenced>>

Done ==
    /\ dbVer = 2
    /\ \A n \in Nodes : listenState[n] = "listening" /\ ~pendingNotify[n] /\ snapCache[n] # 1
    /\ \A r \in Readers : rPhase[r] = "idle"
    /\ UNCHANGED vars

Next ==
    \/ \E r \in Readers, n \in Nodes : StartSnapshotLoad(r, n)
    \/ \E r \in Readers : CheckEpochOutsideLock(r) \/ InstallSnapshot(r)
    \/ \E n \in Nodes : MutateSettingOrGroup(n) \/ DeliverNotify(n)
    \/ \E n \in Nodes : ListenConnectOrReconnect(n) \/ ListenDisconnect(n)
    \/ \E n \in Nodes : ReadSetting(n) \/ ResolveUserWithNewGroup(n)
    \/ Done

Fairness ==
    /\ \A n \in Nodes :
        /\ WF_vars(DeliverNotify(n))
        /\ WF_vars(ListenConnectOrReconnect(n))
    /\ \A r \in Readers : WF_vars(InstallSnapshot(r))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety 1 (CE-G5, F-07): Once a node mutates or observes v2, it never regresses to stale v1.
PerNodeMonotonicSettings == ~monotonicViolation

\* Safety 2 (#23 Evaluator): Fresh user_groups referencing a new group_id is never silently dropped.
NoDroppedNewGroup == ~droppedNewGroup

\* Liveness (CE-G3): After mutation, every node eventually stops holding stale v1 snapshot.
EventualGlobalSettingsClean ==
    (dbVer = 2) ~> (\A n \in Nodes : snapCache[n] # 1)

\* Non-vacuity witness (refuted by TLC):
NotWitnessStaleSettingsFenced == ~staleSnapFenced
=============================================================================
