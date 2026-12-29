------------------------- MODULE verify_code_dispatch -------------------------
(*
 * Verification code async dispatch state machine (`crates/omi-svc-media/src/auth.rs`:
 * `send_verify_code_verified`, `set_verify_state`, `SET_SEC_Q`, `enq_k`, `FAIL_ENQ_Q`;
 * `migrations/0011_verify_code_dispatch_state.sql`).
 * Delivery semantics: external mail/SMS send is at-least-once across crash-after-accept
 * (`providerAccepts <= MaxAttempts`), not at-most-once.
 *
 * Regression toggles (when FALSE):
 *   - `ClaimFenceEnabled`: reproduces CE-A2 (stalled worker clobbers newer claim/terminal state).
 *   - `GuardSecretWriteBack`: reproduces CE-A3 (sync retryable fallback writes secret after consume/terminal).
 *   - `AtomicSecretAndEnqueue`: non-transactional `SET_SEC_Q` + `enq_k`; crash between them leaves
 *     `secretPresent = TRUE` with `dispatchState = "pending"` and no enqueued job.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,                \* e.g. {"w1", "w2"}
    MaxAttempts,            \* e.g. 2
    MaxPreSendCrashes,      \* e.g. 1
    ClaimFenceEnabled,      \* FALSE reproduces CE-A2
    GuardSecretWriteBack,   \* FALSE reproduces CE-A3
    AtomicSecretAndEnqueue  \* FALSE reproduces crash between SET_SEC_Q and enq_k

DispatchStates == {"pending", "claimed", "sent", "uncertain", "failed"}
EnqueuePhases  == {"init", "secret_only", "done", "crashed"}
WorkerPhases   == {"idle", "claimed", "provider_accepted", "provider_rejected", "provider_uncertain"}

VARIABLES
    dispatchState,      \* DispatchStates
    enqueuePhase,       \* EnqueuePhases (`SET_SEC_Q` + `enq_k` handoff)
    jobEnqueued,        \* BOOLEAN (`enq_k` inserted async dispatch job)
    claimOwner,         \* Workers \cup {"none"}
    claimFence,         \* 0..MaxAttempts (monotonic claim_expires_at fencing token in DB)
    claimExpired,       \* BOOLEAN
    secretPresent,      \* BOOLEAN (verify_codes.dispatch_secret_enc IS NOT NULL)
    consumed,           \* BOOLEAN (verify_codes.consumed_at IS NOT NULL or expired)
    attempts,           \* 0..MaxAttempts
    preSendCrashes,     \* 0..MaxPreSendCrashes
    providerAccepts,    \* 0..MaxAttempts
    workerPhase,        \* [Workers -> WorkerPhases]
    workerFence,        \* [Workers -> 0..MaxAttempts] (fencing token held by worker)
    syncRetryPending,   \* BOOLEAN (in-flight sync retryable fallback)
    clobberViolation,   \* BOOLEAN (TRUE if stale worker overwrites newer claim/terminal row)
    staleClaimFenced    \* BOOLEAN (non-vacuity witness: stalled worker hit CAS fence)

vars == <<
    dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence, claimExpired,
    secretPresent, consumed, attempts, preSendCrashes, providerAccepts,
    workerPhase, workerFence, syncRetryPending, clobberViolation, staleClaimFenced
>>

TypeOK ==
    /\ dispatchState \in DispatchStates
    /\ enqueuePhase \in EnqueuePhases
    /\ jobEnqueued \in BOOLEAN
    /\ claimOwner \in Workers \cup {"none"}
    /\ claimFence \in 0..MaxAttempts
    /\ claimExpired \in BOOLEAN
    /\ secretPresent \in BOOLEAN
    /\ consumed \in BOOLEAN
    /\ attempts \in 0..MaxAttempts
    /\ preSendCrashes \in 0..MaxPreSendCrashes
    /\ providerAccepts \in 0..MaxAttempts
    /\ workerPhase \in [Workers -> WorkerPhases]
    /\ workerFence \in [Workers -> 0..MaxAttempts]
    /\ syncRetryPending \in BOOLEAN
    /\ clobberViolation \in BOOLEAN
    /\ staleClaimFenced \in BOOLEAN

Init ==
    /\ dispatchState = "pending"
    /\ enqueuePhase = "init"
    /\ jobEnqueued = FALSE
    /\ claimOwner = "none"
    /\ claimFence = 0
    /\ claimExpired = FALSE
    /\ secretPresent = FALSE
    /\ consumed = FALSE
    /\ attempts = 0
    /\ preSendCrashes = 0
    /\ providerAccepts = 0
    /\ workerPhase = [w \in Workers |-> "idle"]
    /\ workerFence = [w \in Workers |-> 0]
    /\ syncRetryPending = TRUE
    /\ clobberViolation = FALSE
    /\ staleClaimFenced = FALSE

\* Step 0 (atomic when `AtomicSecretAndEnqueue = TRUE`): `SET_SEC_Q` + `enq_k` in one tx.
WriteSecretAndEnqueue ==
    /\ AtomicSecretAndEnqueue
    /\ enqueuePhase = "init"
    /\ ~consumed
    /\ dispatchState = "pending"
    /\ enqueuePhase' = "done"
    /\ secretPresent' = TRUE
    /\ jobEnqueued' = TRUE
    /\ UNCHANGED <<dispatchState, claimOwner, claimFence, claimExpired, consumed, attempts,
                   preSendCrashes, providerAccepts, workerPhase, workerFence,
                   syncRetryPending, clobberViolation, staleClaimFenced>>

\* Step 0 (non-atomic when `AtomicSecretAndEnqueue = FALSE`): `SET_SEC_Q` outside tx, then `enq_k`.
WriteSecretOnly ==
    /\ ~AtomicSecretAndEnqueue
    /\ enqueuePhase = "init"
    /\ ~consumed
    /\ dispatchState = "pending"
    /\ enqueuePhase' = "secret_only"
    /\ secretPresent' = TRUE
    /\ UNCHANGED <<dispatchState, jobEnqueued, claimOwner, claimFence, claimExpired, consumed,
                   attempts, preSendCrashes, providerAccepts, workerPhase, workerFence,
                   syncRetryPending, clobberViolation, staleClaimFenced>>

EnqueueJobAfterSecret ==
    /\ ~AtomicSecretAndEnqueue
    /\ enqueuePhase = "secret_only"
    /\ enqueuePhase' = "done"
    /\ jobEnqueued' = TRUE
    /\ UNCHANGED <<dispatchState, claimOwner, claimFence, claimExpired, secretPresent, consumed,
                   attempts, preSendCrashes, providerAccepts, workerPhase, workerFence,
                   syncRetryPending, clobberViolation, staleClaimFenced>>

CrashBetweenSecretAndEnqueue ==
    /\ ~AtomicSecretAndEnqueue
    /\ enqueuePhase = "secret_only"
    /\ enqueuePhase' = "crashed"
    /\ UNCHANGED <<dispatchState, jobEnqueued, claimOwner, claimFence, claimExpired, secretPresent,
                   consumed, attempts, preSendCrashes, providerAccepts, workerPhase, workerFence,
                   syncRetryPending, clobberViolation, staleClaimFenced>>

\* Step 1: Worker atomically claims an enqueued pending or claim-expired verify_code with secret intact.
ClaimDispatch(w) ==
    /\ workerPhase[w] = "idle"
    /\ jobEnqueued
    /\ secretPresent
    /\ ~consumed
    /\ attempts < MaxAttempts
    /\ (dispatchState = "pending" \/ (dispatchState = "claimed" /\ claimExpired))
    /\ LET nextFence == claimFence + 1 IN
       /\ dispatchState' = "claimed"
       /\ claimOwner' = w
       /\ claimFence' = nextFence
       /\ claimExpired' = FALSE
       /\ attempts' = attempts + 1
       /\ workerPhase' = [workerPhase EXCEPT ![w] = "claimed"]
       /\ workerFence' = [workerFence EXCEPT ![w] = nextFence]
    /\ UNCHANGED <<enqueuePhase, jobEnqueued, secretPresent, consumed, preSendCrashes,
                   providerAccepts, syncRetryPending, clobberViolation, staleClaimFenced>>

\* Worker crashes after DB claim and before calling external provider.
CrashAfterClaimBeforeSend(w) ==
    /\ workerPhase[w] = "claimed"
    /\ preSendCrashes < MaxPreSendCrashes
    /\ preSendCrashes' = preSendCrashes + 1
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
    /\ workerFence' = [workerFence EXCEPT ![w] = 0]
    /\ UNCHANGED <<dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence, claimExpired,
                   secretPresent, consumed, attempts, providerAccepts,
                   syncRetryPending, clobberViolation, staleClaimFenced>>

\* Lease can expire while worker is stalled in flight.
ClaimExpires ==
    /\ dispatchState = "claimed"
    /\ ~claimExpired
    /\ claimExpired' = TRUE
    /\ UNCHANGED <<dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence, secretPresent,
                   consumed, attempts, preSendCrashes, providerAccepts, workerPhase, workerFence,
                   syncRetryPending, clobberViolation, staleClaimFenced>>

\* External provider accepts (may occur after lease expired if worker stalled in HTTP call).
ProviderAccept(w) ==
    /\ workerPhase[w] = "claimed"
    /\ providerAccepts < MaxAttempts
    /\ providerAccepts' = providerAccepts + 1
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "provider_accepted"]
    /\ UNCHANGED <<dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence, claimExpired,
                   secretPresent, consumed, attempts, preSendCrashes, workerFence,
                   syncRetryPending, clobberViolation, staleClaimFenced>>

\* External provider rejects before acceptance (4xx/5xx).
ProviderReject(w) ==
    /\ workerPhase[w] = "claimed"
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "provider_rejected"]
    /\ UNCHANGED <<dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence, claimExpired,
                   secretPresent, consumed, attempts, preSendCrashes, providerAccepts, workerFence,
                   syncRetryPending, clobberViolation, staleClaimFenced>>

\* External provider times out (uncertain whether upstream accepted).
ProviderUncertainTimeout(w) ==
    /\ workerPhase[w] = "claimed"
    /\ \E didAccept \in {0, 1} :
        /\ providerAccepts + didAccept <= MaxAttempts
        /\ providerAccepts' = providerAccepts + didAccept
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "provider_uncertain"]
    /\ UNCHANGED <<dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence, claimExpired,
                   secretPresent, consumed, attempts, preSendCrashes, workerFence,
                   syncRetryPending, clobberViolation, staleClaimFenced>>

\* Step 3a: MarkSent (fenced by claimFence when ClaimFenceEnabled).
MarkSent(w) ==
    /\ workerPhase[w] = "provider_accepted"
    /\ LET isStale == (dispatchState # "claimed") \/ (workerFence[w] # claimFence) IN
       IF ClaimFenceEnabled /\ isStale THEN
          /\ staleClaimFenced' = TRUE
          /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
          /\ workerFence' = [workerFence EXCEPT ![w] = 0]
          /\ UNCHANGED <<dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence,
                         claimExpired, secretPresent, consumed, attempts, preSendCrashes,
                         providerAccepts, syncRetryPending, clobberViolation>>
       ELSE
          /\ clobberViolation' = (clobberViolation \/ isStale)
          /\ dispatchState' = "sent"
          /\ claimOwner' = "none"
          /\ claimExpired' = FALSE
          /\ secretPresent' = FALSE
          /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
          /\ workerFence' = [workerFence EXCEPT ![w] = 0]
          /\ UNCHANGED <<enqueuePhase, jobEnqueued, claimFence, consumed, attempts, preSendCrashes,
                         providerAccepts, syncRetryPending, staleClaimFenced>>

\* Step 3b: FinishFailure (fenced by claimFence when ClaimFenceEnabled).
FinishFailure(w) ==
    /\ workerPhase[w] = "provider_rejected"
    /\ LET isStale == (dispatchState # "claimed") \/ (workerFence[w] # claimFence)
           matchesUnfenced == (dispatchState = "claimed")
       IN
       IF ClaimFenceEnabled /\ isStale THEN
          /\ staleClaimFenced' = TRUE
          /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
          /\ workerFence' = [workerFence EXCEPT ![w] = 0]
          /\ UNCHANGED <<dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence,
                         claimExpired, secretPresent, consumed, attempts, preSendCrashes,
                         providerAccepts, syncRetryPending, clobberViolation>>
       ELSE IF ~ClaimFenceEnabled /\ ~matchesUnfenced THEN
          /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
          /\ workerFence' = [workerFence EXCEPT ![w] = 0]
          /\ UNCHANGED <<dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence,
                         claimExpired, secretPresent, consumed, attempts, preSendCrashes,
                         providerAccepts, syncRetryPending, clobberViolation, staleClaimFenced>>
       ELSE
          /\ clobberViolation' = (clobberViolation \/ isStale)
          /\ IF attempts >= MaxAttempts
             THEN /\ dispatchState' = "failed"
                  /\ secretPresent' = FALSE
             ELSE /\ dispatchState' = "pending"
                  /\ secretPresent' = secretPresent
          /\ claimOwner' = "none"
          /\ claimExpired' = FALSE
          /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
          /\ workerFence' = [workerFence EXCEPT ![w] = 0]
          /\ UNCHANGED <<enqueuePhase, jobEnqueued, claimFence, consumed, attempts, preSendCrashes,
                         providerAccepts, syncRetryPending, staleClaimFenced>>

\* Step 3c: MarkUncertain (fenced by claimFence when ClaimFenceEnabled).
MarkUncertain(w) ==
    /\ workerPhase[w] = "provider_uncertain"
    /\ LET isStale == (dispatchState # "claimed") \/ (workerFence[w] # claimFence) IN
       IF ClaimFenceEnabled /\ isStale THEN
          /\ staleClaimFenced' = TRUE
          /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
          /\ workerFence' = [workerFence EXCEPT ![w] = 0]
          /\ UNCHANGED <<dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence,
                         claimExpired, secretPresent, consumed, attempts, preSendCrashes,
                         providerAccepts, syncRetryPending, clobberViolation>>
       ELSE
          /\ clobberViolation' = (clobberViolation \/ isStale)
          /\ dispatchState' = "uncertain"
          /\ claimOwner' = "none"
          /\ claimExpired' = FALSE
          /\ secretPresent' = FALSE
          /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
          /\ workerFence' = [workerFence EXCEPT ![w] = 0]
          /\ UNCHANGED <<enqueuePhase, jobEnqueued, claimFence, consumed, attempts, preSendCrashes,
                         providerAccepts, syncRetryPending, staleClaimFenced>>

\* Code consumed or superseded by resend (wipes secret and marks terminal if not sent).
ConsumeOrSupersedeCode ==
    /\ ~consumed
    /\ consumed' = TRUE
    /\ secretPresent' = FALSE
    /\ dispatchState' = IF dispatchState \in {"pending", "claimed"} THEN "failed" ELSE dispatchState
    /\ enqueuePhase' = IF enqueuePhase = "init" THEN "done" ELSE enqueuePhase
    /\ claimOwner' = "none"
    /\ claimExpired' = FALSE
    /\ UNCHANGED <<jobEnqueued, claimFence, attempts, preSendCrashes, providerAccepts,
                   workerPhase, workerFence, syncRetryPending, clobberViolation, staleClaimFenced>>

\* CE-A3: Sync retryable-error fallback writing `dispatch_secret_enc` back (`SET_SEC_Q`).
SyncRetryableWriteBack ==
    /\ syncRetryPending
    /\ enqueuePhase \in {"done", "crashed"}
    /\ syncRetryPending' = FALSE
    /\ IF GuardSecretWriteBack THEN
          /\ IF ~consumed /\ dispatchState = "pending"
             THEN secretPresent' = TRUE
             ELSE secretPresent' = secretPresent
          /\ UNCHANGED <<dispatchState, enqueuePhase, jobEnqueued, claimOwner, claimFence,
                         claimExpired, consumed, attempts, preSendCrashes, providerAccepts,
                         workerPhase, workerFence, clobberViolation, staleClaimFenced>>
       ELSE
          \* CE-A3: unguarded `UPDATE verify_codes SET dispatch_secret_enc=$2, dispatch_state='pending'`.
          /\ secretPresent' = TRUE
          /\ dispatchState' = "pending"
          /\ claimOwner' = "none"
          /\ UNCHANGED <<enqueuePhase, jobEnqueued, claimFence, claimExpired, consumed, attempts,
                         preSendCrashes, providerAccepts, workerPhase, workerFence,
                         clobberViolation, staleClaimFenced>>

\* Cleanup marks an expired claim failed & wipes secret once MaxAttempts reached.
ExpireExhaustedClaim ==
    /\ dispatchState = "claimed"
    /\ claimExpired
    /\ attempts >= MaxAttempts
    /\ dispatchState' = "failed"
    /\ claimOwner' = "none"
    /\ claimExpired' = FALSE
    /\ secretPresent' = FALSE
    /\ UNCHANGED <<enqueuePhase, jobEnqueued, claimFence, consumed, attempts, preSendCrashes,
                   providerAccepts, workerPhase, workerFence, syncRetryPending,
                   clobberViolation, staleClaimFenced>>

TerminalDone ==
    /\ enqueuePhase \in {"done", "crashed"}
    /\ (dispatchState \in {"sent", "uncertain", "failed"} \/ enqueuePhase = "crashed")
    /\ ~syncRetryPending
    /\ \A w \in Workers : workerPhase[w] = "idle"
    /\ UNCHANGED vars

Next ==
    \/ WriteSecretAndEnqueue
    \/ WriteSecretOnly
    \/ EnqueueJobAfterSecret
    \/ CrashBetweenSecretAndEnqueue
    \/ ClaimExpires
    \/ ExpireExhaustedClaim
    \/ ConsumeOrSupersedeCode
    \/ SyncRetryableWriteBack
    \/ \E w \in Workers :
        \/ ClaimDispatch(w)
        \/ CrashAfterClaimBeforeSend(w)
        \/ ProviderAccept(w)
        \/ ProviderReject(w)
        \/ ProviderUncertainTimeout(w)
        \/ MarkSent(w)
        \/ FinishFailure(w)
        \/ MarkUncertain(w)
    \/ TerminalDone

Fairness ==
    /\ WF_vars(WriteSecretAndEnqueue)
    /\ WF_vars(WriteSecretOnly)
    /\ WF_vars(EnqueueJobAfterSecret)
    /\ WF_vars(ClaimExpires)
    /\ WF_vars(ExpireExhaustedClaim)
    /\ WF_vars(SyncRetryableWriteBack)
    /\ \A w \in Workers :
        /\ WF_vars(ClaimDispatch(w))
        /\ WF_vars(ProviderAccept(w))
        /\ WF_vars(MarkSent(w))
        /\ WF_vars(FinishFailure(w))
        /\ WF_vars(MarkUncertain(w))

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety 1 (CE-A3 / F1): Encrypted retry secret is never retained once terminal or consumed.
SecretWipedOnTerminal ==
    (dispatchState \in {"sent", "uncertain", "failed"} \/ consumed) => ~secretPresent

\* Safety 2 (CE-A2): No stalled worker clobbers a newer worker's active claim or terminal row.
NoClobberActiveOrTerminal == ~clobberViolation

\* Safety 3 (F5): `sent` is impossible unless external provider accepted at least once.
NeverMarkedSentWithoutAccept ==
    (dispatchState = "sent") => (providerAccepts >= 1)

\* Safety 4: Once terminal, no worker holds an active claim.
NoActiveClaimWhenTerminal ==
    (dispatchState \in {"sent", "uncertain", "failed"}) => (claimOwner = "none")

\* Safety 5: Attempts never exceed MaxAttempts.
AttemptsBounded == attempts <= MaxAttempts

\* Safety 6: Once `SET_SEC_Q`/`enq_k` handoff finishes or crashes, no secret sits without an enqueued job.
NoOrphanSecretWithoutJob ==
    (enqueuePhase \in {"done", "crashed"} /\ secretPresent) => jobEnqueued

\* Liveness (F5): Every code reaches a clean terminal state with secret wiped.
EventualOutcome ==
    <>(dispatchState \in {"sent", "uncertain", "failed"} /\ ~secretPresent /\ \A w \in Workers : workerPhase[w] = "idle")

\* Non-vacuity witness (refuted by TLC in tlc-non-vacuous):
NotWitnessStaleClaimFenced == ~staleClaimFenced
===============================================================================
