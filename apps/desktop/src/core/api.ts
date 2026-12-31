/**
 * Typed, deliberately thin wrappers over the whitelisted Core methods.
 * Params are forwarded exactly as given: validation, permissions and conflict
 * handling belong to Core, and the returned errors are shown as-is.
 *
 * Every wrapper accepts an optional trailing `libraryId`; omitting it targets
 * the active library context maintained by the transport.
 */

import type { CoreMethod } from "./methods.ts";
import {
  coreRequest,
  type ConnectResult,
  type CoreStartResult,
  type CoreStopResult,
  coreConnect,
  coreDisconnect,
  coreList,
  coreRestart,
  coreRestartByLibrary,
  coreStart,
  coreStartByLibrary,
  coreStatus,
  coreStop,
} from "./transport.ts";
import type {
  AdminServerInfo,
  AnalysisBatchParams,
  AnalysisBatchPreviewResult,
  AnalysisBatchSubmitResult,
  AnalysisCoverageResult,
  AnalysisPolicy,
  AnalysisSettings,
  AnalysisUsageResult,
  ApprovalDecideParams,
  ApprovalExecuteParams,
  ApprovalExecuteResult,
  ApprovalListParams,
  ApprovalListResult,
  ApprovalPolicy,
  ApprovalPolicySetParams,
  ApprovalRevokeParams,
  ApprovalView,
  AssetsGetResult,
  AuditReadResult,
  BackupCreateParams,
  BackupInfo,
  BackupRestoreParams,
  BackupVerifyParams,
  BackupVerifyResult,
  CollectionsListResult,
  CollectionsUpdateResult,
  ConflictDecisionListParams,
  ConflictDecisionListResult,
  ControlledTerm,
  CoreListResult,
  CoreStatus,
  DeliveriesGetParams,
  DeliveriesListParams,
  DeliveriesListResult,
  DeliveryView,
  DetectFrameStructureParams,
  DetectFrameStructureResult,
  DiagnoseJobsParams,
  EventsReadResult,
  EventsWatchResult,
  ExportParams,
  ExportSubmitResult,
  FacetsListResult,
  FieldPolicy,
  GcResult,
  ImportCommitParams,
  ImportCommitResult,
  ImportPlanParams,
  ImportPlanResult,
  ImportRootInfo,
  IssueSessionResult,
  JobDiagnoseResult,
  JobView,
  JobsListResult,
  FrameStructureMergeParams,
  FrameStructureMergeResult,
  LifecycleBatchParams,
  LifecycleBatchResult,
  MetadataMergeParams,
  MetadataMergeResult,
  MoveAssetsParams,
  MoveAssetsResult,
  Params,
  PreviewManifest,
  PreviewReadResult,
  ProviderInfo,
  PurgeBatchResult,
  RebuildIndexParams,
  RebuildIndexResult,
  ReplaceContentParams,
  ReplaceContentResult,
  RestoreResult,
  RestoreVersionParams,
  RestoreVersionResult,
  RetentionPolicy,
  RetentionPurgeParams,
  RevertMetadataParams,
  ReviewMetadataParams,
  ReviewMetadataResult,
  SaveAsParams,
  SaveAsSubmitResult,
  SearchResult,
  SearchServiceSetResult,
  SearchServiceStatus,
  SearchServiceSyncResult,
  ServerInfo,
  SessionListResult,
  SessionResult,
  SessionWhoAmIResult,
  SetFrameStructureParams,
  SetFrameStructureResult,
  TagPromotion,
  TagPromotionPolicy,
  TrashListParams,
  TrashListResult,
  UpdateMetadataParams,
  UpdateMetadataResult,
} from "./types/index.ts";

function call<T>(
  method: CoreMethod,
  params: Params = {},
  idempotencyKey?: string,
  libraryId?: string,
): Promise<T> {
  return coreRequest<T>({ method, params, idempotencyKey, libraryId });
}

export const api = {
  connect: (runtimeDir?: string): Promise<ConnectResult> => coreConnect(runtimeDir),
  disconnect: (): Promise<void> => coreDisconnect(),
  startCore: (libraryDir: string, runtimeDir?: string): Promise<CoreStartResult> =>
    coreStart(libraryDir, runtimeDir),
  startCoreByLibrary: (libraryId: string): Promise<CoreStartResult> => coreStartByLibrary(libraryId),
  stopCore: (libraryId?: string, runtimeDir?: string): Promise<CoreStopResult> =>
    coreStop(libraryId, runtimeDir),
  restartCore: (
    libraryDir?: string,
    runtimeDir?: string,
    libraryId?: string,
  ): Promise<CoreStartResult> => coreRestart(libraryDir, runtimeDir, libraryId),
  restartCoreByLibrary: (libraryId: string): Promise<CoreStartResult> => coreRestartByLibrary(libraryId),
  coreList: (): Promise<CoreListResult> => coreList(),
  coreStatus: (libraryId?: string, runtimeDir?: string): Promise<CoreStatus> =>
    coreStatus(libraryId, runtimeDir),

  serverInfo: (libraryId?: string): Promise<ServerInfo> => call("server.info", {}, undefined, libraryId),
  sessionInfo: (libraryId?: string): Promise<SessionWhoAmIResult> =>
    call("session.info", {}, undefined, libraryId),
  sessionCapabilities: (libraryId?: string): Promise<Params> =>
    call("session.capabilities", {}, undefined, libraryId),
  eventsRead: (params: Params, libraryId?: string): Promise<EventsReadResult> =>
    call("events.read", params, undefined, libraryId),
  eventsWatch: (params: Params, libraryId?: string): Promise<EventsWatchResult> =>
    call("events.watch", params, undefined, libraryId),

  assetsGet: (params: Params, libraryId?: string): Promise<AssetsGetResult> =>
    call("assets.get", params, undefined, libraryId),
  assetsSearch: (params: Params, libraryId?: string): Promise<SearchResult> =>
    call("assets.search", params, undefined, libraryId),
  assetsFindSimilar: (params: Params, libraryId?: string): Promise<Params> =>
    call("assets.find_similar", params, undefined, libraryId),
  assetsRightsGet: (params: Params, libraryId?: string): Promise<Params> =>
    call("assets.rights.get", params, undefined, libraryId),
  facetsList: (params: Params = {}, libraryId?: string): Promise<FacetsListResult> =>
    call("facets.list", params, undefined, libraryId),
  updateMetadata: (
    params: UpdateMetadataParams,
    key?: string,
    libraryId?: string,
  ): Promise<UpdateMetadataResult> => call("assets.update_metadata", params, key, libraryId),
  revertMetadata: (
    params: RevertMetadataParams,
    key?: string,
    libraryId?: string,
  ): Promise<UpdateMetadataResult> => call("assets.revert_metadata", params, key, libraryId),
  reviewMetadata: (
    params: ReviewMetadataParams,
    key?: string,
    libraryId?: string,
  ): Promise<ReviewMetadataResult> => call("assets.review_metadata", params, key, libraryId),
  mergeMetadata: (
    params: MetadataMergeParams,
    key?: string,
    libraryId?: string,
  ): Promise<MetadataMergeResult> => call("assets.merge_metadata", params, key, libraryId),
  mergeFrameStructure: (
    params: FrameStructureMergeParams,
    key?: string,
    libraryId?: string,
  ): Promise<FrameStructureMergeResult> => call("assets.merge_frame_structure", params, key, libraryId),

  collectionsList: (params: Params = {}, libraryId?: string): Promise<CollectionsListResult> =>
    call("collections.list", params, undefined, libraryId),
  collectionsUpdate: (
    params: Params,
    key?: string,
    libraryId?: string,
  ): Promise<CollectionsUpdateResult> => call("collections.update", params, key, libraryId),

  candidatesCreate: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("candidates.create", params, key, libraryId),
  candidatesGet: (params: Params, libraryId?: string): Promise<Params> =>
    call("candidates.get", params, undefined, libraryId),
  candidatesUpdate: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("candidates.update", params, key, libraryId),
  candidatesDelete: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("candidates.delete", params, key, libraryId),
  candidatesList: (params: Params = {}, libraryId?: string): Promise<Params> =>
    call("candidates.list", params, undefined, libraryId),
  candidatesPreview: (params: Params, libraryId?: string): Promise<Params> =>
    call("candidates.preview", params, undefined, libraryId),
  candidatesUpdateMetadata: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("candidates.update_metadata", params, key, libraryId),

  contentFormats: (libraryId?: string): Promise<Params> =>
    call("content.formats", {}, undefined, libraryId),
  contentInspect: (params: Params, libraryId?: string): Promise<Params> =>
    call("content.inspect", params, undefined, libraryId),
  contentUnits: (params: Params, libraryId?: string): Promise<Params> =>
    call("content.units", params, undefined, libraryId),
  contentReadUnit: (params: Params, libraryId?: string): Promise<Params> =>
    call("content.read_unit", params, undefined, libraryId),
  contentPreview: (params: Params, libraryId?: string): Promise<Params> =>
    call("content.preview", params, undefined, libraryId),
  contentAudition: (params: Params, libraryId?: string): Promise<Params> =>
    call("content.audition", params, undefined, libraryId),

  previewsGet: (params: Params, libraryId?: string): Promise<PreviewManifest> =>
    call("previews.get", params, undefined, libraryId),
  previewsRead: (
    previewId: string,
    maxSize?: number,
    libraryId?: string,
  ): Promise<PreviewReadResult> =>
    call(
      "previews.read",
      maxSize === undefined ? { preview_id: previewId } : { preview_id: previewId, max_size: maxSize },
      undefined,
      libraryId,
    ),
  previewsTimed: (params: Params, libraryId?: string): Promise<Params> =>
    call("previews.timed", params, undefined, libraryId),
  previewsModel: (params: Params, libraryId?: string): Promise<Params> =>
    call("previews.model", params, undefined, libraryId),

  assetsImportPlan: (
    params: ImportPlanParams,
    key?: string,
    libraryId?: string,
  ): Promise<ImportPlanResult> => call("assets.import.plan", params, key, libraryId),
  assetsImportCommit: (
    params: ImportCommitParams,
    key?: string,
    libraryId?: string,
  ): Promise<ImportCommitResult> => call("assets.import.commit", params, key, libraryId),
  detectFrameStructure: (
    params: DetectFrameStructureParams,
    libraryId?: string,
  ): Promise<DetectFrameStructureResult> =>
    call("assets.frame_structure.detect", params, undefined, libraryId),
  replaceContent: (
    params: ReplaceContentParams,
    key?: string,
    libraryId?: string,
  ): Promise<ReplaceContentResult> => call("assets.replace_content", params, key, libraryId),
  setFrameStructure: (
    params: SetFrameStructureParams,
    key?: string,
    libraryId?: string,
  ): Promise<SetFrameStructureResult> => call("assets.set_frame_structure", params, key, libraryId),
  assetsMove: (params: MoveAssetsParams, key?: string, libraryId?: string): Promise<MoveAssetsResult> =>
    call("assets.move", params, key, libraryId),
  assetsTrash: (
    params: LifecycleBatchParams,
    key?: string,
    libraryId?: string,
  ): Promise<LifecycleBatchResult> => call("assets.trash", params, key, libraryId),
  assetsRestore: (
    params: LifecycleBatchParams,
    key?: string,
    libraryId?: string,
  ): Promise<LifecycleBatchResult> => call("assets.restore", params, key, libraryId),
  restoreVersion: (
    params: RestoreVersionParams,
    key?: string,
    libraryId?: string,
  ): Promise<RestoreVersionResult> => call("assets.restore_version", params, key, libraryId),

  jobsGet: (jobId: string, libraryId?: string): Promise<JobView> =>
    call("jobs.get", { job_id: jobId }, undefined, libraryId),
  jobsList: (params: Params = {}, libraryId?: string): Promise<JobsListResult> =>
    call("jobs.list", params, undefined, libraryId),
  jobsCancel: (params: Params, libraryId?: string): Promise<Params> =>
    call("jobs.cancel", params, undefined, libraryId),

  analysisCoverage: (params: Params = {}, libraryId?: string): Promise<AnalysisCoverageResult> =>
    call("analysis.coverage", params, undefined, libraryId),
  adminServerInfo: (libraryId?: string): Promise<AdminServerInfo> =>
    call("admin.server.info", {}, undefined, libraryId),

  adminSessionIssue: (params: Params, libraryId?: string): Promise<IssueSessionResult> =>
    call("admin.session.issue", params, undefined, libraryId),
  adminSessionList: (params: Params = {}, libraryId?: string): Promise<SessionListResult> =>
    call("admin.session.list", params, undefined, libraryId),
  adminSessionRefresh: (params: Params, key: string, libraryId?: string): Promise<SessionResult> =>
    call("admin.session.refresh", params, key, libraryId),
  adminSessionSetTier: (params: Params, key: string, libraryId?: string): Promise<SessionResult> =>
    call("admin.session.set_tier", params, key, libraryId),
  adminSessionRevoke: (
    params: Params,
    key: string,
    libraryId?: string,
  ): Promise<{ session_id: string; revoked_at: string }> =>
    call("admin.session.revoke", params, key, libraryId),

  adminImportRootList: (libraryId?: string): Promise<{ roots: ImportRootInfo[] }> =>
    call("admin.import_root.list", {}, undefined, libraryId),
  adminImportRootAdd: (
    params: Params,
    key: string,
    libraryId?: string,
  ): Promise<{ root: ImportRootInfo }> => call("admin.import_root.add", params, key, libraryId),
  adminImportRootRemove: (
    params: Params,
    key: string,
    libraryId?: string,
  ): Promise<{ root_id: string; removed: boolean }> =>
    call("admin.import_root.remove", params, key, libraryId),

  adminProviderList: (libraryId?: string): Promise<{ providers: ProviderInfo[] }> =>
    call("admin.analysis.provider.list", {}, undefined, libraryId),
  adminProviderSet: (params: Params, key: string, libraryId?: string): Promise<{ provider: ProviderInfo }> =>
    call("admin.analysis.provider.set", params, key, libraryId),
  adminProviderRemove: (
    params: Params,
    key: string,
    libraryId?: string,
  ): Promise<{ provider_id: string; removed: boolean }> =>
    call("admin.analysis.provider.remove", params, key, libraryId),
  adminSettingsGet: (libraryId?: string): Promise<AnalysisSettings> =>
    call("admin.analysis.settings.get", {}, undefined, libraryId),
  adminSettingsSet: (params: Params, key: string, libraryId?: string): Promise<AnalysisSettings> =>
    call("admin.analysis.settings.set", params, key, libraryId),
  adminPolicyList: (libraryId?: string): Promise<{ policies: AnalysisPolicy[] }> =>
    call("admin.analysis.policy.list", {}, undefined, libraryId),
  adminPolicySet: (params: Params, key: string, libraryId?: string): Promise<AnalysisPolicy> =>
    call("admin.analysis.policy.set", params, key, libraryId),
  adminBatchPreview: (params: AnalysisBatchParams, libraryId?: string): Promise<AnalysisBatchPreviewResult> =>
    call("admin.analysis.batch.preview", params, undefined, libraryId),
  adminBatchSubmit: (
    params: AnalysisBatchParams,
    key: string,
    libraryId?: string,
  ): Promise<AnalysisBatchSubmitResult> => call("admin.analysis.batch.submit", params, key, libraryId),
  adminUsage: (params: Params = {}, libraryId?: string): Promise<AnalysisUsageResult> =>
    call("admin.analysis.usage", params, undefined, libraryId),

  adminGc: (params: Params, key: string, libraryId?: string): Promise<GcResult> =>
    call("admin.maintenance.gc", params, key, libraryId),
  adminPauseDerived: (key: string, libraryId?: string): Promise<{ derived_paused: boolean }> =>
    call("admin.maintenance.pause_derived", {}, key, libraryId),
  adminResumeDerived: (key: string, libraryId?: string): Promise<{ derived_paused: boolean }> =>
    call("admin.maintenance.resume_derived", {}, key, libraryId),
  adminPauseIndex: (key: string, libraryId?: string): Promise<{ index_paused: boolean }> =>
    call("admin.maintenance.pause_index", {}, key, libraryId),
  adminResumeIndex: (key: string, libraryId?: string): Promise<{ index_paused: boolean }> =>
    call("admin.maintenance.resume_index", {}, key, libraryId),

  adminFieldPolicyList: (libraryId?: string): Promise<{ policies: FieldPolicy[] }> =>
    call("admin.field_policy.list", {}, undefined, libraryId),
  adminFieldPolicySet: (params: Params, key: string, libraryId?: string): Promise<FieldPolicy> =>
    call("admin.field_policy.set", params, key, libraryId),
  adminTagPromotionGet: (libraryId?: string): Promise<TagPromotionPolicy> =>
    call("admin.tag_promotion.get", {}, undefined, libraryId),
  adminTagPromotionSet: (params: Params, key: string, libraryId?: string): Promise<TagPromotionPolicy> =>
    call("admin.tag_promotion.set", params, key, libraryId),
  adminTagPromotionList: (params: Params = {}, libraryId?: string): Promise<{ promotions: TagPromotion[] }> =>
    call("admin.tag_promotion.list", params, undefined, libraryId),
  adminTagPromotionRevert: (params: Params, key: string, libraryId?: string): Promise<Params> =>
    call("admin.tag_promotion.revert", params, key, libraryId),
  adminControlledTermsList: (libraryId?: string): Promise<{ terms: ControlledTerm[] }> =>
    call("admin.controlled_terms.list", {}, undefined, libraryId),
  adminControlledTermsSet: (
    params: Params,
    key: string,
    libraryId?: string,
  ): Promise<{ term: ControlledTerm }> =>
    call("admin.controlled_terms.set", params, key, libraryId),
  adminAuditRead: (params: Params = {}, libraryId?: string): Promise<AuditReadResult> =>
    call("admin.audit.read", params, undefined, libraryId),
  adminConflictDecisionsList: (
    params: ConflictDecisionListParams = {},
    libraryId?: string,
  ): Promise<ConflictDecisionListResult> =>
    call("admin.conflict_decisions.list", params, undefined, libraryId),

  adminRetentionGet: (libraryId?: string): Promise<RetentionPolicy> =>
    call("admin.retention.get", {}, undefined, libraryId),
  adminRetentionSet: (params: Params, key?: string, libraryId?: string): Promise<RetentionPolicy> =>
    call("admin.retention.set", params, key, libraryId),
  adminRetentionPurge: (
    params: RetentionPurgeParams,
    key?: string,
    libraryId?: string,
  ): Promise<PurgeBatchResult> => call("admin.retention.purge", params, key, libraryId),
  adminMediaIndexSubmit: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.media_index.submit", params, key, libraryId),

  assetsExport: (params: ExportParams, key?: string, libraryId?: string): Promise<ExportSubmitResult> =>
    call("assets.export", params, key, libraryId),
  assetsSaveAs: (params: SaveAsParams, key?: string, libraryId?: string): Promise<SaveAsSubmitResult> =>
    call("assets.save_as", params, key, libraryId),
  deliveriesList: (params: DeliveriesListParams = {}, libraryId?: string): Promise<DeliveriesListResult> =>
    call("deliveries.list", params, undefined, libraryId),
  deliveriesGet: (params: DeliveriesGetParams, libraryId?: string): Promise<DeliveryView> =>
    call("deliveries.get", params, undefined, libraryId),

  adminApprovalPolicyGet: (libraryId?: string): Promise<ApprovalPolicy> =>
    call("admin.approval.policy.get", {}, undefined, libraryId),
  adminApprovalPolicySet: (
    params: ApprovalPolicySetParams,
    key?: string,
    libraryId?: string,
  ): Promise<ApprovalPolicy> => call("admin.approval.policy.set", params, key, libraryId),
  adminApprovalList: (params: ApprovalListParams = {}, libraryId?: string): Promise<ApprovalListResult> =>
    call("admin.approval.list", params, undefined, libraryId),
  adminApprovalGet: (approvalId: string, libraryId?: string): Promise<ApprovalView> =>
    call("admin.approval.get", { approval_id: approvalId }, undefined, libraryId),
  adminApprovalDecide: (
    params: ApprovalDecideParams,
    key?: string,
    libraryId?: string,
  ): Promise<ApprovalView> => call("admin.approval.decide", params, key, libraryId),
  adminApprovalExecute: (
    params: ApprovalExecuteParams,
    key?: string,
    libraryId?: string,
  ): Promise<ApprovalExecuteResult> => call("admin.approval.execute", params, key, libraryId),
  adminApprovalRevoke: (
    params: ApprovalRevokeParams,
    key?: string,
    libraryId?: string,
  ): Promise<ApprovalView> => call("admin.approval.revoke", params, key, libraryId),

  adminBackupCreate: (params: BackupCreateParams, key?: string, libraryId?: string): Promise<BackupInfo> =>
    call("admin.backup.create", params, key, libraryId),
  adminBackupVerify: (params: BackupVerifyParams, libraryId?: string): Promise<BackupVerifyResult> =>
    call("admin.backup.verify", params, undefined, libraryId),
  adminBackupRestore: (
    params: BackupRestoreParams,
    key?: string,
    libraryId?: string,
  ): Promise<RestoreResult> => call("admin.backup.restore", params, key, libraryId),
  adminRebuildIndex: (params: RebuildIndexParams, key?: string, libraryId?: string): Promise<RebuildIndexResult> =>
    call("admin.maintenance.rebuild_index", params, key, libraryId),
  adminJobsDiagnose: (params: DiagnoseJobsParams = {}, libraryId?: string): Promise<JobDiagnoseResult> =>
    call("admin.jobs.diagnose", params, undefined, libraryId),
  adminTrashList: (params: TrashListParams = {}, libraryId?: string): Promise<TrashListResult> =>
    call("admin.trash.list", params, undefined, libraryId),

  adminRightsGet: (params: Params, libraryId?: string): Promise<Params> =>
    call("admin.rights.get", params, undefined, libraryId),
  adminRightsRevise: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.rights.revise", params, key, libraryId),
  adminRightsBackfill: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.rights.backfill", params, key, libraryId),
  adminRightsRevert: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.rights.revert", params, key, libraryId),

  adminAccessRuleGet: (params: Params, libraryId?: string): Promise<Params> =>
    call("admin.access.rule.get", params, undefined, libraryId),
  adminAccessRuleList: (params: Params = {}, libraryId?: string): Promise<Params> =>
    call("admin.access.rule.list", params, undefined, libraryId),
  adminAccessRuleSet: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.access.rule.set", params, key, libraryId),
  adminAccessRuleDelete: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.access.rule.delete", params, key, libraryId),

  adminTransferPreflight: (params: Params, libraryId?: string): Promise<Params> =>
    call("admin.transfer.preflight", params, undefined, libraryId),
  adminTransferExport: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.transfer.export", params, key, libraryId),
  adminTransferImport: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.transfer.import", params, key, libraryId),
  adminTransferFinalize: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.transfer.finalize", params, key, libraryId),
  adminTransferStatus: (params: Params, libraryId?: string): Promise<Params> =>
    call("admin.transfer.status", params, undefined, libraryId),

  adminTenantGet: (params: Params = {}, libraryId?: string): Promise<Params> =>
    call("admin.tenant.get", params, undefined, libraryId),
  adminTenantSet: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.tenant.set", params, key, libraryId),
  adminTenantEnsure: (params: Params, key?: string, libraryId?: string): Promise<Params> =>
    call("admin.tenant.ensure", params, key, libraryId),

  adminSearchServiceGet: (params: Params = {}, libraryId?: string): Promise<SearchServiceStatus> =>
    call("admin.search_service.get", params, undefined, libraryId),
  adminSearchServiceSet: (params: Params, key?: string, libraryId?: string): Promise<SearchServiceSetResult> =>
    call("admin.search_service.set", params, key, libraryId),
  adminSearchServiceSync: (
    params: Params = {},
    key?: string,
    libraryId?: string,
  ): Promise<SearchServiceSyncResult> => call("admin.search_service.sync", params, key, libraryId),
};
