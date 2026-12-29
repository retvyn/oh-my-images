------------------------ MODULE share_album_unlock_auth ------------------------
(*
 * Share-link and encrypted-album unlock authorization and password-rotation coherence.
 * Maps to: omi-server/src/handler/share_explore.rs, omi-svc-media/src/{album,share,explore}.rs,
 *          omi-svc-media/src/common.rs (matches_unlock).
 *
 * Regression toggles (FALSE reproduces bug):
 *   - AtomicUnlockVerify: CE-S1 2-query verify_password + password_hash_prefix TOCTOU.
 *   - AtomicViewCheck: CE-S1 precomputed password_hash_prefix unwrap_or_default fail-open.
 *   - SnapshotViewFetch: separate unlock-check query vs photo-fetch query across rotation.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    AtomicUnlockVerify,
    AtomicViewCheck,
    SnapshotViewFetch

\* Password generations: 0 = NULL, 1 = P1 (known to attacker), 2 = P2 (unknown rotated secret).
Gens == 0..2
UnlockPhases == {"idle", "verified"}
ViewPhases == {"idle", "checked", "fetching"}

VARIABLES
    dbGen,
    dbRevoked,
    attackerTokens,
    unlockPhase,
    unlockVerifiedGen,
    viewPhase,
    viewHasUnlock,
    viewCheckedGen,
    viewSawProtected,
    badGrantViolation,
    badViewViolation,
    rotationFenced

vars == <<
    dbGen, dbRevoked, attackerTokens, unlockPhase, unlockVerifiedGen,
    viewPhase, viewHasUnlock, viewCheckedGen, viewSawProtected,
    badGrantViolation, badViewViolation, rotationFenced
>>

AttackerKnows(g) == g \in {0, 1}

TypeOK ==
    /\ dbGen \in Gens
    /\ dbRevoked \in BOOLEAN
    /\ attackerTokens \subseteq Gens
    /\ unlockPhase \in UnlockPhases
    /\ unlockVerifiedGen \in Gens
    /\ viewPhase \in ViewPhases
    /\ viewHasUnlock \in BOOLEAN
    /\ viewCheckedGen \in Gens
    /\ viewSawProtected \in BOOLEAN
    /\ badGrantViolation \in BOOLEAN
    /\ badViewViolation \in BOOLEAN
    /\ rotationFenced \in BOOLEAN

Init ==
    /\ dbGen = 0
    /\ dbRevoked = FALSE
    /\ attackerTokens = {}
    /\ unlockPhase = "idle"
    /\ unlockVerifiedGen = 0
    /\ viewPhase = "idle"
    /\ viewHasUnlock = FALSE
    /\ viewCheckedGen = 0
    /\ viewSawProtected = FALSE
    /\ badGrantViolation = FALSE
    /\ badViewViolation = FALSE
    /\ rotationFenced = FALSE

OwnerRotatePassword(nextGen) ==
    /\ ~dbRevoked
    /\ nextGen \in {1, 2}
    /\ nextGen > dbGen
    /\ dbGen' = nextGen
    /\ UNCHANGED <<dbRevoked, attackerTokens, unlockPhase, unlockVerifiedGen,
                   viewPhase, viewHasUnlock, viewCheckedGen, viewSawProtected,
                   badGrantViolation, badViewViolation, rotationFenced>>

OwnerRevoke ==
    /\ ~dbRevoked
    /\ dbGen > 0
    /\ dbRevoked' = TRUE
    /\ UNCHANGED <<dbGen, attackerTokens, unlockPhase, unlockVerifiedGen,
                   viewPhase, viewHasUnlock, viewCheckedGen, viewSawProtected,
                   badGrantViolation, badViewViolation, rotationFenced>>

AtomicUnlock ==
    /\ AtomicUnlockVerify
    /\ unlockPhase = "idle"
    /\ ~dbRevoked
    /\ dbGen > 0
    /\ AttackerKnows(dbGen)
    /\ attackerTokens' = attackerTokens \cup {dbGen}
    /\ UNCHANGED <<dbGen, dbRevoked, unlockPhase, unlockVerifiedGen,
                   viewPhase, viewHasUnlock, viewCheckedGen, viewSawProtected,
                   badGrantViolation, badViewViolation, rotationFenced>>

BuggyUnlockStep1 ==
    /\ ~AtomicUnlockVerify
    /\ unlockPhase = "idle"
    /\ ~dbRevoked
    /\ AttackerKnows(dbGen)
    /\ unlockPhase' = "verified"
    /\ unlockVerifiedGen' = dbGen
    /\ UNCHANGED <<dbGen, dbRevoked, attackerTokens, viewPhase, viewHasUnlock,
                   viewCheckedGen, viewSawProtected, badGrantViolation, badViewViolation, rotationFenced>>

BuggyUnlockStep2 ==
    /\ ~AtomicUnlockVerify
    /\ unlockPhase = "verified"
    /\ attackerTokens' = attackerTokens \cup {dbGen}
    /\ badGrantViolation' = (badGrantViolation \/ (~AttackerKnows(dbGen)))
    /\ unlockPhase' = "idle"
    /\ UNCHANGED <<dbGen, dbRevoked, unlockVerifiedGen, viewPhase, viewHasUnlock,
                   viewCheckedGen, viewSawProtected, badViewViolation, rotationFenced>>

AtomicView ==
    /\ AtomicViewCheck
    /\ viewPhase = "idle"
    /\ ~dbRevoked
    /\ LET allowed == (dbGen = 0) \/ (dbGen \in attackerTokens) IN
       IF ~allowed THEN
          /\ rotationFenced' = (rotationFenced \/ (dbGen = 2 /\ (attackerTokens # {})))
          /\ UNCHANGED <<viewPhase, viewCheckedGen, viewSawProtected, badViewViolation>>
       ELSE IF SnapshotViewFetch THEN
          /\ viewSawProtected' = (viewSawProtected \/ dbGen > 0)
          /\ badViewViolation' = (badViewViolation \/ (dbGen = 2 /\ ~AttackerKnows(2)))
          /\ UNCHANGED <<viewPhase, viewCheckedGen, rotationFenced>>
       ELSE
          \* Separate autocommit query 2 fetches photos after query 1 unlock check.
          /\ viewPhase' = "fetching"
          /\ viewCheckedGen' = dbGen
          /\ UNCHANGED <<viewSawProtected, badViewViolation, rotationFenced>>
    /\ UNCHANGED <<dbGen, dbRevoked, attackerTokens, unlockPhase, unlockVerifiedGen,
                   viewHasUnlock, badGrantViolation>>

SplitViewFetchPhotos ==
    /\ viewPhase = "fetching"
    /\ viewPhase' = "idle"
    /\ IF ~dbRevoked THEN
          /\ viewSawProtected' = (viewSawProtected \/ dbGen > 0)
          /\ badViewViolation' = (badViewViolation \/ (dbGen = 2 /\ viewCheckedGen < 2))
       ELSE
          /\ UNCHANGED <<viewSawProtected, badViewViolation>>
    /\ UNCHANGED <<dbGen, dbRevoked, attackerTokens, unlockPhase, unlockVerifiedGen,
                   viewHasUnlock, viewCheckedGen, badGrantViolation, rotationFenced>>

BuggyViewStep1(transientErr) ==
    /\ ~AtomicViewCheck
    /\ viewPhase = "idle"
    /\ transientErr \in BOOLEAN
    /\ LET observedGen == IF transientErr THEN 0 ELSE dbGen
           hasUnlk == observedGen \in attackerTokens
       IN
        /\ viewPhase' = "checked"
        /\ viewHasUnlock' = hasUnlk
        /\ viewCheckedGen' = observedGen
    /\ UNCHANGED <<dbGen, dbRevoked, attackerTokens, unlockPhase, unlockVerifiedGen,
                   viewSawProtected, badGrantViolation, badViewViolation, rotationFenced>>

BuggyViewStep2 ==
    /\ ~AtomicViewCheck
    /\ viewPhase = "checked"
    /\ viewPhase' = "idle"
    /\ IF ~dbRevoked /\ (dbGen = 0 \/ viewHasUnlock) THEN
          /\ viewSawProtected' = (viewSawProtected \/ dbGen > 0)
          /\ badViewViolation' = (badViewViolation \/ (dbGen = 2))
       ELSE
          /\ UNCHANGED <<viewSawProtected, badViewViolation>>
    /\ UNCHANGED <<dbGen, dbRevoked, attackerTokens, unlockPhase, unlockVerifiedGen,
                   viewHasUnlock, viewCheckedGen, badGrantViolation, rotationFenced>>

TerminalDone ==
    /\ dbRevoked
    /\ unlockPhase = "idle"
    /\ viewPhase = "idle"
    /\ UNCHANGED vars

Next ==
    \/ \E g \in {1, 2} : OwnerRotatePassword(g)
    \/ OwnerRevoke
    \/ AtomicUnlock
    \/ BuggyUnlockStep1
    \/ BuggyUnlockStep2
    \/ AtomicView
    \/ SplitViewFetchPhotos
    \/ \E e \in BOOLEAN : BuggyViewStep1(e)
    \/ BuggyViewStep2
    \/ TerminalDone

Fairness ==
    /\ WF_vars(BuggyUnlockStep2)
    /\ WF_vars(BuggyViewStep2)
    /\ WF_vars(SplitViewFetchPhotos)

Spec == Init /\ [][Next]_vars /\ Fairness

NoFuturePasswordGrant ==
    /\ ~badGrantViolation
    /\ \A g \in attackerTokens : AttackerKnows(g)

NoAccessAfterPasswordRotation == ~badViewViolation

EventualInFlightFinish ==
    /\ (unlockPhase = "verified" ~> unlockPhase = "idle")
    /\ (viewPhase \in {"checked", "fetching"} ~> viewPhase = "idle")

NotWitnessRotationFenced == ~rotationFenced
===============================================================================
