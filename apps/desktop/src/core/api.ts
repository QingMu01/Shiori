/**
 * Typed, deliberately thin wrappers over the whitelisted Core methods.
 * Params are forwarded exactly as given: validation, permissions and conflict
 * handling belong to Core, and the returned errors are shown as-is.
 */

import type { CoreMethod } from "./methods.ts";
import {
  coreRequest,
  type ConnectResult,
  type CoreStartResult,
  type CoreStopResult,
  coreConnect,
  coreDisconnect,
  coreRestart,
  coreStart,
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

function call<T>(method: CoreMethod, params: Params = {}, idempotencyKey?: string): Promise<T> {
  return coreRequest<T>({ method, params, idempotencyKey });
}

export const api = {
  connect: (runtimeDir?: string): Promise<ConnectResult> => coreConnect(runtimeDir),
  disconnect: (): Promise<void> => coreDisconnect(),
  startCore: (libraryDir: string, runtimeDir?: string): Promise<CoreStartResult> =>
    coreStart(libraryDir, runtimeDir),
  stopCore: (): Promise<CoreStopResult> => coreStop(),
  restartCore: (libraryDir?: string, runtimeDir?: string): Promise<CoreStartResult> =>
    coreRestart(libraryDir, runtimeDir),

  serverInfo: (): Promise<ServerInfo> => call("server.info"),
  sessionInfo: (): Promise<SessionWhoAmIResult> => call("session.info"),
  sessionCapabilities: (): Promise<Params> => call("session.capabilities"),
  eventsRead: (params: Params): Promise<EventsReadResult> => call("events.read", params),
  eventsWatch: (params: Params): Promise<EventsWatchResult> => call("events.watch", params),

  assetsGet: (params: Params): Promise<AssetsGetResult> => call("assets.get", params),
  assetsSearch: (params: Params): Promise<SearchResult> => call("assets.search", params),
  assetsFindSimilar: (params: Params): Promise<Params> => call("assets.find_similar", params),
  assetsRightsGet: (params: Params): Promise<Params> => call("assets.rights.get", params),
  facetsList: (params: Params = {}): Promise<FacetsListResult> => call("facets.list", params),
  updateMetadata: (params: UpdateMetadataParams, key?: string): Promise<UpdateMetadataResult> =>
    call("assets.update_metadata", params, key),
  revertMetadata: (params: RevertMetadataParams, key?: string): Promise<UpdateMetadataResult> =>
    call("assets.revert_metadata", params, key),
  reviewMetadata: (params: ReviewMetadataParams, key?: string): Promise<ReviewMetadataResult> =>
    call("assets.review_metadata", params, key),
  mergeMetadata: (params: MetadataMergeParams, key?: string): Promise<MetadataMergeResult> =>
    call("assets.merge_metadata", params, key),
  mergeFrameStructure: (
    params: FrameStructureMergeParams,
    key?: string,
  ): Promise<FrameStructureMergeResult> => call("assets.merge_frame_structure", params, key),

  collectionsList: (params: Params = {}): Promise<CollectionsListResult> =>
    call("collections.list", params),
  collectionsUpdate: (params: Params, key?: string): Promise<CollectionsUpdateResult> =>
    call("collections.update", params, key),

  candidatesCreate: (params: Params, key?: string): Promise<Params> =>
    call("candidates.create", params, key),
  candidatesGet: (params: Params): Promise<Params> => call("candidates.get", params),
  candidatesUpdate: (params: Params, key?: string): Promise<Params> =>
    call("candidates.update", params, key),
  candidatesDelete: (params: Params, key?: string): Promise<Params> =>
    call("candidates.delete", params, key),
  candidatesList: (params: Params = {}): Promise<Params> => call("candidates.list", params),
  candidatesPreview: (params: Params): Promise<Params> => call("candidates.preview", params),
  candidatesUpdateMetadata: (params: Params, key?: string): Promise<Params> =>
    call("candidates.update_metadata", params, key),

  contentFormats: (): Promise<Params> => call("content.formats"),
  contentInspect: (params: Params): Promise<Params> => call("content.inspect", params),
  contentUnits: (params: Params): Promise<Params> => call("content.units", params),
  contentReadUnit: (params: Params): Promise<Params> => call("content.read_unit", params),
  contentPreview: (params: Params): Promise<Params> => call("content.preview", params),
  contentAudition: (params: Params): Promise<Params> => call("content.audition", params),

  previewsGet: (params: Params): Promise<PreviewManifest> => call("previews.get", params),
  previewsRead: (previewId: string, maxSize?: number): Promise<PreviewReadResult> =>
    call(
      "previews.read",
      maxSize === undefined ? { preview_id: previewId } : { preview_id: previewId, max_size: maxSize },
    ),
  previewsTimed: (params: Params): Promise<Params> => call("previews.timed", params),
  previewsModel: (params: Params): Promise<Params> => call("previews.model", params),

  assetsImportPlan: (params: ImportPlanParams, key?: string): Promise<ImportPlanResult> =>
    call("assets.import.plan", params, key),
  assetsImportCommit: (params: ImportCommitParams, key?: string): Promise<ImportCommitResult> =>
    call("assets.import.commit", params, key),
  detectFrameStructure: (params: DetectFrameStructureParams): Promise<DetectFrameStructureResult> =>
    call("assets.frame_structure.detect", params),
  replaceContent: (params: ReplaceContentParams, key?: string): Promise<ReplaceContentResult> =>
    call("assets.replace_content", params, key),
  setFrameStructure: (params: SetFrameStructureParams, key?: string): Promise<SetFrameStructureResult> =>
    call("assets.set_frame_structure", params, key),
  assetsMove: (params: MoveAssetsParams, key?: string): Promise<MoveAssetsResult> =>
    call("assets.move", params, key),
  assetsTrash: (params: LifecycleBatchParams, key?: string): Promise<LifecycleBatchResult> =>
    call("assets.trash", params, key),
  assetsRestore: (params: LifecycleBatchParams, key?: string): Promise<LifecycleBatchResult> =>
    call("assets.restore", params, key),
  restoreVersion: (params: RestoreVersionParams, key?: string): Promise<RestoreVersionResult> =>
    call("assets.restore_version", params, key),

  jobsGet: (jobId: string): Promise<JobView> => call("jobs.get", { job_id: jobId }),
  jobsList: (params: Params = {}): Promise<JobsListResult> => call("jobs.list", params),
  jobsCancel: (params: Params): Promise<Params> => call("jobs.cancel", params),

  analysisCoverage: (params: Params = {}): Promise<AnalysisCoverageResult> =>
    call("analysis.coverage", params),
  adminServerInfo: (): Promise<AdminServerInfo> => call("admin.server.info"),

  adminSessionIssue: (params: Params): Promise<IssueSessionResult> => call("admin.session.issue", params),
  adminSessionList: (params: Params = {}): Promise<SessionListResult> => call("admin.session.list", params),
  adminSessionRefresh: (params: Params, key: string): Promise<SessionResult> =>
    call("admin.session.refresh", params, key),
  adminSessionSetTier: (params: Params, key: string): Promise<SessionResult> =>
    call("admin.session.set_tier", params, key),
  adminSessionRevoke: (params: Params, key: string): Promise<{ session_id: string; revoked_at: string }> =>
    call("admin.session.revoke", params, key),

  adminImportRootList: (): Promise<{ roots: ImportRootInfo[] }> => call("admin.import_root.list"),
  adminImportRootAdd: (params: Params, key: string): Promise<{ root: ImportRootInfo }> =>
    call("admin.import_root.add", params, key),
  adminImportRootRemove: (params: Params, key: string): Promise<{ root_id: string; removed: boolean }> =>
    call("admin.import_root.remove", params, key),

  adminProviderList: (): Promise<{ providers: ProviderInfo[] }> => call("admin.analysis.provider.list"),
  adminProviderSet: (params: Params, key: string): Promise<{ provider: ProviderInfo }> =>
    call("admin.analysis.provider.set", params, key),
  adminProviderRemove: (params: Params, key: string): Promise<{ provider_id: string; removed: boolean }> =>
    call("admin.analysis.provider.remove", params, key),
  adminSettingsGet: (): Promise<AnalysisSettings> => call("admin.analysis.settings.get"),
  adminSettingsSet: (params: Params, key: string): Promise<AnalysisSettings> =>
    call("admin.analysis.settings.set", params, key),
  adminPolicyList: (): Promise<{ policies: AnalysisPolicy[] }> => call("admin.analysis.policy.list"),
  adminPolicySet: (params: Params, key: string): Promise<AnalysisPolicy> =>
    call("admin.analysis.policy.set", params, key),
  adminBatchPreview: (params: AnalysisBatchParams): Promise<AnalysisBatchPreviewResult> =>
    call("admin.analysis.batch.preview", params),
  adminBatchSubmit: (params: AnalysisBatchParams, key: string): Promise<AnalysisBatchSubmitResult> =>
    call("admin.analysis.batch.submit", params, key),
  adminUsage: (params: Params = {}): Promise<AnalysisUsageResult> => call("admin.analysis.usage", params),

  adminGc: (params: Params, key: string): Promise<GcResult> => call("admin.maintenance.gc", params, key),
  adminPauseDerived: (key: string): Promise<{ derived_paused: boolean }> =>
    call("admin.maintenance.pause_derived", {}, key),
  adminResumeDerived: (key: string): Promise<{ derived_paused: boolean }> =>
    call("admin.maintenance.resume_derived", {}, key),
  adminPauseIndex: (key: string): Promise<{ index_paused: boolean }> =>
    call("admin.maintenance.pause_index", {}, key),
  adminResumeIndex: (key: string): Promise<{ index_paused: boolean }> =>
    call("admin.maintenance.resume_index", {}, key),

  adminFieldPolicyList: (): Promise<{ policies: FieldPolicy[] }> => call("admin.field_policy.list"),
  adminFieldPolicySet: (params: Params, key: string): Promise<FieldPolicy> =>
    call("admin.field_policy.set", params, key),
  adminTagPromotionGet: (): Promise<TagPromotionPolicy> => call("admin.tag_promotion.get"),
  adminTagPromotionSet: (params: Params, key: string): Promise<TagPromotionPolicy> =>
    call("admin.tag_promotion.set", params, key),
  adminTagPromotionList: (params: Params = {}): Promise<{ promotions: TagPromotion[] }> =>
    call("admin.tag_promotion.list", params),
  adminTagPromotionRevert: (params: Params, key: string): Promise<Params> =>
    call("admin.tag_promotion.revert", params, key),
  adminControlledTermsList: (): Promise<{ terms: ControlledTerm[] }> =>
    call("admin.controlled_terms.list"),
  adminControlledTermsSet: (params: Params, key: string): Promise<{ term: ControlledTerm }> =>
    call("admin.controlled_terms.set", params, key),
  adminAuditRead: (params: Params = {}): Promise<AuditReadResult> => call("admin.audit.read", params),
  adminConflictDecisionsList: (
    params: ConflictDecisionListParams = {},
  ): Promise<ConflictDecisionListResult> => call("admin.conflict_decisions.list", params),

  adminRetentionGet: (): Promise<RetentionPolicy> => call("admin.retention.get"),
  adminRetentionSet: (params: Params, key?: string): Promise<RetentionPolicy> =>
    call("admin.retention.set", params, key),
  adminRetentionPurge: (params: RetentionPurgeParams, key?: string): Promise<PurgeBatchResult> =>
    call("admin.retention.purge", params, key),
  adminMediaIndexSubmit: (params: Params, key?: string): Promise<Params> =>
    call("admin.media_index.submit", params, key),

  assetsExport: (params: ExportParams, key?: string): Promise<ExportSubmitResult> =>
    call("assets.export", params, key),
  assetsSaveAs: (params: SaveAsParams, key?: string): Promise<SaveAsSubmitResult> =>
    call("assets.save_as", params, key),
  deliveriesList: (params: DeliveriesListParams = {}): Promise<DeliveriesListResult> =>
    call("deliveries.list", params),
  deliveriesGet: (params: DeliveriesGetParams): Promise<DeliveryView> => call("deliveries.get", params),

  adminApprovalPolicyGet: (): Promise<ApprovalPolicy> => call("admin.approval.policy.get"),
  adminApprovalPolicySet: (params: ApprovalPolicySetParams, key?: string): Promise<ApprovalPolicy> =>
    call("admin.approval.policy.set", params, key),
  adminApprovalList: (params: ApprovalListParams = {}): Promise<ApprovalListResult> =>
    call("admin.approval.list", params),
  adminApprovalGet: (approvalId: string): Promise<ApprovalView> =>
    call("admin.approval.get", { approval_id: approvalId }),
  adminApprovalDecide: (params: ApprovalDecideParams, key?: string): Promise<ApprovalView> =>
    call("admin.approval.decide", params, key),
  adminApprovalExecute: (params: ApprovalExecuteParams, key?: string): Promise<ApprovalExecuteResult> =>
    call("admin.approval.execute", params, key),
  adminApprovalRevoke: (params: ApprovalRevokeParams, key?: string): Promise<ApprovalView> =>
    call("admin.approval.revoke", params, key),

  adminBackupCreate: (params: BackupCreateParams, key?: string): Promise<BackupInfo> =>
    call("admin.backup.create", params, key),
  adminBackupVerify: (params: BackupVerifyParams): Promise<BackupVerifyResult> =>
    call("admin.backup.verify", params),
  adminBackupRestore: (params: BackupRestoreParams, key?: string): Promise<RestoreResult> =>
    call("admin.backup.restore", params, key),
  adminRebuildIndex: (params: RebuildIndexParams, key?: string): Promise<RebuildIndexResult> =>
    call("admin.maintenance.rebuild_index", params, key),
  adminJobsDiagnose: (params: DiagnoseJobsParams = {}): Promise<JobDiagnoseResult> =>
    call("admin.jobs.diagnose", params),
  adminTrashList: (params: TrashListParams = {}): Promise<TrashListResult> =>
    call("admin.trash.list", params),

  adminRightsGet: (params: Params): Promise<Params> => call("admin.rights.get", params),
  adminRightsRevise: (params: Params, key?: string): Promise<Params> =>
    call("admin.rights.revise", params, key),
  adminRightsBackfill: (params: Params, key?: string): Promise<Params> =>
    call("admin.rights.backfill", params, key),
  adminRightsRevert: (params: Params, key?: string): Promise<Params> =>
    call("admin.rights.revert", params, key),

  adminAccessRuleGet: (params: Params): Promise<Params> => call("admin.access.rule.get", params),
  adminAccessRuleList: (params: Params = {}): Promise<Params> =>
    call("admin.access.rule.list", params),
  adminAccessRuleSet: (params: Params, key?: string): Promise<Params> =>
    call("admin.access.rule.set", params, key),
  adminAccessRuleDelete: (params: Params, key?: string): Promise<Params> =>
    call("admin.access.rule.delete", params, key),

  adminTransferPreflight: (params: Params): Promise<Params> =>
    call("admin.transfer.preflight", params),
  adminTransferExport: (params: Params, key?: string): Promise<Params> =>
    call("admin.transfer.export", params, key),
  adminTransferImport: (params: Params, key?: string): Promise<Params> =>
    call("admin.transfer.import", params, key),
  adminTransferFinalize: (params: Params, key?: string): Promise<Params> =>
    call("admin.transfer.finalize", params, key),
  adminTransferStatus: (params: Params): Promise<Params> =>
    call("admin.transfer.status", params),

  adminTenantGet: (params: Params = {}): Promise<Params> =>
    call("admin.tenant.get", params),
  adminTenantSet: (params: Params, key?: string): Promise<Params> =>
    call("admin.tenant.set", params, key),
  adminTenantEnsure: (params: Params, key?: string): Promise<Params> =>
    call("admin.tenant.ensure", params, key),

  adminSearchServiceGet: (params: Params = {}): Promise<SearchServiceStatus> =>
    call("admin.search_service.get", params),
  adminSearchServiceSet: (params: Params, key?: string): Promise<SearchServiceSetResult> =>
    call("admin.search_service.set", params, key),
  adminSearchServiceSync: (params: Params = {}, key?: string): Promise<SearchServiceSyncResult> =>
    call("admin.search_service.sync", params, key),
};
