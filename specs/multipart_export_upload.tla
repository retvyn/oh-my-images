---------------------- MODULE multipart_export_upload ----------------------
(*
 * Formal TLA+ specification of `PhotoExporter` multipart upload and failover
 * recovery (`photo_exporter.rs (ExportStage, run_export_locked, upload_multipart,
 * delete_export)`). Covers D7-09 Case A (mixed-generation ZIP parts after local
 * disk loss) and Case B (crash between `complete_multipart` and `save_cp`), plus
 * D7-08 locked concurrent `delete_export`.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Workers,                        \* e.g. {"w1", "w2"} (distinct nodes with local disk)
    MaxCrashes,                     \* e.g. 2 (exercises both Case A and Case B in one run)
    MaxZipVer,                      \* e.g. 3 (= 1 + MaxCrashes)
    MaxUploads,                     \* e.g. 3 (= 1 + MaxCrashes)
    ResetMultipartOnZipRebuild,     \* when FALSE: reproduces D7-09 Case A mixed-version ZIP
    PersistBeforeCleanupAndProbe    \* when FALSE: reproduces D7-09 Case B NoSuchUpload failure

Parts     == {1, 2}
Stages    == {"pending", "building_zip", "uploading", "completed", "deleted", "failed"}
WPhases   == {"idle", "claimed", "ready_upload", "mp_done", "saved_done", "cleaned_done"}
NoArchive == <<0, 0>>

VARIABLES
    exportStage, lockOwner, wPhase, localZip, cpZipCompleted, cpZipVer,
    cpUploadId, cpParts, nextZipVer, nextUploadId, upStatus, mpPartVer,
    remoteArchive, crashesUsed, caseAReset, caseARecovered, caseBRecovered

cpVars  == <<cpZipCompleted, cpZipVer, cpUploadId, cpParts>>
cntVars == <<nextZipVer, nextUploadId>>
witVars == <<caseAReset, caseARecovered, caseBRecovered>>
vars    == <<exportStage, lockOwner, wPhase, localZip, cpZipCompleted, cpZipVer,
             cpUploadId, cpParts, nextZipVer, nextUploadId, upStatus, mpPartVer,
             remoteArchive, crashesUsed, caseAReset, caseARecovered, caseBRecovered>>

CanProbe == PersistBeforeCleanupAndProbe /\ exportStage = "uploading" /\ remoteArchive # NoArchive

TypeOK ==
    /\ exportStage \in Stages /\ lockOwner \in {"none"} \cup Workers
    /\ wPhase \in [Workers -> WPhases] /\ localZip \in [Workers -> 0..MaxZipVer]
    /\ cpZipCompleted \in BOOLEAN /\ cpZipVer \in 0..MaxZipVer
    /\ cpUploadId \in 0..MaxUploads /\ cpParts \subseteq Parts
    /\ nextZipVer \in 1..(MaxZipVer + 1) /\ nextUploadId \in 1..(MaxUploads + 1)
    /\ upStatus \in [1..MaxUploads -> {"unused", "open", "closed"}]
    /\ mpPartVer \in (0..MaxZipVer) \X (0..MaxZipVer)
    /\ remoteArchive \in (0..MaxZipVer) \X (0..MaxZipVer)
    /\ crashesUsed \in 0..MaxCrashes
    /\ caseAReset \in BOOLEAN /\ caseARecovered \in BOOLEAN /\ caseBRecovered \in BOOLEAN

Init ==
    /\ exportStage = "pending" /\ lockOwner = "none"
    /\ wPhase = [w \in Workers |-> "idle"] /\ localZip = [w \in Workers |-> 0]
    /\ cpZipCompleted = FALSE /\ cpZipVer = 0 /\ cpUploadId = 0 /\ cpParts = {}
    /\ nextZipVer = 1 /\ nextUploadId = 1
    /\ upStatus = [u \in 1..MaxUploads |-> "unused"]
    /\ mpPartVer = NoArchive /\ remoteArchive = NoArchive /\ crashesUsed = 0
    /\ caseAReset = FALSE /\ caseARecovered = FALSE /\ caseBRecovered = FALSE

ClaimExport(w) ==
    /\ lockOwner = "none" /\ wPhase[w] = "idle"
    /\ exportStage \in {"pending", "building_zip", "uploading"}
    /\ lockOwner' = w /\ wPhase' = [wPhase EXCEPT ![w] = "claimed"]
    /\ UNCHANGED <<exportStage, localZip, cpVars, cntVars, upStatus, mpPartVer,
                   remoteArchive, crashesUsed, witVars>>

\* Retry probe: when remote archive already exists, finalize checkpoint without re-completing.
ProbeRemoteArchive(w) ==
    /\ lockOwner = w /\ wPhase[w] = "claimed" /\ CanProbe
    /\ exportStage' = "completed" /\ lockOwner' = "none"
    /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
    /\ caseBRecovered' = TRUE /\ caseARecovered' = (caseARecovered \/ caseAReset)
    /\ UNCHANGED <<localZip, cpVars, cntVars, upStatus, mpPartVer, remoteArchive, crashesUsed, caseAReset>>

BuildZip(w) ==
    /\ lockOwner = w /\ wPhase[w] = "claimed" /\ ~CanProbe
    /\ (exportStage \in {"pending", "building_zip"} \/ ~cpZipCompleted)
    /\ nextZipVer <= MaxZipVer
    /\ localZip' = [localZip EXCEPT ![w] = nextZipVer]
    /\ cpZipCompleted' = TRUE /\ cpZipVer' = nextZipVer
    /\ exportStage' = "uploading" /\ nextZipVer' = nextZipVer + 1
    /\ wPhase' = [wPhase EXCEPT ![w] = "ready_upload"]
    /\ UNCHANGED <<lockOwner, cpUploadId, cpParts, nextUploadId, upStatus, mpPartVer,
                   remoteArchive, crashesUsed, witVars>>

\* Missing or stale-generation local ZIP on failover: abort/clear multipart state when fixed.
ResetOnMissingZip(w) ==
    /\ lockOwner = w /\ wPhase[w] = "claimed" /\ ~CanProbe
    /\ exportStage = "uploading" /\ cpZipCompleted /\ ~(cpUploadId # 0 /\ cpParts = Parts)
    /\ (localZip[w] = 0 \/ (ResetMultipartOnZipRebuild /\ localZip[w] # cpZipVer))
    /\ cpZipCompleted' = FALSE /\ exportStage' = "building_zip"
    /\ IF ResetMultipartOnZipRebuild THEN
          /\ upStatus' = IF cpUploadId # 0 THEN [upStatus EXCEPT ![cpUploadId] = "closed"] ELSE upStatus
          /\ caseAReset' = (caseAReset \/ cpParts # {})
          /\ cpUploadId' = 0 /\ cpParts' = {} /\ mpPartVer' = NoArchive
       ELSE UNCHANGED <<upStatus, caseAReset, cpUploadId, cpParts, mpPartVer>>
    /\ UNCHANGED <<lockOwner, wPhase, localZip, cpZipVer, cntVars, remoteArchive,
                   crashesUsed, caseARecovered, caseBRecovered>>

ResumeUpload(w) ==
    /\ lockOwner = w /\ wPhase[w] = "claimed" /\ ~CanProbe
    /\ exportStage = "uploading" /\ cpZipCompleted
    /\ (cpUploadId # 0 /\ cpParts = Parts)
       \/ (localZip[w] # 0 /\ (~ResetMultipartOnZipRebuild \/ localZip[w] = cpZipVer))
    /\ wPhase' = [wPhase EXCEPT ![w] = "ready_upload"]
    /\ UNCHANGED <<exportStage, lockOwner, localZip, cpVars, cntVars, upStatus, mpPartVer,
                   remoteArchive, crashesUsed, witVars>>

InitiateMultipart(w) ==
    /\ lockOwner = w /\ wPhase[w] = "ready_upload" /\ cpUploadId = 0 /\ nextUploadId <= MaxUploads
    /\ cpUploadId' = nextUploadId /\ cpParts' = {} /\ mpPartVer' = NoArchive
    /\ upStatus' = [upStatus EXCEPT ![nextUploadId] = "open"]
    /\ nextUploadId' = nextUploadId + 1
    /\ UNCHANGED <<exportStage, lockOwner, wPhase, localZip, cpZipCompleted, cpZipVer,
                   nextZipVer, remoteArchive, crashesUsed, witVars>>

UploadPart(w) ==
    /\ lockOwner = w /\ wPhase[w] = "ready_upload" /\ cpUploadId # 0 /\ cpParts # Parts /\ localZip[w] # 0
    /\ LET p == IF cpParts = {} THEN 1 ELSE 2 IN
       /\ mpPartVer' = [mpPartVer EXCEPT ![p] = localZip[w]]
       /\ cpParts' = cpParts \cup {p}
    /\ UNCHANGED <<exportStage, lockOwner, wPhase, localZip, cpZipCompleted, cpZipVer,
                   cpUploadId, cntVars, upStatus, remoteArchive, crashesUsed, witVars>>

CompleteMultipart(w) ==
    /\ lockOwner = w /\ wPhase[w] = "ready_upload" /\ cpUploadId # 0 /\ cpParts = Parts
    /\ IF upStatus[cpUploadId] = "open" THEN
          /\ upStatus' = [upStatus EXCEPT ![cpUploadId] = "closed"]
          /\ remoteArchive' = mpPartVer /\ wPhase' = [wPhase EXCEPT ![w] = "mp_done"]
          /\ UNCHANGED <<exportStage, lockOwner>>
       ELSE \* Remote upload already closed: 404 NoSuchUpload.
          /\ exportStage' = "failed" /\ lockOwner' = "none" /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
          /\ UNCHANGED <<upStatus, remoteArchive>>
    /\ UNCHANGED <<localZip, cpVars, cntVars, mpPartVer, crashesUsed, witVars>>

SaveCompleted(w) ==
    /\ lockOwner = w
    /\ wPhase[w] = (IF PersistBeforeCleanupAndProbe THEN "mp_done" ELSE "cleaned_done")
    /\ exportStage' = "completed" /\ caseARecovered' = (caseARecovered \/ caseAReset)
    /\ IF PersistBeforeCleanupAndProbe THEN
          /\ wPhase' = [wPhase EXCEPT ![w] = "saved_done"] /\ UNCHANGED lockOwner
       ELSE
          /\ wPhase' = [wPhase EXCEPT ![w] = "idle"] /\ lockOwner' = "none"
    /\ UNCHANGED <<localZip, cpVars, cntVars, upStatus, mpPartVer, remoteArchive,
                   crashesUsed, caseAReset, caseBRecovered>>

CleanupLocalZip(w) ==
    /\ lockOwner = w
    /\ wPhase[w] = (IF PersistBeforeCleanupAndProbe THEN "saved_done" ELSE "mp_done")
    /\ localZip' = [localZip EXCEPT ![w] = 0]
    /\ IF PersistBeforeCleanupAndProbe THEN
          /\ wPhase' = [wPhase EXCEPT ![w] = "idle"] /\ lockOwner' = "none"
       ELSE
          /\ wPhase' = [wPhase EXCEPT ![w] = "cleaned_done"] /\ UNCHANGED lockOwner
    /\ UNCHANGED <<exportStage, cpVars, cntVars, upStatus, mpPartVer, remoteArchive, crashesUsed, witVars>>

\* Crash releases the export lock; per-worker `localZip[w]` stays only on node `w`.
Crash(w) ==
    /\ lockOwner = w /\ wPhase[w] \in {"ready_upload", "mp_done", "cleaned_done"}
    /\ crashesUsed < MaxCrashes /\ crashesUsed' = crashesUsed + 1
    /\ lockOwner' = "none" /\ wPhase' = [wPhase EXCEPT ![w] = "idle"]
    /\ UNCHANGED <<exportStage, localZip, cpVars, cntVars, upStatus, mpPartVer, remoteArchive, witVars>>

\* `delete_export` acquires the export lock, aborts any open upload, and removes archive.
DeleteExport ==
    /\ lockOwner = "none" /\ exportStage \in {"pending", "building_zip", "uploading", "completed"}
    /\ exportStage' = "deleted" /\ remoteArchive' = NoArchive
    /\ upStatus' = IF cpUploadId # 0 /\ upStatus[cpUploadId] = "open"
                   THEN [upStatus EXCEPT ![cpUploadId] = "closed"] ELSE upStatus
    /\ cpZipCompleted' = FALSE /\ cpZipVer' = 0 /\ cpUploadId' = 0 /\ cpParts' = {} /\ mpPartVer' = NoArchive
    /\ UNCHANGED <<lockOwner, wPhase, localZip, cntVars, crashesUsed, witVars>>

Done ==
    /\ exportStage \in {"completed", "deleted", "failed"}
    /\ lockOwner = "none" /\ \A w \in Workers : wPhase[w] = "idle"
    /\ UNCHANGED vars

Next ==
    \/ \E w \in Workers :
        \/ ClaimExport(w) \/ ProbeRemoteArchive(w) \/ BuildZip(w) \/ ResetOnMissingZip(w)
        \/ ResumeUpload(w) \/ InitiateMultipart(w) \/ UploadPart(w) \/ CompleteMultipart(w)
        \/ SaveCompleted(w) \/ CleanupLocalZip(w) \/ Crash(w)
    \/ DeleteExport \/ Done

Fairness ==
    \A w \in Workers :
        /\ WF_vars(ClaimExport(w)) /\ WF_vars(ProbeRemoteArchive(w)) /\ WF_vars(BuildZip(w))
        /\ WF_vars(ResetOnMissingZip(w)) /\ WF_vars(ResumeUpload(w)) /\ WF_vars(InitiateMultipart(w))
        /\ WF_vars(UploadPart(w)) /\ WF_vars(CompleteMultipart(w))
        /\ WF_vars(SaveCompleted(w)) /\ WF_vars(CleanupLocalZip(w))

Spec == Init /\ [][Next]_vars /\ Fairness

NoMixedVersionArchive == remoteArchive # NoArchive => remoteArchive[1] = remoteArchive[2]

CompletedHasRemoteArchive == exportStage = "completed" => remoteArchive # NoArchive

EventualExportTerminal == <>(exportStage \in {"completed", "deleted"})

NotWitnessFailoverRecovered == ~(caseARecovered /\ caseBRecovered)
===============================================================================
