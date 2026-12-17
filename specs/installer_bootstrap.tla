------------------------ MODULE installer_bootstrap ------------------------
(*
 * Formal TLA+ specification of multi-pod installer bootstrap (`installer.rs
 * (InstallerService::execute)`, `db.rs (seed_initial_data)`,
 * `migrations/0015_integrity_and_idempotency.sql (omi_meta.install_state)`).
 * Covers ADM-15 concurrent and sequential fresh-pod installs without shared
 * `data_dir` via advisory lock `omi_installer_bootstrap` and `DO NOTHING` seeds.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Pods,                       \* e.g. {"p1", "p2"} (each has distinct OMI_APP_KEY & password)
    MaxCrashes,                 \* e.g. 1 (bounded crash budget; .env key persists per H02)
    DbAdvisoryLockAndSentinel,  \* when FALSE: reproduces concurrent user_groups duplicate
    SeedOnConflictDoNothing     \* when FALSE: reproduces key/admin overwrite on resume

OptPod  == {"none"} \cup Pods
PPhases == {"idle", "locked", "seeding", "seeded", "verified", "installed", "rejected", "crashed"}

VARIABLES
    advLock,              \* OptPod PG session advisory lock `omi_installer_bootstrap`
    installSentinel,      \* OptPod singleton `omi_meta.install_state` (id = 1) key owner
    storageKey,           \* OptPod key encrypting `storages.options_encrypted`
    firstStorageKey,      \* OptPod first committed key (detects silent overwrite)
    adminPwd,             \* OptPod password/role owner of seeded `users` admin row
    firstAdminPwd,        \* OptPod first committed admin row (detects silent overwrite)
    adminGroupCount,      \* 0..Cardinality(Pods) count of seeded admin `user_groups` rows
    pPhase,               \* [Pods -> PPhases]
    pSawGroup,            \* [Pods -> BOOLEAN] READ COMMITTED `NOT EXISTS` snapshot
    winners,              \* SUBSET Pods pods that wrote local `install.lock` and succeeded
    crashesUsed,          \* 0..MaxCrashes
    secondPodRejected,    \* BOOLEAN witness: second pod rejected by `install_state` sentinel
    crashResumeRecovered  \* BOOLEAN witness: install completed cleanly after a pod crash

vars == <<
    advLock, installSentinel, storageKey, firstStorageKey, adminPwd, firstAdminPwd,
    adminGroupCount, pPhase, pSawGroup, winners, crashesUsed,
    secondPodRejected, crashResumeRecovered
>>

TypeOK ==
    /\ advLock \in OptPod
    /\ installSentinel \in OptPod
    /\ storageKey \in OptPod
    /\ firstStorageKey \in OptPod
    /\ adminPwd \in OptPod
    /\ firstAdminPwd \in OptPod
    /\ adminGroupCount \in 0..Cardinality(Pods)
    /\ pPhase \in [Pods -> PPhases]
    /\ pSawGroup \in [Pods -> BOOLEAN]
    /\ winners \subseteq Pods
    /\ crashesUsed \in 0..MaxCrashes
    /\ secondPodRejected \in BOOLEAN
    /\ crashResumeRecovered \in BOOLEAN

Init ==
    /\ advLock = "none"
    /\ installSentinel = "none"
    /\ storageKey = "none"
    /\ firstStorageKey = "none"
    /\ adminPwd = "none"
    /\ firstAdminPwd = "none"
    /\ adminGroupCount = 0
    /\ pPhase = [p \in Pods |-> "idle"]
    /\ pSawGroup = [p \in Pods |-> FALSE]
    /\ winners = {}
    /\ crashesUsed = 0
    /\ secondPodRejected = FALSE
    /\ crashResumeRecovered = FALSE

\* Acquire `omi_installer_bootstrap` advisory lock and check `omi_meta.install_state`.
AcquireAndCheck(p) ==
    /\ pPhase[p] = "idle"
    /\ IF DbAdvisoryLockAndSentinel THEN
          /\ advLock = "none"
          /\ IF installSentinel # "none" THEN
                /\ pPhase' = [pPhase EXCEPT ![p] = "rejected"]
                /\ secondPodRejected' = TRUE
                /\ UNCHANGED advLock
             ELSE
                /\ advLock' = p
                /\ pPhase' = [pPhase EXCEPT ![p] = "locked"]
                /\ UNCHANGED secondPodRejected
       ELSE
          /\ pPhase' = [pPhase EXCEPT ![p] = "locked"]
          /\ UNCHANGED <<advLock, secondPodRejected>>
    /\ UNCHANGED <<installSentinel, storageKey, firstStorageKey, adminPwd, firstAdminPwd,
                   adminGroupCount, pSawGroup, winners, crashesUsed, crashResumeRecovered>>

\* Begin `seed_initial_data` transaction; snapshot `user_groups` `WHERE NOT EXISTS`.
BeginSeedTx(p) ==
    /\ pPhase[p] = "locked"
    /\ pPhase' = [pPhase EXCEPT ![p] = "seeding"]
    /\ pSawGroup' = [pSawGroup EXCEPT ![p] = (adminGroupCount > 0)]
    /\ UNCHANGED <<advLock, installSentinel, storageKey, firstStorageKey, adminPwd,
                   firstAdminPwd, adminGroupCount, winners, crashesUsed,
                   secondPodRejected, crashResumeRecovered>>

\* Commit `seed_initial_data` (storages, themes, settings, users, user_groups).
\* When `DbAdvisoryLockAndSentinel` is FALSE, concurrent pods share the `NOT EXISTS`
\* snapshot on `user_groups` under READ COMMITTED and can insert duplicate rows.
CommitSeedTx(p) ==
    /\ pPhase[p] = "seeding"
    /\ storageKey' = IF storageKey = "none" THEN p
                     ELSE IF SeedOnConflictDoNothing THEN storageKey ELSE p
    /\ firstStorageKey' = IF firstStorageKey = "none" THEN p ELSE firstStorageKey
    /\ adminPwd' = IF adminPwd = "none" THEN p
                   ELSE IF SeedOnConflictDoNothing THEN adminPwd ELSE p
    /\ firstAdminPwd' = IF firstAdminPwd = "none" THEN p ELSE firstAdminPwd
    /\ adminGroupCount' = IF ~pSawGroup[p] /\ adminGroupCount < Cardinality(Pods)
                          THEN adminGroupCount + 1
                          ELSE adminGroupCount
    /\ pPhase' = [pPhase EXCEPT ![p] = "seeded"]
    /\ UNCHANGED <<advLock, installSentinel, pSawGroup, winners, crashesUsed,
                   secondPodRejected, crashResumeRecovered>>

\* H02 post-seed check: verify `storages.options_encrypted` decrypts with pod's key.
VerifyDecrypt(p) ==
    /\ pPhase[p] = "seeded"
    /\ IF storageKey = p THEN
          /\ pPhase' = [pPhase EXCEPT ![p] = "verified"]
          /\ UNCHANGED advLock
       ELSE
          /\ pPhase' = [pPhase EXCEPT ![p] = "rejected"]
          /\ advLock' = IF advLock = p THEN "none" ELSE advLock
    /\ UNCHANGED <<installSentinel, storageKey, firstStorageKey, adminPwd, firstAdminPwd,
                   adminGroupCount, pSawGroup, winners, crashesUsed,
                   secondPodRejected, crashResumeRecovered>>

\* Insert `omi_meta.install_state` singleton (when enabled), write local lock, release lock.
CommitInstall(p) ==
    /\ pPhase[p] = "verified"
    /\ installSentinel' = IF DbAdvisoryLockAndSentinel /\ installSentinel = "none"
                          THEN p ELSE installSentinel
    /\ advLock' = IF advLock = p THEN "none" ELSE advLock
    /\ winners' = winners \cup {p}
    /\ pPhase' = [pPhase EXCEPT ![p] = "installed"]
    /\ crashResumeRecovered' = (crashResumeRecovered \/ crashesUsed > 0)
    /\ UNCHANGED <<storageKey, firstStorageKey, adminPwd, firstAdminPwd,
                   adminGroupCount, pSawGroup, crashesUsed, secondPodRejected>>

\* Pod crashes before completing install; PG session drop releases advisory lock,
\* and an uncommitted `seeding` tx rolls back while a `seeded` tx remains committed.
Crash(p) ==
    /\ pPhase[p] \in {"locked", "seeding", "seeded", "verified"}
    /\ crashesUsed < MaxCrashes
    /\ crashesUsed' = crashesUsed + 1
    /\ pPhase' = [pPhase EXCEPT ![p] = "crashed"]
    /\ pSawGroup' = [pSawGroup EXCEPT ![p] = FALSE]
    /\ advLock' = IF advLock = p THEN "none" ELSE advLock
    /\ UNCHANGED <<installSentinel, storageKey, firstStorageKey, adminPwd, firstAdminPwd,
                   adminGroupCount, winners, secondPodRejected, crashResumeRecovered>>

\* Crashed pod restarts with its persisted `.env` `OMI_APP_KEY` (per H02).
Restart(p) ==
    /\ pPhase[p] = "crashed"
    /\ pPhase' = [pPhase EXCEPT ![p] = "idle"]
    /\ UNCHANGED <<advLock, installSentinel, storageKey, firstStorageKey, adminPwd,
                   firstAdminPwd, adminGroupCount, pSawGroup, winners, crashesUsed,
                   secondPodRejected, crashResumeRecovered>>

Done ==
    /\ \A p \in Pods : pPhase[p] \in {"installed", "rejected"}
    /\ advLock = "none"
    /\ UNCHANGED vars

Next ==
    \/ \E p \in Pods :
        \/ AcquireAndCheck(p) \/ BeginSeedTx(p) \/ CommitSeedTx(p)
        \/ VerifyDecrypt(p) \/ CommitInstall(p) \/ Crash(p) \/ Restart(p)
    \/ Done

Fairness ==
    \A p \in Pods :
        /\ WF_vars(AcquireAndCheck(p))
        /\ WF_vars(BeginSeedTx(p))
        /\ WF_vars(CommitSeedTx(p))
        /\ WF_vars(VerifyDecrypt(p))
        /\ WF_vars(CommitInstall(p))
        /\ WF_vars(Restart(p))

Spec == Init /\ [][Next]_vars /\ Fairness

AtMostOneInstallWinner ==
    Cardinality(winners) <= 1

NoKeyOrAdminOverwrite ==
    /\ (firstStorageKey # "none" => storageKey = firstStorageKey)
    /\ (firstAdminPwd # "none" => adminPwd = firstAdminPwd)

KeyMatchesEncryptedStorage ==
    /\ \A p \in winners : storageKey = p
    /\ (installSentinel # "none" => storageKey = installSentinel)

NoDuplicateAdminGroup ==
    adminGroupCount <= 1

EventualInstalled ==
    <>(winners # {} /\ storageKey # "none" /\ adminPwd # "none"
       /\ (DbAdvisoryLockAndSentinel => installSentinel # "none"))

NotWitnessSecondPodRejected == ~(secondPodRejected /\ crashResumeRecovered)
===============================================================================
