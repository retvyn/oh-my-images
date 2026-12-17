----------------------- MODULE auth_session_revocation -----------------------
(*
 * `AuthService` session, single-session JTI logout, PAT revocation, admin
 * freeze hook, and `ListenHub` reconnect cache coherence
 * (`crates/omi-svc-media/src/auth.rs`, `crates/omi-server/src/{state,middleware}.rs`,
 * `crates/omi-core/src/db.rs`).
 *
 * Regression toggles (each yields a TLC counterexample when FALSE):
 *   - `EpochFenceEnabled`: when FALSE, stale read overwrites revoked cache.
 *   - `BumpEpochOnInstall` (F-07): when FALSE, installing `revoked` or observing
 *     revocation on miss does not bump `authEpoch`, letting a stale v1 read write back.
 *   - `BroadcastRevokedJti` (CE-A1): when FALSE, single-session logout stores
 *     `jti` only locally; sibling node accepts the logged-out JWT.
 *   - `SyncAdminHook` (CE-A6): when FALSE, deferred `on_invalidate_auth` returns
 *     before local eviction on freeze.
 *   - `ReconnectFlush` (CE-G3): when FALSE, dropped `pg_notify` causes permanent staleness.
 *   - `LinearizableJtiMiddleware` (CE-A7): when FALSE, sync `is_session_jti_revoked`
 *     runs while `jtiDirty` resync is still pending after reconnect.
 *   - `FailClosedOnJtiSyncErr` (F-08): when FALSE, DB error in `sync_jtis` falls
 *     through to stale empty `jtiRevokedLocal` instead of failing closed.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Nodes,                     \* e.g. {"n1", "n2"}
    Requests,                  \* e.g. {"q1", "q2"}
    EpochFenceEnabled,         \* FALSE reproduces stale read write-back
    BumpEpochOnInstall,        \* FALSE reproduces F-07 missing epoch bump on revoke install
    BroadcastRevokedJti,       \* FALSE reproduces CE-A1 cross-node logout bypass
    SyncAdminHook,             \* FALSE reproduces CE-A6 async local evict race
    ReconnectFlush,            \* FALSE reproduces CE-G3 missed notify on PG drop
    LinearizableJtiMiddleware, \* FALSE reproduces CE-A7 async logout / sync middleware JTI bypass
    FailClosedOnJtiSyncErr     \* FALSE reproduces F-08 fail-open on sync_jtis DB error

ReqPhases == {"idle", "read_session", "read_pat"}
CacheVals == {"empty", "valid_v1", "revoked"}
MaxEpoch  == 6

VARIABLES
    dbActive,           \* BOOLEAN: users.status == USER_STATUS_ACTIVE
    dbSessionVer,       \* 1..2: users.session_version
    dbPatValid,         \* BOOLEAN: personal_access_tokens valid (untouched by single-session logout)
    jtiLoggedOut,       \* BOOLEAN: single-session logout occurred
    jtiRevokedLocal,    \* [Nodes -> BOOLEAN]: node has jti in local revoked_jtis
    jtiDirty,           \* [Nodes -> BOOLEAN]: reconnect bumped jti_dirty_gen, resync pending
    authEpoch,          \* [Nodes -> 0..MaxEpoch]: monotonic invalidation epoch per node
    sessionCache,       \* [Nodes -> CacheVals]
    patCache,           \* [Nodes -> CacheVals]
    pendingNotify,      \* [Nodes -> BOOLEAN]: in-flight pg_notify
    pendingLocalEvict,  \* [Nodes -> BOOLEAN]: deferred local evict when SyncAdminHook = FALSE
    listenDropped,      \* [Nodes -> BOOLEAN]: ListenHub temporarily disconnected
    dropsUsed,          \* 0..1: bounded disconnect budget
    qPhase,             \* [Requests -> ReqPhases]
    qNode,              \* [Requests -> Nodes]
    qSnapValid,         \* [Requests -> BOOLEAN]
    qEpoch,             \* [Requests -> 0..MaxEpoch]
    revoked,            \* BOOLEAN: bounds revocation event
    maxAuthVer,         \* [Nodes -> 0..2]: 0=none, 1=allowed, 2=revoked
    monotonicViolation, \* BOOLEAN: TRUE if any node accepts v1 auth after observing v2 revocation
    staleAuthFenced     \* 0..2: non-vacuity witness counter

vars == <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut, jtiRevokedLocal, jtiDirty,
          authEpoch, sessionCache, patCache, pendingNotify, pendingLocalEvict,
          listenDropped, dropsUsed, qPhase, qNode, qSnapValid, qEpoch, revoked,
          maxAuthVer, monotonicViolation, staleAuthFenced>>

Bump(e) == IF e < MaxEpoch THEN e + 1 ELSE e

TypeOK ==
    /\ dbActive \in BOOLEAN
    /\ dbSessionVer \in 1..2
    /\ dbPatValid \in BOOLEAN
    /\ jtiLoggedOut \in BOOLEAN
    /\ jtiRevokedLocal \in [Nodes -> BOOLEAN]
    /\ jtiDirty \in [Nodes -> BOOLEAN]
    /\ authEpoch \in [Nodes -> 0..MaxEpoch]
    /\ sessionCache \in [Nodes -> CacheVals]
    /\ patCache \in [Nodes -> CacheVals]
    /\ pendingNotify \in [Nodes -> BOOLEAN]
    /\ pendingLocalEvict \in [Nodes -> BOOLEAN]
    /\ listenDropped \in [Nodes -> BOOLEAN]
    /\ dropsUsed \in 0..1
    /\ qPhase \in [Requests -> ReqPhases]
    /\ qNode \in [Requests -> Nodes]
    /\ qSnapValid \in [Requests -> BOOLEAN]
    /\ qEpoch \in [Requests -> 0..MaxEpoch]
    /\ revoked \in BOOLEAN
    /\ maxAuthVer \in [Nodes -> 0..2]
    /\ monotonicViolation \in BOOLEAN
    /\ staleAuthFenced \in 0..2

Init ==
    /\ dbActive = TRUE
    /\ dbSessionVer = 1
    /\ dbPatValid = TRUE
    /\ jtiLoggedOut = FALSE
    /\ jtiRevokedLocal = [n \in Nodes |-> FALSE]
    /\ jtiDirty = [n \in Nodes |-> FALSE]
    /\ authEpoch = [n \in Nodes |-> 0]
    /\ sessionCache = [n \in Nodes |-> "empty"]
    /\ patCache = [n \in Nodes |-> "empty"]
    /\ pendingNotify = [n \in Nodes |-> FALSE]
    /\ pendingLocalEvict = [n \in Nodes |-> FALSE]
    /\ listenDropped = [n \in Nodes |-> FALSE]
    /\ dropsUsed = 0
    /\ qPhase = [q \in Requests |-> "idle"]
    /\ qNode = [q \in Requests |-> CHOOSE n \in Nodes : TRUE]
    /\ qSnapValid = [q \in Requests |-> FALSE]
    /\ qEpoch = [q \in Requests |-> 0]
    /\ revoked = FALSE
    /\ maxAuthVer = [n \in Nodes |-> 0]
    /\ monotonicViolation = FALSE
    /\ staleAuthFenced = 0

StartSessionRead(q, n) ==
    /\ qPhase[q] = "idle"
    /\ (q = "q2" => qPhase["q1"] /= "idle") \* canonical activation symmetry breaking
    /\ sessionCache[n] = "empty"
    /\ qPhase' = [qPhase EXCEPT ![q] = "read_session"]
    /\ qNode' = [qNode EXCEPT ![q] = n]
    /\ qSnapValid' = [qSnapValid EXCEPT ![q] = (dbActive /\ dbSessionVer = 1 /\ ~(BroadcastRevokedJti /\ jtiLoggedOut))]
    /\ qEpoch' = [qEpoch EXCEPT ![q] = authEpoch[n]]
    /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut, jtiRevokedLocal, jtiDirty,
                   authEpoch, sessionCache, patCache, pendingNotify, pendingLocalEvict,
                   listenDropped, dropsUsed, revoked, maxAuthVer, monotonicViolation, staleAuthFenced>>

CommitSessionCache(q) ==
    /\ qPhase[q] = "read_session"
    /\ LET n == qNode[q]
           fenced == EpochFenceEnabled /\ (authEpoch[n] /= qEpoch[q])
           allow == ~fenced
           bumpOnInstall == allow /\ BumpEpochOnInstall /\ ~qSnapValid[q]
       IN
        /\ sessionCache' = IF allow
                           THEN [sessionCache EXCEPT ![n] = IF qSnapValid[q] THEN "valid_v1" ELSE "revoked"]
                           ELSE sessionCache
        /\ authEpoch' = IF bumpOnInstall THEN [authEpoch EXCEPT ![n] = Bump(@)] ELSE authEpoch
        /\ staleAuthFenced' = IF qSnapValid[q] /\ fenced /\ staleAuthFenced < 2
                              THEN staleAuthFenced + 1
                              ELSE staleAuthFenced
        /\ qPhase' = [qPhase EXCEPT ![q] = "idle"]
        /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut, jtiRevokedLocal, jtiDirty,
                       patCache, pendingNotify, pendingLocalEvict, listenDropped, dropsUsed,
                       qNode, qSnapValid, qEpoch, revoked, maxAuthVer, monotonicViolation>>

StartPatRead(q, n) ==
    /\ qPhase[q] = "idle"
    /\ (q = "q2" => qPhase["q1"] /= "idle") \* canonical activation symmetry breaking
    /\ patCache[n] = "empty"
    /\ qPhase' = [qPhase EXCEPT ![q] = "read_pat"]
    /\ qNode' = [qNode EXCEPT ![q] = n]
    /\ qSnapValid' = [qSnapValid EXCEPT ![q] = (dbActive /\ dbPatValid)]
    /\ qEpoch' = [qEpoch EXCEPT ![q] = authEpoch[n]]
    /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut, jtiRevokedLocal, jtiDirty,
                   authEpoch, sessionCache, patCache, pendingNotify, pendingLocalEvict,
                   listenDropped, dropsUsed, revoked, maxAuthVer, monotonicViolation, staleAuthFenced>>

CommitPatCache(q) ==
    /\ qPhase[q] = "read_pat"
    /\ LET n == qNode[q]
           fenced == EpochFenceEnabled /\ (authEpoch[n] /= qEpoch[q])
           allow == ~fenced
       IN
        /\ patCache' = IF qSnapValid[q] /\ allow
                       THEN [patCache EXCEPT ![n] = "valid_v1"]
                       ELSE patCache
        /\ staleAuthFenced' = IF qSnapValid[q] /\ fenced /\ staleAuthFenced < 2
                              THEN staleAuthFenced + 1
                              ELSE staleAuthFenced
        /\ qPhase' = [qPhase EXCEPT ![q] = "idle"]
        /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut, jtiRevokedLocal, jtiDirty,
                       authEpoch, sessionCache, pendingNotify, pendingLocalEvict, listenDropped, dropsUsed,
                       qNode, qSnapValid, qEpoch, revoked, maxAuthVer, monotonicViolation>>

\* Client authentication check on node `n`.
\* `syncErr = TRUE` models DB error in `sync_jtis` while `jtiDirty[n]` is set (F-08):
\* when FailClosedOnJtiSyncErr = TRUE the request fails closed (no auth granted, no state change);
\* when FALSE the error is ignored and stale empty `jtiRevokedLocal[n]` is consulted.
ClientAuthenticate(n, syncErr) ==
    /\ syncErr \in (IF jtiDirty[n] /\ LinearizableJtiMiddleware THEN BOOLEAN ELSE {FALSE})
    /\ ~(syncErr /\ FailClosedOnJtiSyncErr)
    /\ LET jtiBlocked ==
               jtiRevokedLocal[n]
               \/ (LinearizableJtiMiddleware /\ jtiDirty[n] /\ ~syncErr /\ jtiLoggedOut /\ BroadcastRevokedJti)
           sessionAccepted ==
               (~jtiBlocked) /\
               (IF sessionCache[n] = "valid_v1" THEN TRUE
                ELSE IF sessionCache[n] = "revoked" THEN FALSE
                ELSE (dbActive /\ dbSessionVer = 1
                      /\ ~(BroadcastRevokedJti /\ LinearizableJtiMiddleware /\ jtiLoggedOut /\ ~jtiDirty[n])))
           patAccepted == IF patCache[n] = "valid_v1" THEN TRUE ELSE (dbActive /\ dbPatValid)
           \* Single-session logout revokes the session JTI only, leaving PATs valid.
           ver == IF sessionAccepted \/ (~jtiLoggedOut /\ patAccepted) THEN 1 ELSE 2
           observedRevoke == (ver = 2 /\ maxAuthVer[n] < 2)
       IN
        /\ (maxAuthVer[n] /= ver \/ (ver < maxAuthVer[n] /\ ~monotonicViolation))
        /\ monotonicViolation' = (monotonicViolation \/ (ver < maxAuthVer[n]))
        /\ maxAuthVer' = [maxAuthVer EXCEPT ![n] = IF ver > @ THEN ver ELSE @]
        /\ authEpoch' = IF EpochFenceEnabled /\ BumpEpochOnInstall /\ observedRevoke
                        THEN [authEpoch EXCEPT ![n] = Bump(@)]
                        ELSE authEpoch
        /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut, jtiRevokedLocal, jtiDirty,
                       sessionCache, patCache, pendingNotify, pendingLocalEvict, listenDropped, dropsUsed,
                       qPhase, qNode, qSnapValid, qEpoch, revoked, staleAuthFenced>>

\* Freeze / password_reset (with CE-A6 SyncAdminHook toggle).
RevokeUserAuth(n, kind) ==
    /\ ~revoked
    /\ kind \in {"freeze", "password_reset"}
    /\ revoked' = TRUE
    /\ dbActive' = IF kind = "freeze" THEN FALSE ELSE dbActive
    /\ dbSessionVer' = IF kind = "password_reset" THEN 2 ELSE dbSessionVer
    /\ dbPatValid' = FALSE
    /\ maxAuthVer' = [maxAuthVer EXCEPT ![n] = 2]
    /\ IF SyncAdminHook \/ kind = "password_reset" THEN
          /\ authEpoch' = [authEpoch EXCEPT ![n] = Bump(@)]
          /\ sessionCache' = [sessionCache EXCEPT ![n] = "empty"]
          /\ patCache' = [patCache EXCEPT ![n] = "empty"]
          /\ pendingNotify' = [m \in Nodes |-> IF m = n THEN FALSE ELSE ~listenDropped[m]]
          /\ pendingLocalEvict' = pendingLocalEvict
       ELSE
          /\ pendingLocalEvict' = [pendingLocalEvict EXCEPT ![n] = TRUE]
          /\ pendingNotify' = [m \in Nodes |-> IF m = n THEN FALSE ELSE ~listenDropped[m]]
          /\ UNCHANGED <<authEpoch, sessionCache, patCache>>
    /\ UNCHANGED <<jtiLoggedOut, jtiRevokedLocal, jtiDirty, listenDropped, dropsUsed,
                   qPhase, qNode, qSnapValid, qEpoch, monotonicViolation, staleAuthFenced>>

RunDeferredAdminEvict(n) ==
    /\ pendingLocalEvict[n]
    /\ pendingLocalEvict' = [pendingLocalEvict EXCEPT ![n] = FALSE]
    /\ authEpoch' = [authEpoch EXCEPT ![n] = Bump(@)]
    /\ sessionCache' = [sessionCache EXCEPT ![n] = "empty"]
    /\ patCache' = [patCache EXCEPT ![n] = "empty"]
    /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut, jtiRevokedLocal, jtiDirty,
                   pendingNotify, listenDropped, dropsUsed,
                   qPhase, qNode, qSnapValid, qEpoch, revoked, maxAuthVer, monotonicViolation, staleAuthFenced>>

\* Single-session logout (revoke_all=false): revokes session JTI only, preserves dbPatValid.
LogoutSingle(n) ==
    /\ ~revoked
    /\ revoked' = TRUE
    /\ jtiLoggedOut' = TRUE
    /\ jtiRevokedLocal' = [jtiRevokedLocal EXCEPT ![n] = TRUE]
    /\ sessionCache' = [sessionCache EXCEPT ![n] = "empty"]
    /\ authEpoch' = [authEpoch EXCEPT ![n] = Bump(@)]
    /\ maxAuthVer' = [maxAuthVer EXCEPT ![n] = 2]
    /\ pendingNotify' = [m \in Nodes |-> IF m # n /\ BroadcastRevokedJti /\ ~listenDropped[m] THEN TRUE ELSE FALSE]
    /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, patCache, jtiDirty, pendingLocalEvict,
                   listenDropped, dropsUsed, qPhase, qNode, qSnapValid, qEpoch,
                   monotonicViolation, staleAuthFenced>>

DeliverAuthNotify(n) ==
    /\ pendingNotify[n]
    /\ ~listenDropped[n]
    /\ pendingNotify' = [pendingNotify EXCEPT ![n] = FALSE]
    /\ authEpoch' = [authEpoch EXCEPT ![n] = Bump(@)]
    /\ sessionCache' = [sessionCache EXCEPT ![n] = "empty"]
    /\ patCache' = [patCache EXCEPT ![n] = IF jtiLoggedOut THEN @ ELSE "empty"]
    /\ jtiRevokedLocal' = [jtiRevokedLocal EXCEPT ![n] = IF jtiLoggedOut /\ BroadcastRevokedJti THEN TRUE ELSE @]
    /\ maxAuthVer' = [maxAuthVer EXCEPT ![n] = 2]
    /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut, jtiDirty, pendingLocalEvict,
                   listenDropped, dropsUsed, qPhase, qNode, qSnapValid, qEpoch,
                   revoked, monotonicViolation, staleAuthFenced>>

\* Pre- or post-mutation ListenHub disconnect (drops any in-flight pendingNotify).
ListenDisconnect(n) ==
    /\ dropsUsed < 1
    /\ ~listenDropped[n]
    /\ (~revoked \/ pendingNotify[n])
    /\ dropsUsed' = dropsUsed + 1
    /\ listenDropped' = [listenDropped EXCEPT ![n] = TRUE]
    /\ pendingNotify' = [pendingNotify EXCEPT ![n] = FALSE]
    /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut, jtiRevokedLocal, jtiDirty,
                   authEpoch, sessionCache, patCache, pendingLocalEvict,
                   qPhase, qNode, qSnapValid, qEpoch, revoked, maxAuthVer,
                   monotonicViolation, staleAuthFenced>>

ListenReconnect(n) ==
    /\ listenDropped[n]
    /\ listenDropped' = [listenDropped EXCEPT ![n] = FALSE]
    /\ IF ReconnectFlush THEN
          /\ authEpoch' = [authEpoch EXCEPT ![n] = Bump(@)]
          /\ sessionCache' = [sessionCache EXCEPT ![n] = "empty"]
          /\ patCache' = [patCache EXCEPT ![n] = "empty"]
          /\ jtiDirty' = [jtiDirty EXCEPT ![n] = TRUE]
          /\ maxAuthVer' = [maxAuthVer EXCEPT ![n] = IF jtiLoggedOut /\ BroadcastRevokedJti THEN 2 ELSE @]
          /\ UNCHANGED jtiRevokedLocal
       ELSE
          UNCHANGED <<authEpoch, sessionCache, patCache, jtiRevokedLocal, jtiDirty, maxAuthVer>>
    /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut, pendingNotify,
                   pendingLocalEvict, dropsUsed, qPhase, qNode, qSnapValid, qEpoch,
                   revoked, monotonicViolation, staleAuthFenced>>

FinishJtiResync(n) ==
    /\ jtiDirty[n]
    /\ jtiDirty' = [jtiDirty EXCEPT ![n] = FALSE]
    /\ jtiRevokedLocal' = [jtiRevokedLocal EXCEPT ![n] = IF jtiLoggedOut /\ BroadcastRevokedJti THEN TRUE ELSE @]
    /\ UNCHANGED <<dbActive, dbSessionVer, dbPatValid, jtiLoggedOut,
                   authEpoch, sessionCache, patCache, pendingNotify, pendingLocalEvict,
                   listenDropped, dropsUsed, qPhase, qNode, qSnapValid, qEpoch,
                   revoked, maxAuthVer, monotonicViolation, staleAuthFenced>>

Done ==
    /\ revoked
    /\ \A n \in Nodes : ~pendingNotify[n] /\ ~pendingLocalEvict[n] /\ ~listenDropped[n] /\ ~jtiDirty[n]
    /\ \A q \in Requests : qPhase[q] = "idle"
    /\ UNCHANGED vars

Next ==
    \/ \E q \in Requests, n \in Nodes : StartSessionRead(q, n) \/ StartPatRead(q, n)
    \/ \E q \in Requests : CommitSessionCache(q) \/ CommitPatCache(q)
    \/ \E n \in Nodes, e \in BOOLEAN : ClientAuthenticate(n, e)
    \/ \E n \in Nodes, k \in {"freeze", "password_reset"} : RevokeUserAuth(n, k)
    \/ \E n \in Nodes : LogoutSingle(n) \/ RunDeferredAdminEvict(n) \/ DeliverAuthNotify(n)
    \/ \E n \in Nodes : ListenDisconnect(n) \/ ListenReconnect(n) \/ FinishJtiResync(n)
    \/ Done

Fairness ==
    /\ \A n \in Nodes :
        /\ WF_vars(DeliverAuthNotify(n))
        /\ WF_vars(RunDeferredAdminEvict(n))
        /\ WF_vars(ListenReconnect(n))
        /\ WF_vars(FinishJtiResync(n))
    /\ \A q \in Requests : WF_vars(CommitSessionCache(q)) /\ WF_vars(CommitPatCache(q))

Spec == Init /\ [][Next]_vars /\ Fairness

NodeRejectsV1(n) ==
    /\ sessionCache[n] /= "valid_v1"
    /\ (~jtiLoggedOut => patCache[n] /= "valid_v1")
    /\ (jtiLoggedOut => jtiRevokedLocal[n])

NoStaleAuthAfterLocalRevoke ==
    revoked =>
        \A n \in Nodes :
            (~pendingNotify[n] /\ ~pendingLocalEvict[n] /\ ~listenDropped[n]) =>
                (sessionCache[n] /= "valid_v1" /\ (~jtiLoggedOut => patCache[n] /= "valid_v1"))

\* Per-node monotonicity (CE-A6, CE-A7, F-07, F-08): no node accepts v1 after observing v2 revocation.
PerNodeMonotonicAuth == ~monotonicViolation

\* Liveness (CE-A1, CE-G3): every node eventually rejects revoked credentials.
EventualGlobalRevocation ==
    revoked ~> (\A n \in Nodes : NodeRejectsV1(n))

\* Non-vacuity witness (refuted by TLC):
NotWitnessStaleAuthFenced == staleAuthFenced = 0
=============================================================================
