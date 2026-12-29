--------------------- MODULE subscription_cleanup_renewal ---------------------
(*
 * SubscriptionCleanupService::run_once racing with OrderService::grant_entitlements_tx
 * and AdminUserService::update_user group assignment.
 * Maps to: omi-svc-admin/src/{subscription_cleanup,order,admin}.rs.
 *
 * Regression toggles (FALSE reproduces bug):
 *   - LifecycleLockEnabled: CE-C1 cleanup vs renewal race without sub_lock_key.
 *   - AdminUpdateGroupLocksSub: ADM-02 admin update_user mutating user_groups without sub_lock_key.
 *)
EXTENDS Naturals

CONSTANTS
    LifecycleLockEnabled,
    AdminUpdateGroupLocksSub

VARIABLES
    subState,
    photos,
    uploadsAfterRenew,
    subLockHolder,
    userLockHolder,
    cleanupPc,
    renewPc,
    adminAssigned,
    deletedWhileActive,
    historyOrder,
    cleanupAbortedByRenewal

vars == <<subState, photos, uploadsAfterRenew, subLockHolder, userLockHolder,
          cleanupPc, renewPc, adminAssigned, deletedWhileActive, historyOrder,
          cleanupAbortedByRenewal>>

TypeOK ==
    /\ subState \in {"expired", "active"}
    /\ photos \in 0..2
    /\ uploadsAfterRenew \in 0..1
    /\ subLockHolder \in {"none", "cleanup", "renew", "admin"}
    /\ userLockHolder \in {"none", "cleanup", "renew"}
    /\ cleanupPc \in {"idle", "scanned", "locked", "deleting", "done"}
    /\ renewPc \in {"idle", "locked", "user_locked", "done"}
    /\ adminAssigned \in BOOLEAN
    /\ deletedWhileActive \in BOOLEAN
    /\ historyOrder \in {"none", "cleanup_then_renew", "renew_then_cleanup"}
    /\ cleanupAbortedByRenewal \in BOOLEAN

Init ==
    /\ subState = "expired"
    /\ photos = 1
    /\ uploadsAfterRenew = 0
    /\ subLockHolder = "none"
    /\ userLockHolder = "none"
    /\ cleanupPc = "idle"
    /\ renewPc = "idle"
    /\ adminAssigned = FALSE
    /\ deletedWhileActive = FALSE
    /\ historyOrder = "none"
    /\ cleanupAbortedByRenewal = FALSE

CleanupScan ==
    /\ cleanupPc = "idle"
    /\ subState = "expired"
    /\ cleanupPc' = "scanned"
    /\ UNCHANGED <<subState, photos, uploadsAfterRenew, subLockHolder, userLockHolder,
                   renewPc, adminAssigned, deletedWhileActive, historyOrder, cleanupAbortedByRenewal>>

CleanupAcquireAndRecheck ==
    /\ cleanupPc = "scanned"
    /\ IF LifecycleLockEnabled THEN
          /\ subLockHolder = "none"
          /\ IF subState = "expired" THEN
                /\ subLockHolder' = "cleanup"
                /\ cleanupPc' = "locked"
                /\ UNCHANGED cleanupAbortedByRenewal
             ELSE
                /\ subLockHolder' = "none"
                /\ cleanupPc' = "done"
                /\ cleanupAbortedByRenewal' = TRUE
       ELSE
          /\ cleanupPc' = "locked"
          /\ UNCHANGED <<subLockHolder, cleanupAbortedByRenewal>>
    /\ UNCHANGED <<subState, photos, uploadsAfterRenew, userLockHolder, renewPc,
                   adminAssigned, deletedWhileActive, historyOrder>>

CleanupAcquireUserLock ==
    /\ cleanupPc = "locked"
    /\ userLockHolder = "none"
    /\ userLockHolder' = "cleanup"
    /\ cleanupPc' = "deleting"
    /\ UNCHANGED <<subState, photos, uploadsAfterRenew, subLockHolder, renewPc,
                   adminAssigned, deletedWhileActive, historyOrder, cleanupAbortedByRenewal>>

CleanupFinishDelete ==
    /\ cleanupPc = "deleting"
    /\ userLockHolder = "cleanup"
    /\ deletedWhileActive' = (deletedWhileActive \/ (photos > 0 /\ subState = "active"))
    /\ photos' = 0
    /\ userLockHolder' = "none"
    /\ subLockHolder' = IF subLockHolder = "cleanup" THEN "none" ELSE subLockHolder
    /\ cleanupPc' = "done"
    /\ historyOrder' = IF historyOrder = "none" THEN "cleanup_then_renew" ELSE historyOrder
    /\ UNCHANGED <<subState, uploadsAfterRenew, renewPc, adminAssigned, cleanupAbortedByRenewal>>

RenewAcquireSubLock ==
    /\ renewPc = "idle"
    /\ ~adminAssigned
    /\ IF LifecycleLockEnabled THEN
          /\ subLockHolder = "none"
          /\ subLockHolder' = "renew"
       ELSE
          UNCHANGED subLockHolder
    /\ renewPc' = "locked"
    /\ UNCHANGED <<subState, photos, uploadsAfterRenew, userLockHolder, cleanupPc,
                   adminAssigned, deletedWhileActive, historyOrder, cleanupAbortedByRenewal>>

RenewAcquireUserLock ==
    /\ renewPc = "locked"
    /\ userLockHolder = "none"
    /\ userLockHolder' = "renew"
    /\ renewPc' = "user_locked"
    /\ UNCHANGED <<subState, photos, uploadsAfterRenew, subLockHolder, cleanupPc,
                   adminAssigned, deletedWhileActive, historyOrder, cleanupAbortedByRenewal>>

RenewCommit ==
    /\ renewPc = "user_locked"
    /\ userLockHolder = "renew"
    /\ subState' = "active"
    /\ userLockHolder' = "none"
    /\ subLockHolder' = IF subLockHolder = "renew" THEN "none" ELSE subLockHolder
    /\ renewPc' = "done"
    /\ historyOrder' = IF historyOrder = "none" THEN "renew_then_cleanup" ELSE historyOrder
    /\ UNCHANGED <<photos, uploadsAfterRenew, cleanupPc, adminAssigned, deletedWhileActive, cleanupAbortedByRenewal>>

\* ADM-02: Admin assigns user to active group. Must serialize on sub_lock_key when AdminUpdateGroupLocksSub.
AdminAssignGroup ==
    /\ ~adminAssigned
    /\ renewPc = "idle"
    /\ IF AdminUpdateGroupLocksSub THEN subLockHolder = "none" ELSE TRUE
    /\ subState' = "active"
    /\ adminAssigned' = TRUE
    /\ historyOrder' = IF historyOrder = "none" THEN "renew_then_cleanup" ELSE historyOrder
    /\ UNCHANGED <<photos, uploadsAfterRenew, subLockHolder, userLockHolder, cleanupPc,
                   renewPc, deletedWhileActive, cleanupAbortedByRenewal>>

UploadAfterRenewal ==
    /\ (renewPc = "done" \/ adminAssigned)
    /\ subState = "active"
    /\ uploadsAfterRenew = 0
    /\ photos < 2
    /\ photos' = photos + 1
    /\ uploadsAfterRenew' = 1
    /\ UNCHANGED <<subState, subLockHolder, userLockHolder, cleanupPc, renewPc,
                   adminAssigned, deletedWhileActive, historyOrder, cleanupAbortedByRenewal>>

Done ==
    /\ (cleanupPc = "done" \/ (cleanupPc = "idle" /\ subState = "active"))
    /\ (renewPc = "done" \/ adminAssigned)
    /\ subLockHolder = "none"
    /\ userLockHolder = "none"
    /\ UNCHANGED vars

Next ==
    \/ CleanupScan
    \/ CleanupAcquireAndRecheck
    \/ CleanupAcquireUserLock
    \/ CleanupFinishDelete
    \/ RenewAcquireSubLock
    \/ RenewAcquireUserLock
    \/ RenewCommit
    \/ AdminAssignGroup
    \/ UploadAfterRenewal
    \/ Done

Fairness ==
    /\ WF_vars(CleanupAcquireAndRecheck)
    /\ WF_vars(CleanupAcquireUserLock)
    /\ WF_vars(CleanupFinishDelete)
    /\ WF_vars(RenewAcquireSubLock)
    /\ WF_vars(RenewAcquireUserLock)
    /\ WF_vars(RenewCommit)

Spec == Init /\ [][Next]_vars /\ Fairness

NeverDeleteActiveSubscriberPhotos == ~deletedWhileActive

StrictLockOrder ==
    LifecycleLockEnabled =>
        /\ (userLockHolder = "cleanup" => subLockHolder = "cleanup")
        /\ (userLockHolder = "renew" => subLockHolder = "renew")

LinearizableOutcome ==
    ((renewPc = "done" \/ adminAssigned) /\ cleanupPc \in {"done", "idle"}) =>
        /\ subState = "active"
        /\ (historyOrder = "cleanup_then_renew" => photos = uploadsAfterRenew)
        /\ (historyOrder = "renew_then_cleanup" => photos = 1 + uploadsAfterRenew)

EventualResolution ==
    <>((cleanupPc = "done" \/ cleanupPc = "idle") /\ (renewPc = "done" \/ adminAssigned)
        /\ subLockHolder = "none" /\ userLockHolder = "none")

NotWitnessCleanupAborted == ~cleanupAbortedByRenewal
=============================================================================
