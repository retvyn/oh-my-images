--------------------- MODULE lock_order_deadlock_freedom ---------------------
(*
 * Workspace Global PostgreSQL Lock-Order DAG (CE-B4, CE-B7, CE-B10, CE-C3, CE-C5).
 * Maps to: omi-core/src/{db,tiering}.rs, omi-svc-media/src/*, omi-svc-admin/src/*.
 * Arbitrary-N DAG acyclicity and pool-connection nesting depth (X7) are also checked
 * by scripts/verify_z3.py.
 *
 * Strictly ascending lock ranks:
 *   10 : L1a advisory (omi:idem)      11 : L1b advisory (omi:sub_lifecycle)
 *   12 : L1c advisory (omi:blob-mod)  15 : plans (FOR SHARE / FOR UPDATE)
 *   20 : orders_hot                   30 : order_payments_hot
 *   40 : coupons                      51, 52 : photo_routes (ORDER BY id ASC)
 *   60 : file_blobs                   70 : users
 *   81, 82 : albums (ORDER BY id ASC) 91, 92 : tags (ORDER BY id ASC)
 *
 * Regression toggles (FALSE reproduces bug):
 *   - StrictGlobalOrder: CE-B4/CE-B10/CE-C3 AB-BA deadlocks and unordered batch updates.
 *)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Txs,
    StrictGlobalOrder

Locks == {10, 11, 12, 15, 20, 30, 40, 51, 52, 60, 70, 81, 82, 91, 92}

TxKinds == {
    "none",
    "upload_fresh",
    "upload_dedup",
    "delete_photos_a",
    "delete_photos_b",
    "rehandle",
    "moderation",
    "batch_vis_a",
    "batch_vis_b",
    "tiering_cold",
    "add_photos",
    "move_photos_ab",
    "move_photos_ba",
    "upsert_tags",
    "decrement_tags",
    "upsert_plan",
    "create_order",
    "settle_order",
    "cancel_order",
    "delete_user",
    "sub_cleanup"
}

LockPlan(kind) ==
    IF StrictGlobalOrder THEN
        CASE kind = "upload_fresh"    -> <<70, 81>>
          [] kind = "upload_dedup"    -> <<60, 70, 81>>
          [] kind = "delete_photos_a" -> <<51, 52, 60, 70, 81, 82, 91, 92>>
          [] kind = "delete_photos_b" -> <<51, 52, 60, 70, 81, 82, 91, 92>>
          [] kind = "rehandle"        -> <<10, 51, 60, 70>>
          [] kind = "moderation"      -> <<12, 51, 60>>
          [] kind = "batch_vis_a"     -> <<51, 52>>
          [] kind = "batch_vis_b"     -> <<51, 52>>
          [] kind = "tiering_cold"    -> <<51, 52>>
          [] kind = "add_photos"      -> <<51, 52, 81>>
          [] kind = "move_photos_ab"  -> <<51, 81, 82>>
          [] kind = "move_photos_ba"  -> <<52, 81, 82>>
          [] kind = "upsert_tags"     -> <<91, 92>>
          [] kind = "decrement_tags"  -> <<91, 92>>
          [] kind = "upsert_plan"     -> <<15, 20>>
          [] kind = "create_order"    -> <<10, 11, 15, 40, 70>>
          [] kind = "settle_order"    -> <<11, 20, 30, 70>>
          [] kind = "cancel_order"    -> <<20, 30, 40>>
          [] kind = "delete_user"     -> <<70, 81, 82, 91, 92>>
          [] kind = "sub_cleanup"     -> <<11, 51, 52, 60, 70, 81, 82, 91, 92>>
          [] OTHER                    -> <<>>
    ELSE
        CASE kind = "upload_fresh"    -> <<70, 81>>
          [] kind = "upload_dedup"    -> <<60, 70, 81>>
          [] kind = "delete_photos_a" -> <<51, 52, 60, 81, 82, 91, 92, 70>>
          [] kind = "delete_photos_b" -> <<52, 51, 60, 81, 82, 91, 92, 70>>
          [] kind = "rehandle"        -> <<10, 51, 60, 70>>
          [] kind = "moderation"      -> <<12, 51, 60>>
          [] kind = "batch_vis_a"     -> <<51, 52>>
          [] kind = "batch_vis_b"     -> <<52, 51>>
          [] kind = "tiering_cold"    -> <<52, 51>>
          [] kind = "add_photos"      -> <<81>>
          [] kind = "move_photos_ab"  -> <<51, 82, 81>>
          [] kind = "move_photos_ba"  -> <<52, 81, 82>>
          [] kind = "upsert_tags"     -> <<92, 91>>
          [] kind = "decrement_tags"  -> <<91, 92>>
          [] kind = "upsert_plan"     -> <<15, 20>>
          [] kind = "create_order"    -> <<10, 11, 70, 40, 15>>
          [] kind = "settle_order"    -> <<20, 30, 11, 70>>
          [] kind = "cancel_order"    -> <<20, 30, 40>>
          [] kind = "delete_user"     -> <<70, 81, 82, 91, 92>>
          [] kind = "sub_cleanup"     -> <<11, 51, 52, 60, 70, 81, 82, 91, 92>>
          [] OTHER                    -> <<>>

VARIABLES
    txKind,
    txIdx,
    lockOwner,
    waitingOn,
    hadContention

vars == <<txKind, txIdx, lockOwner, waitingOn, hadContention>>

TypeOK ==
    /\ txKind \in [Txs -> TxKinds]
    /\ txIdx \in [Txs -> 1..10]
    /\ lockOwner \in [Locks -> Txs \cup {"none"}]
    /\ waitingOn \in [Txs -> Locks \cup {0}]
    /\ hadContention \in BOOLEAN

Init ==
    /\ txKind = [t \in Txs |-> "none"]
    /\ txIdx = [t \in Txs |-> 1]
    /\ lockOwner = [l \in Locks |-> "none"]
    /\ waitingOn = [t \in Txs |-> 0]
    /\ hadContention = FALSE

StartTx(t, kind) ==
    /\ txKind[t] = "none"
    /\ kind \in TxKinds \ {"none"}
    /\ txKind' = [txKind EXCEPT ![t] = kind]
    /\ txIdx' = [txIdx EXCEPT ![t] = 1]
    /\ waitingOn' = [waitingOn EXCEPT ![t] = 0]
    /\ UNCHANGED <<lockOwner, hadContention>>

AcquireNextLock(t) ==
    /\ txKind[t] # "none"
    /\ LET plan == LockPlan(txKind[t]) IN
       /\ txIdx[t] <= Len(plan)
       /\ LET lk == plan[txIdx[t]] IN
          IF lockOwner[lk] = "none" \/ lockOwner[lk] = t
          THEN /\ lockOwner' = [lockOwner EXCEPT ![lk] = t]
               /\ txIdx' = [txIdx EXCEPT ![t] = @ + 1]
               /\ waitingOn' = [waitingOn EXCEPT ![t] = 0]
               /\ UNCHANGED <<txKind, hadContention>>
          ELSE /\ waitingOn[t] # lk
               /\ waitingOn' = [waitingOn EXCEPT ![t] = lk]
               /\ hadContention' = TRUE
               /\ UNCHANGED <<txKind, txIdx, lockOwner>>

CommitAndRelease(t) ==
    /\ txKind[t] # "none"
    /\ txIdx[t] > Len(LockPlan(txKind[t]))
    /\ txKind' = [txKind EXCEPT ![t] = "none"]
    /\ txIdx' = [txIdx EXCEPT ![t] = 1]
    /\ waitingOn' = [waitingOn EXCEPT ![t] = 0]
    /\ lockOwner' = [l \in Locks |-> IF lockOwner[l] = t THEN "none" ELSE lockOwner[l]]
    /\ UNCHANGED <<hadContention>>

Next ==
    \E t \in Txs :
        \/ \E k \in TxKinds \ {"none"} : StartTx(t, k)
        \/ AcquireNextLock(t)
        \/ CommitAndRelease(t)

Fairness ==
    \A t \in Txs : SF_vars(AcquireNextLock(t)) /\ WF_vars(CommitAndRelease(t))

Spec == Init /\ [][Next]_vars /\ Fairness

WaitsFor(t1, t2) == waitingOn[t1] # 0 /\ lockOwner[waitingOn[t1]] = t2

NoWaitForCycle ==
    /\ \A t1, t2 \in Txs : ~(WaitsFor(t1, t2) /\ WaitsFor(t2, t1))
    /\ \A t \in Txs : ~WaitsFor(t, t)

StrictlyAscendingPlans ==
    StrictGlobalOrder =>
        \A k \in TxKinds \ {"none"} :
            LET p == LockPlan(k) IN
            \A i \in 1..(Len(p) - 1) : p[i] < p[i + 1]

AllTxEventuallyFinish ==
    \A t \in Txs : (txKind[t] # "none") ~> (txKind[t] = "none")

NotWitnessContention == ~hadContention
=============================================================================
