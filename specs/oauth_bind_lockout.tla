------------------------- MODULE oauth_bind_lockout -------------------------
(*
 * Single-use ticket consumption and attempt cap for `OAuthService::complete_pending_bind`
 * (`crates/omi-svc-media/src/oauth.rs`; node-local in-memory pending-ticket store).
 * Includes optional Tokio task cancellation while verifying (fail-closed: discards the
 * checked-out ticket cleanly without leaving dangling in-flight state).
 * Regression toggle (when FALSE): `AtomicTicketCheckout` reproduces CE-A5 (unlocked ticket
 * clone allows concurrent Argon2id checks exceeding `MaxFailures` or double-binding).
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,              \* e.g. {"w1", "w2", "w3"}
    MaxFailures,          \* e.g. 2 (scales to 5 in prod)
    AtomicTicketCheckout  \* FALSE reproduces CE-A5 lockout bypass

WorkerPhases == {"idle", "verifying", "done"}

VARIABLES
    ticketExists,     \* BOOLEAN: ticket present in pending bind store
    ticketInFlight,   \* BOOLEAN: ticket atomically checked out by a worker
    failedAttempts,   \* 0..MaxFailures
    totalVerifies,    \* 0..(MaxFailures + Cardinality(Workers))
    successCount,     \* 0..Cardinality(Workers)
    workerPhase,      \* [Workers -> WorkerPhases]
    concurrentBlocked \* BOOLEAN (non-vacuity witness: concurrent caller hit in-flight fence)

vars == <<
    ticketExists, ticketInFlight, failedAttempts, totalVerifies,
    successCount, workerPhase, concurrentBlocked
>>

TypeOK ==
    /\ ticketExists \in BOOLEAN
    /\ ticketInFlight \in BOOLEAN
    /\ failedAttempts \in 0..MaxFailures
    /\ totalVerifies \in 0..(MaxFailures + Cardinality(Workers))
    /\ successCount \in 0..Cardinality(Workers)
    /\ workerPhase \in [Workers -> WorkerPhases]
    /\ concurrentBlocked \in BOOLEAN

Init ==
    /\ ticketExists = TRUE
    /\ ticketInFlight = FALSE
    /\ failedAttempts = 0
    /\ totalVerifies = 0
    /\ successCount = 0
    /\ workerPhase = [w \in Workers |-> "idle"]
    /\ concurrentBlocked = FALSE

\* Worker starts `complete_pending_bind`: checks ticket & failure cap before Argon2id.
StartBindAttempt(w) ==
    /\ workerPhase[w] = "idle"
    /\ ticketExists
    /\ failedAttempts < MaxFailures
    /\ IF AtomicTicketCheckout THEN
          IF ticketInFlight THEN
             /\ concurrentBlocked' = TRUE
             /\ UNCHANGED <<ticketExists, ticketInFlight, failedAttempts, totalVerifies, successCount, workerPhase>>
          ELSE
             /\ ticketInFlight' = TRUE
             /\ workerPhase' = [workerPhase EXCEPT ![w] = "verifying"]
             /\ UNCHANGED <<ticketExists, failedAttempts, totalVerifies, successCount, concurrentBlocked>>
       ELSE
          \* CE-A5: clones ticket unlocked without marking in-flight.
          /\ workerPhase' = [workerPhase EXCEPT ![w] = "verifying"]
          /\ UNCHANGED <<ticketExists, ticketInFlight, failedAttempts, totalVerifies, successCount, concurrentBlocked>>

\* Argon2id password check fails -> increment failedAttempts (revoke ticket at MaxFailures).
Argon2Fail(w) ==
    /\ workerPhase[w] = "verifying"
    /\ totalVerifies < MaxFailures + Cardinality(Workers)
    /\ totalVerifies' = totalVerifies + 1
    /\ LET nextFail == IF failedAttempts < MaxFailures THEN failedAttempts + 1 ELSE MaxFailures IN
       /\ failedAttempts' = nextFail
       /\ ticketExists' = IF nextFail >= MaxFailures THEN FALSE ELSE ticketExists
    /\ ticketInFlight' = IF AtomicTicketCheckout THEN FALSE ELSE ticketInFlight
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
    /\ UNCHANGED <<successCount, concurrentBlocked>>

\* Argon2id password check succeeds -> bind identity & consume ticket.
Argon2Succeed(w) ==
    /\ workerPhase[w] = "verifying"
    /\ totalVerifies < MaxFailures + Cardinality(Workers)
    /\ totalVerifies' = totalVerifies + 1
    /\ successCount' = successCount + 1
    /\ ticketExists' = FALSE
    /\ ticketInFlight' = FALSE
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "done"]
    /\ UNCHANGED <<failedAttempts, concurrentBlocked>>

\* Optional Tokio task cancellation while verifying: fail-closed, discards checked-out ticket.
CancelInFlight(w) ==
    /\ workerPhase[w] = "verifying"
    /\ workerPhase' = [workerPhase EXCEPT ![w] = "idle"]
    /\ IF AtomicTicketCheckout THEN
          /\ ticketExists' = FALSE
          /\ ticketInFlight' = FALSE
       ELSE
          UNCHANGED <<ticketExists, ticketInFlight>>
    /\ UNCHANGED <<failedAttempts, totalVerifies, successCount, concurrentBlocked>>

TicketExpired ==
    /\ ticketExists
    /\ ~ticketInFlight
    /\ ticketExists' = FALSE
    /\ UNCHANGED <<ticketInFlight, failedAttempts, totalVerifies, successCount, workerPhase, concurrentBlocked>>

TerminalDone ==
    /\ ~ticketExists
    /\ \A w \in Workers : workerPhase[w] \in {"idle", "done"}
    /\ UNCHANGED vars

Next ==
    \/ \E w \in Workers : StartBindAttempt(w) \/ Argon2Fail(w) \/ Argon2Succeed(w) \/ CancelInFlight(w)
    \/ TicketExpired
    \/ TerminalDone

Fairness ==
    /\ \A w \in Workers : WF_vars(Argon2Fail(w) \/ Argon2Succeed(w))
    /\ WF_vars(TicketExpired)

Spec == Init /\ [][Next]_vars /\ Fairness

\* Safety 1 (CE-A5): Total password verifications never exceed MaxFailures.
AttemptsNeverExceedCap == totalVerifies <= MaxFailures

\* Safety 2 (CE-A5): Ticket is bound at most once.
SingleUseOnSuccess == successCount <= 1

\* Safety 3: Once consumed, locked out, or canceled, no worker remains in-flight under atomic checkout.
NoDanglingInFlight ==
    (~ticketExists /\ AtomicTicketCheckout) =>
        (~ticketInFlight /\ \A w \in Workers : workerPhase[w] # "verifying")

\* Liveness: Ticket eventually resolves (succeeded, locked out, canceled, or expired).
EventualTicketResolution ==
    <>(~ticketExists /\ \A w \in Workers : workerPhase[w] \in {"idle", "done"})

\* Non-vacuity witness (refuted by TLC in tlc-non-vacuous):
NotWitnessConcurrentBlocked == ~concurrentBlocked
===============================================================================
