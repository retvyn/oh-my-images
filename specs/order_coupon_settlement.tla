------------------------- MODULE order_coupon_settlement -------------------------
(*
 * Order, coupon, payment settlement, PayPal capture, plan snapshot immutability,
 * and non-renewable uniqueness (`crates/omi-svc-admin/src/{order,coupon,plan}.rs`).
 * Canonical slot allocation symmetry breaking cuts state space ~10x without losing coverage.
 *
 * Regression toggles (when FALSE):
 *   - `GuardNonRenewExpiryWindow`: reproduces CE-C1 (`has_active_plan_subscription_tx` skips overdue pending).
 *   - `GuardPayPalCaptureCancel`: reproduces CE-C4 (`cancel_order`/`expire_pending_orders` races capture).
 *   - `PlanSnapshotImmutable`: reproduces CE-C5 (`upsert_plan` mutates terms with pending orders).
 *   - `MergeCallbackPreserveCapture`: reproduces F-03 (`PayAtt::set` late `V_PEND` wipes `capture_state`).
 *   - `GuardUncertainCapture`: reproduces F-04 (capture timeout maps to unguarded `capture_failed`).
 *   - `RejectDuplicatePlanPriceId`: reproduces F-06 (duplicate `pr.id` bypasses `mutates_terms`).
 *   - `CloseLosingPaymentsOnSettle`: reproduces PAY-01 (losing/abandoned `initiated` payments stay open;
 *     enforced in Wave 2.1 `PAY-01` across cancel/expire/settle).
 * Note: `AdminRefund` records `refunded` without revoking already-granted `user_groups` days.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Users,                        \* e.g. {"u1", "u2"}
    Orders,                       \* e.g. {"o1", "o2"}
    Payments,                     \* e.g. {"p1", "p2"}
    MaxUses,                      \* e.g. 1
    PlanDuration,                 \* e.g. 30
    GuardNonRenewExpiryWindow,    \* FALSE reproduces CE-C1
    GuardPayPalCaptureCancel,     \* FALSE reproduces CE-C4
    PlanSnapshotImmutable,        \* FALSE reproduces CE-C5
    MergeCallbackPreserveCapture, \* FALSE reproduces F-03
    GuardUncertainCapture,        \* FALSE reproduces F-04
    RejectDuplicatePlanPriceId,   \* FALSE reproduces F-06
    CloseLosingPaymentsOnSettle   \* FALSE reproduces PAY-01

OrderStatuses == {"free", "pending", "paid", "cancelled", "expired", "refunded"}
PaymentStatuses == {
    "free", "initiated", "capturing", "captured",
    "capture_uncertain", "capture_failed", "succeeded", "closed"
}
ActiveCaptureStates == {"capturing", "captured", "capture_uncertain"}
OpenPaymentStates == {"initiated", "capturing", "captured", "capture_uncertain"}

VARIABLES
    orderStatus,        \* [Orders -> OrderStatuses]
    orderUser,          \* [Orders -> Users \cup {"none"}]
    orderUsedCoupon,    \* [Orders -> BOOLEAN]
    orderNonRenewable,  \* [Orders -> BOOLEAN]
    orderOverdue,       \* [Orders -> BOOLEAN] (expires_at <= now() before expire cron)
    orderPlanVer,       \* [Orders -> 1..2] (plan version at order creation)
    currentPlanVer,     \* 1..2 (admin plan mutation for CE-C5 / F-06)
    payStatus,          \* [Orders -> [Payments -> PaymentStatuses]]
    settledPayment,     \* [Orders -> Payments \cup {"none"}]
    couponUsed,         \* 0..MaxUses
    grantsForOrder,     \* [Orders -> 0..1]
    userGrantedDays,    \* [Users -> 0..(Cardinality(Orders) * PlanDuration)]
    unprotectedCapture, \* [Orders -> BOOLEAN] (TRUE only when F-03/F-04 leaves live capture unguarded)
    captureOrphaned,    \* BOOLEAN (PayPal capture orphaned by concurrent cancel/expire)
    planDiverged,       \* BOOLEAN (pending order settled with mutated plan)
    losingClosedWitness \* BOOLEAN (non-vacuity witness: competing payment race closed cleanly)

vars == <<
    orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
    orderPlanVer, currentPlanVer, payStatus, settledPayment, couponUsed,
    grantsForOrder, userGrantedDays, unprotectedCapture, captureOrphaned,
    planDiverged, losingClosedWitness
>>

ActiveCouponOrders ==
    {o \in Orders : orderUsedCoupon[o] /\ orderStatus[o] \in {"pending", "paid", "refunded"}}

PaidCouponOrders ==
    {o \in Orders : orderUsedCoupon[o] /\ orderStatus[o] \in {"paid", "refunded"}}

PaidOrdersOf(u) ==
    {o \in Orders : orderUser[o] = u /\ orderStatus[o] \in {"paid", "refunded"}}

NonRenewActiveOf(u) ==
    {o \in Orders : orderUser[o] = u /\ orderNonRenewable[o] /\ orderStatus[o] \in {"pending", "paid"}}

NonRenewPaidOf(u) ==
    {o \in Orders : orderUser[o] = u /\ orderNonRenewable[o] /\ orderStatus[o] = "paid"}

\* When GuardNonRenewExpiryWindow = FALSE, ignores overdue pending orders (`orderOverdue`).
NonRenewVisibleAtCreate(u) ==
    IF GuardNonRenewExpiryWindow
    THEN NonRenewActiveOf(u)
    ELSE {o \in Orders : orderUser[o] = u /\ orderNonRenewable[o] /\
                         (orderStatus[o] = "paid" \/ (orderStatus[o] = "pending" /\ ~orderOverdue[o]))}

SucceededPaymentsOf(o) ==
    {p \in Payments : payStatus[o][p] = "succeeded"}

HasActiveCapture(o) ==
    \E p \in Payments : payStatus[o][p] \in ActiveCaptureStates

TypeOK ==
    /\ orderStatus \in [Orders -> OrderStatuses]
    /\ orderUser \in [Orders -> Users \cup {"none"}]
    /\ orderUsedCoupon \in [Orders -> BOOLEAN]
    /\ orderNonRenewable \in [Orders -> BOOLEAN]
    /\ orderOverdue \in [Orders -> BOOLEAN]
    /\ orderPlanVer \in [Orders -> 1..2]
    /\ currentPlanVer \in 1..2
    /\ payStatus \in [Orders -> [Payments -> PaymentStatuses]]
    /\ settledPayment \in [Orders -> Payments \cup {"none"}]
    /\ couponUsed \in 0..MaxUses
    /\ grantsForOrder \in [Orders -> 0..1]
    /\ userGrantedDays \in [Users -> 0..(Cardinality(Orders) * PlanDuration)]
    /\ unprotectedCapture \in [Orders -> BOOLEAN]
    /\ captureOrphaned \in BOOLEAN
    /\ planDiverged \in BOOLEAN
    /\ losingClosedWitness \in BOOLEAN

Init ==
    /\ orderStatus = [o \in Orders |-> "free"]
    /\ orderUser = [o \in Orders |-> "none"]
    /\ orderUsedCoupon = [o \in Orders |-> FALSE]
    /\ orderNonRenewable = [o \in Orders |-> FALSE]
    /\ orderOverdue = [o \in Orders |-> FALSE]
    /\ orderPlanVer = [o \in Orders |-> 1]
    /\ currentPlanVer = 1
    /\ payStatus = [o \in Orders |-> [p \in Payments |-> "free"]]
    /\ settledPayment = [o \in Orders |-> "none"]
    /\ couponUsed = 0
    /\ grantsForOrder = [o \in Orders |-> 0]
    /\ userGrantedDays = [u \in Users |-> 0]
    /\ unprotectedCapture = [o \in Orders |-> FALSE]
    /\ captureOrphaned = FALSE
    /\ planDiverged = FALSE
    /\ losingClosedWitness = FALSE

CreateOrder(o, u, useCoupon, nonRenew) ==
    /\ orderStatus[o] = "free"
    /\ (o = "o1" => u = "u1")
    /\ (o = "o2" => orderStatus["o1"] # "free")
    /\ (useCoupon => couponUsed < MaxUses)
    /\ (nonRenew => NonRenewVisibleAtCreate(u) = {})
    /\ orderStatus' = [orderStatus EXCEPT ![o] = "pending"]
    /\ orderUser' = [orderUser EXCEPT ![o] = u]
    /\ orderUsedCoupon' = [orderUsedCoupon EXCEPT ![o] = useCoupon]
    /\ orderNonRenewable' = [orderNonRenewable EXCEPT ![o] = nonRenew]
    /\ orderOverdue' = [orderOverdue EXCEPT ![o] = FALSE]
    /\ orderPlanVer' = [orderPlanVer EXCEPT ![o] = currentPlanVer]
    /\ couponUsed' = IF useCoupon THEN couponUsed + 1 ELSE couponUsed
    /\ UNCHANGED <<currentPlanVer, payStatus, settledPayment, grantsForOrder, userGrantedDays,
                   unprotectedCapture, captureOrphaned, planDiverged, losingClosedWitness>>

\* Wall clock passes `order.expires_at` before `expire_pending_orders` cron runs (CE-C1).
OrderPassesExpiresAt(o) ==
    /\ orderStatus[o] = "pending"
    /\ orderNonRenewable[o]
    /\ ~orderOverdue[o]
    /\ orderOverdue' = [orderOverdue EXCEPT ![o] = TRUE]
    /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderPlanVer,
                   currentPlanVer, payStatus, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, unprotectedCapture, captureOrphaned, planDiverged, losingClosedWitness>>

\* Admin updates plan entitlements/prices (`plan.rs` `upsert_plan`, CE-C5).
AdminMutatePlan ==
    /\ currentPlanVer = 1
    /\ orderStatus["o1"] \in {"pending", "paid"}
    /\ PlanSnapshotImmutable => (\A o \in Orders : orderStatus[o] # "pending")
    /\ currentPlanVer' = 2
    /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
                   orderPlanVer, payStatus, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, unprotectedCapture, captureOrphaned, planDiverged, losingClosedWitness>>

\* F-06: duplicate `pr.id` in `upsert_plan` (`[original_X, mutated_X]`) bypasses `mutates_terms`
\* when `RejectDuplicatePlanPriceId = FALSE` even while `PlanSnapshotImmutable = TRUE`.
AdminUpsertDuplicatePriceId ==
    /\ ~RejectDuplicatePlanPriceId
    /\ currentPlanVer = 1
    /\ \E o \in Orders : orderStatus[o] = "pending"
    /\ currentPlanVer' = 2
    /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
                   orderPlanVer, payStatus, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, unprotectedCapture, captureOrphaned, planDiverged, losingClosedWitness>>

InitiatePayment(o, p) ==
    /\ orderStatus[o] = "pending"
    /\ payStatus[o][p] = "free"
    /\ (p = "p2" => payStatus[o]["p1"] # "free")
    /\ payStatus' = [payStatus EXCEPT ![o][p] = "initiated"]
    /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
                   orderPlanVer, currentPlanVer, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, unprotectedCapture, captureOrphaned, planDiverged, losingClosedWitness>>

\* `capture_paypal` commits `capture_state = 'capturing'` under `omi:paypal-capture` before HTTP call.
\* Canonical single-order capture (`o = "o1"`) keeps state space compact; PayPal capture is per-order
\* while `o1` still exercises both `p1`/`p2` races, coupons, non-renewable checks, and plan mutations.
StartPayPalCapture(o, p) ==
    /\ o = "o1"
    /\ orderStatus[o] = "pending"
    /\ payStatus[o][p] = "initiated"
    /\ ~HasActiveCapture(o)
    /\ payStatus' = [payStatus EXCEPT ![o][p] = "capturing"]
    /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
                   orderPlanVer, currentPlanVer, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, unprotectedCapture, captureOrphaned, planDiverged, losingClosedWitness>>

PayPalCaptureSucceed(o, p) ==
    /\ orderStatus[o] = "pending"
    /\ payStatus[o][p] = "capturing"
    /\ payStatus' = [payStatus EXCEPT ![o][p] = "captured"]
    /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
                   orderPlanVer, currentPlanVer, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, unprotectedCapture, captureOrphaned, planDiverged, losingClosedWitness>>

PayPalCaptureDefiniteFail(o, p) ==
    /\ orderStatus[o] = "pending"
    /\ payStatus[o][p] = "capturing"
    /\ payStatus' = [payStatus EXCEPT ![o][p] = "capture_failed"]
    /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
                   orderPlanVer, currentPlanVer, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, unprotectedCapture, captureOrphaned, planDiverged, losingClosedWitness>>

\* F-04: ambiguous HTTP timeout during `capture_paypal` (PayPal may have captured funds).
PayPalCaptureTimeout(o, p) ==
    /\ orderStatus[o] = "pending"
    /\ payStatus[o][p] = "capturing"
    /\ IF GuardUncertainCapture THEN
          /\ payStatus' = [payStatus EXCEPT ![o][p] = "capture_uncertain"]
          /\ UNCHANGED unprotectedCapture
       ELSE
          /\ payStatus' = [payStatus EXCEPT ![o][p] = "capture_failed"]
          /\ unprotectedCapture' = [unprotectedCapture EXCEPT ![o] = TRUE]
    /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
                   orderPlanVer, currentPlanVer, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, captureOrphaned, planDiverged, losingClosedWitness>>

\* F-04: reconciliation cron resolves crashed `capturing` or timed-out `capture_uncertain` rows.
ReconcileCapture(o, p) ==
    /\ orderStatus[o] = "pending"
    /\ payStatus[o][p] \in {"capturing", "capture_uncertain"}
    /\ \E outcome \in {"captured", "capture_failed"} :
        payStatus' = [payStatus EXCEPT ![o][p] = outcome]
    /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
                   orderPlanVer, currentPlanVer, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, unprotectedCapture, captureOrphaned, planDiverged, losingClosedWitness>>

\* F-03: late `V_PEND` webhook calls `PayAtt::set`; when `MergeCallbackPreserveCapture = FALSE`,
\* wholesale overwrite wipes `capture_state` mid-capture; when TRUE, JSONB merge / column preserves it.
LateVPendWebhook(o, p) ==
    /\ orderStatus[o] = "pending"
    /\ payStatus[o][p] \in ActiveCaptureStates
    /\ IF MergeCallbackPreserveCapture THEN
          UNCHANGED vars
       ELSE
          /\ ~unprotectedCapture[o]
          /\ payStatus' = [payStatus EXCEPT ![o][p] = "initiated"]
          /\ unprotectedCapture' = [unprotectedCapture EXCEPT ![o] = TRUE]
          /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
                         orderPlanVer, currentPlanVer, settledPayment, couponUsed, grantsForOrder,
                         userGrantedDays, captureOrphaned, planDiverged, losingClosedWitness>>

SettlePendingPayment(o, p) ==
    /\ orderStatus[o] = "pending"
    /\ payStatus[o][p] \in {"initiated", "captured"}
    /\ settledPayment[o] = "none"
    /\ grantsForOrder[o] = 0
    /\ LET u == orderUser[o] IN
       /\ (GuardNonRenewExpiryWindow /\ orderNonRenewable[o]) => (NonRenewPaidOf(u) = {})
       /\ planDiverged' = (planDiverged \/ (orderPlanVer[o] # currentPlanVer))
       /\ orderStatus' = [orderStatus EXCEPT ![o] = "paid"]
       /\ payStatus' = [payStatus EXCEPT ![o][p] = "succeeded"]
       /\ settledPayment' = [settledPayment EXCEPT ![o] = p]
       /\ grantsForOrder' = [grantsForOrder EXCEPT ![o] = 1]
       /\ userGrantedDays' = [userGrantedDays EXCEPT ![u] = @ + PlanDuration]
    /\ UNCHANGED <<orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue, orderPlanVer,
                   currentPlanVer, couponUsed, unprotectedCapture, captureOrphaned, losingClosedWitness>>

CloseLosingPayment(o, p) ==
    /\ CloseLosingPaymentsOnSettle
    /\ payStatus[o][p] \in OpenPaymentStates
    /\ (orderStatus[o] # "pending" \/ settledPayment[o] # "none")
    /\ settledPayment[o] # p
    /\ payStatus' = [payStatus EXCEPT ![o][p] = "closed"]
    /\ losingClosedWitness' = TRUE
    /\ UNCHANGED <<orderStatus, orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue,
                   orderPlanVer, currentPlanVer, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, unprotectedCapture, captureOrphaned, planDiverged>>

\* CE-C4 / F-03 / F-04: blocked while an active/uncertain capture is in progress (`CAP_BUSY`).
CancelOrder(o) ==
    /\ orderStatus[o] = "pending"
    /\ GuardPayPalCaptureCancel => ~HasActiveCapture(o)
    /\ captureOrphaned' = (captureOrphaned \/ HasActiveCapture(o) \/ unprotectedCapture[o])
    /\ orderStatus' = [orderStatus EXCEPT ![o] = "cancelled"]
    /\ orderOverdue' = [orderOverdue EXCEPT ![o] = FALSE]
    /\ couponUsed' = IF orderUsedCoupon[o] THEN couponUsed - 1 ELSE couponUsed
    /\ UNCHANGED <<orderUser, orderUsedCoupon, orderNonRenewable, orderPlanVer,
                   currentPlanVer, payStatus, settledPayment, grantsForOrder, userGrantedDays,
                   unprotectedCapture, planDiverged, losingClosedWitness>>

\* Blocked while an active/uncertain capture is in progress (`EXP_BUSY`).
ExpireOrder(o) ==
    /\ orderStatus[o] = "pending"
    /\ GuardPayPalCaptureCancel => ~HasActiveCapture(o)
    /\ captureOrphaned' = (captureOrphaned \/ HasActiveCapture(o) \/ unprotectedCapture[o])
    /\ orderStatus' = [orderStatus EXCEPT ![o] = "expired"]
    /\ orderOverdue' = [orderOverdue EXCEPT ![o] = FALSE]
    /\ couponUsed' = IF orderUsedCoupon[o] THEN couponUsed - 1 ELSE couponUsed
    /\ UNCHANGED <<orderUser, orderUsedCoupon, orderNonRenewable, orderPlanVer,
                   currentPlanVer, payStatus, settledPayment, grantsForOrder, userGrantedDays,
                   unprotectedCapture, planDiverged, losingClosedWitness>>

DuplicateSettleNoOp(o, p) ==
    /\ orderStatus[o] = "paid"
    /\ settledPayment[o] = p
    /\ payStatus[o][p] = "succeeded"
    /\ UNCHANGED vars

LateWebhookRejected(o) ==
    /\ orderStatus[o] \in {"cancelled", "expired", "refunded"}
    /\ UNCHANGED vars

AdminRefund(o) ==
    /\ orderStatus[o] = "paid"
    /\ orderStatus' = [orderStatus EXCEPT ![o] = "refunded"]
    /\ UNCHANGED <<orderUser, orderUsedCoupon, orderNonRenewable, orderOverdue, orderPlanVer,
                   currentPlanVer, payStatus, settledPayment, couponUsed, grantsForOrder,
                   userGrantedDays, unprotectedCapture, captureOrphaned, planDiverged, losingClosedWitness>>

Next ==
    \/ AdminMutatePlan
    \/ AdminUpsertDuplicatePriceId
    \/ \E o \in Orders, u \in Users, uc \in BOOLEAN, nr \in BOOLEAN : CreateOrder(o, u, uc, nr)
    \/ \E o \in Orders, p \in Payments :
        \/ InitiatePayment(o, p)
        \/ StartPayPalCapture(o, p)
        \/ PayPalCaptureSucceed(o, p)
        \/ PayPalCaptureDefiniteFail(o, p)
        \/ PayPalCaptureTimeout(o, p)
        \/ ReconcileCapture(o, p)
        \/ LateVPendWebhook(o, p)
        \/ SettlePendingPayment(o, p)
        \/ CloseLosingPayment(o, p)
        \/ DuplicateSettleNoOp(o, p)
    \/ \E o \in Orders :
        \/ OrderPassesExpiresAt(o)
        \/ CancelOrder(o)
        \/ ExpireOrder(o)
        \/ LateWebhookRejected(o)
        \/ AdminRefund(o)

Fairness ==
    /\ \A o \in Orders, p \in Payments :
        /\ WF_vars(ReconcileCapture(o, p))
        /\ WF_vars(CloseLosingPayment(o, p))
    /\ \A o \in Orders :
        WF_vars(ExpireOrder(o) \/ CancelOrder(o) \/ (\E p \in Payments : SettlePendingPayment(o, p)))

Spec == Init /\ [][Next]_vars /\ Fairness

CouponLedgerExact ==
    /\ couponUsed = Cardinality(ActiveCouponOrders)
    /\ couponUsed <= MaxUses
    /\ Cardinality(PaidCouponOrders) <= MaxUses

AtMostOneGrantPerOrder ==
    \A o \in Orders :
        /\ grantsForOrder[o] <= 1
        /\ (orderStatus[o] \in {"paid", "refunded"}) <=> (grantsForOrder[o] = 1)

NonRenewableUnique ==
    \A u \in Users :
        /\ Cardinality(NonRenewActiveOf(u)) <= 1
        /\ Cardinality(NonRenewPaidOf(u)) <= 1

SubscriptionDurationConserved ==
    \A u \in Users : userGrantedDays[u] = Cardinality(PaidOrdersOf(u)) * PlanDuration

SingleSucceededPaymentPerOrder ==
    \A o \in Orders :
        /\ Cardinality(SucceededPaymentsOf(o)) <= 1
        /\ (orderStatus[o] \in {"paid", "refunded"}) <=> (settledPayment[o] # "none")
        /\ (settledPayment[o] # "none") =>
            (payStatus[o][settledPayment[o]] = "succeeded" /\ SucceededPaymentsOf(o) = {settledPayment[o]})

PayPalCaptureCoherent == ~captureOrphaned

NoPlanDivergenceOnSettle == ~planDiverged

PendingOrderResolves ==
    \A o \in Orders :
        [](orderStatus[o] = "pending" => <>(orderStatus[o] \in {"paid", "cancelled", "expired"}))

LosingPaymentCloses ==
    \A o \in Orders, p \in Payments :
        []((orderStatus[o] # "pending" /\ payStatus[o][p] \in OpenPaymentStates) =>
            <>(payStatus[o][p] = "closed"))

\* Non-vacuity witness (refuted by TLC in tlc-non-vacuous):
NotWitnessRaceClosed == ~losingClosedWitness
===============================================================================
