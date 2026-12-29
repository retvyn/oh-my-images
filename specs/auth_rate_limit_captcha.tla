------------------------ MODULE auth_rate_limit_captcha ------------------------
(*
 * Captcha single-use, login brute-force lockout, and bounded rate-limiter memory.
 * Maps to: omi-svc-media/src/auth.rs (AuthService::verify_captcha),
 *          omi-svc-admin/src/security.rs (SecurityService::{check_lockout,record_auth_failure}),
 *          omi-server/src/handler/{mod,auth}.rs, omi-core/src/net_util.rs (ShardedTokenBucket).
 *
 * Regression toggles (FALSE reproduces historical bug):
 *   - AtomicCaptchaConsume: check-then-remove captcha replay.
 *   - LockoutEnforcedOnLogin: CE-A8 unwired lockout across rotating IPs.
 *   - ReserveLockoutSlot: F-05 concurrent login TOCTOU before Argon2id records failure.
 *   - HardCapBuckets: CE-A8 unbounded rate-limiter map growth under distinct-key flood.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,
    MaxFailures,
    MaxBuckets,
    AtomicCaptchaConsume,
    LockoutEnforcedOnLogin,
    ReserveLockoutSlot,
    HardCapBuckets

VARIABLES
    captchaPresent,
    captchaConsumed,
    wCaptchaChecked,
    failCount,
    accountLocked,
    lockoutInFlight,
    totalPwChecks,
    bucketCount,
    lockoutBlockedWit

vars == <<
    captchaPresent, captchaConsumed, wCaptchaChecked,
    failCount, accountLocked, lockoutInFlight, totalPwChecks,
    bucketCount, lockoutBlockedWit
>>

InFlightCount == Cardinality({u \in Workers : lockoutInFlight[u]})

TypeOK ==
    /\ captchaPresent \in BOOLEAN
    /\ captchaConsumed \in 0..2
    /\ wCaptchaChecked \in [Workers -> BOOLEAN]
    /\ failCount \in 0..(MaxFailures + 2)
    /\ accountLocked \in BOOLEAN
    /\ lockoutInFlight \in [Workers -> BOOLEAN]
    /\ totalPwChecks \in 0..(MaxFailures + 2)
    /\ bucketCount \in 0..(MaxBuckets + 2)
    /\ lockoutBlockedWit \in BOOLEAN

Init ==
    /\ captchaPresent = TRUE
    /\ captchaConsumed = 0
    /\ wCaptchaChecked = [w \in Workers |-> FALSE]
    /\ failCount = 0
    /\ accountLocked = FALSE
    /\ lockoutInFlight = [w \in Workers |-> FALSE]
    /\ totalPwChecks = 0
    /\ bucketCount = 0
    /\ lockoutBlockedWit = FALSE

ConsumeCaptchaAtomic(w) ==
    /\ AtomicCaptchaConsume
    /\ captchaPresent
    /\ captchaConsumed < 2
    /\ captchaPresent' = FALSE
    /\ captchaConsumed' = captchaConsumed + 1
    /\ UNCHANGED <<wCaptchaChecked, failCount, accountLocked, lockoutInFlight,
                   totalPwChecks, bucketCount, lockoutBlockedWit>>

BuggyCaptchaCheck(w) ==
    /\ ~AtomicCaptchaConsume
    /\ captchaPresent
    /\ ~wCaptchaChecked[w]
    /\ wCaptchaChecked' = [wCaptchaChecked EXCEPT ![w] = TRUE]
    /\ UNCHANGED <<captchaPresent, captchaConsumed, failCount, accountLocked, lockoutInFlight,
                   totalPwChecks, bucketCount, lockoutBlockedWit>>

BuggyCaptchaRemove(w) ==
    /\ ~AtomicCaptchaConsume
    /\ wCaptchaChecked[w]
    /\ captchaConsumed < 2
    /\ captchaPresent' = FALSE
    /\ captchaConsumed' = captchaConsumed + 1
    /\ wCaptchaChecked' = [wCaptchaChecked EXCEPT ![w] = FALSE]
    /\ UNCHANGED <<failCount, accountLocked, lockoutInFlight, totalPwChecks,
                   bucketCount, lockoutBlockedWit>>

StartLoginGuess(w) ==
    /\ ~lockoutInFlight[w]
    /\ totalPwChecks < MaxFailures + 2
    /\ IF LockoutEnforcedOnLogin THEN
          LET blocked == IF ReserveLockoutSlot
                         THEN accountLocked \/ (failCount + InFlightCount >= MaxFailures)
                         ELSE accountLocked \/ (failCount >= MaxFailures)
          IN
          IF blocked THEN
             /\ ~lockoutBlockedWit
             /\ lockoutBlockedWit' = TRUE
             /\ UNCHANGED <<lockoutInFlight, totalPwChecks>>
          ELSE
             /\ lockoutInFlight' = [lockoutInFlight EXCEPT ![w] = TRUE]
             /\ totalPwChecks' = totalPwChecks + 1
             /\ UNCHANGED lockoutBlockedWit
       ELSE
          /\ lockoutInFlight' = [lockoutInFlight EXCEPT ![w] = TRUE]
          /\ totalPwChecks' = totalPwChecks + 1
          /\ UNCHANGED lockoutBlockedWit
    /\ UNCHANGED <<captchaPresent, captchaConsumed, wCaptchaChecked, failCount, accountLocked, bucketCount>>

FinishFailedLogin(w) ==
    /\ lockoutInFlight[w]
    /\ lockoutInFlight' = [lockoutInFlight EXCEPT ![w] = FALSE]
    /\ IF LockoutEnforcedOnLogin THEN
          /\ failCount' = IF failCount < MaxFailures + 2 THEN failCount + 1 ELSE failCount
          /\ accountLocked' = (accountLocked \/ (failCount + 1 >= MaxFailures))
       ELSE
          /\ UNCHANGED <<failCount, accountLocked>>
    /\ UNCHANGED <<captchaPresent, captchaConsumed, wCaptchaChecked, totalPwChecks,
                   bucketCount, lockoutBlockedWit>>

InsertFreshRateKey ==
    /\ bucketCount < MaxBuckets + 2
    /\ IF HardCapBuckets THEN
          bucketCount' = IF bucketCount < MaxBuckets THEN bucketCount + 1 ELSE MaxBuckets
       ELSE
          bucketCount' = bucketCount + 1
    /\ UNCHANGED <<captchaPresent, captchaConsumed, wCaptchaChecked, failCount, accountLocked,
                   lockoutInFlight, totalPwChecks, lockoutBlockedWit>>

TerminalDone ==
    /\ ~captchaPresent
    /\ \A w \in Workers : ~wCaptchaChecked[w] /\ ~lockoutInFlight[w]
    /\ (LockoutEnforcedOnLogin => (accountLocked /\ lockoutBlockedWit))
    /\ bucketCount >= MaxBuckets
    /\ UNCHANGED vars

Next ==
    \/ \E w \in Workers : ConsumeCaptchaAtomic(w) \/ BuggyCaptchaCheck(w) \/ BuggyCaptchaRemove(w)
    \/ \E w \in Workers : StartLoginGuess(w) \/ FinishFailedLogin(w)
    \/ InsertFreshRateKey
    \/ TerminalDone

Fairness ==
    \A w \in Workers : WF_vars(FinishFailedLogin(w)) /\ WF_vars(BuggyCaptchaRemove(w))

Spec == Init /\ [][Next]_vars /\ Fairness

CaptchaSingleUse == captchaConsumed <= 1

LoginGuessesBounded == totalPwChecks <= MaxFailures

MemoryBounded == bucketCount <= MaxBuckets

EventualInFlightDrains ==
    \A w \in Workers :
        (lockoutInFlight[w] ~> ~lockoutInFlight[w]) /\ (wCaptchaChecked[w] ~> ~wCaptchaChecked[w])

NotWitnessLockoutEnforced == ~(lockoutBlockedWit /\ captchaConsumed = 1)
===============================================================================
